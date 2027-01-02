//! MIPS FP condition codes, word leading-zero counts and doubleword rotates, run through the
//! p-code emulator. Condition code 0 is FCSR bit 23 and code n (1-7) is bit 24+n. The expected
//! results follow the MIPS64 manual and agree with qemu's MIPS64R2-generic and I6400 CPUs.
use std::{cell::RefCell, path::PathBuf, rc::Rc};

use kuna_base::{address::Address, error::KunaResult, space::AddrSpace};
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulatePcodeCache},
    globalcontext::ContextInternal,
    loadimage::LoadImage,
    memstate::{MemoryHashOverlay, MemoryState},
    sleigh::Sleigh,
    translate::Translate,
};

const BASE: u64 = 0x1000;
const CONDITIONS: u32 = 0xfe80_0000;

struct Bytes(Vec<u8>);
impl LoadImage for Bytes {
    fn get_file_name(&self) -> &str {
        "synthetic-mips-fp-condition"
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _: i64) {}
    fn load_fill(&mut self, out: &mut [u8], addr: &Address) -> KunaResult<()> {
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = addr
                .get_offset()
                .checked_sub(BASE)
                .and_then(|offset| self.0.get(offset as usize + i))
                .copied()
                .unwrap_or(0);
        }
        Ok(())
    }
}

/// One spec with either the classic or the microMIPS decoding, over a list of 32-bit instructions,
/// each followed by a nop.
struct Machine {
    emulator: EmulatePcodeCache,
    state: Rc<RefCell<MemoryState>>,
    ram: Rc<AddrSpace>,
    /// The names of the FPRs 0, 2 and 4 as doublewords.
    fpr: [&'static str; 3],
    label: String,
}

impl Machine {
    fn new(spec: &Spec, micro: bool, words: &[u32]) -> Self {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../specs/Ghidra/Processors/MIPS/data/languages")
            .join(format!("{}.sla", spec.name));
        let sla = std::fs::read(path).unwrap();
        let mut bytes = Vec::new();
        for word in words.iter().flat_map(|&word| [word, 0]) {
            let halves = [(word >> 16) as u16, word as u16];
            match (spec.big, micro) {
                (true, _) => bytes.extend(word.to_be_bytes()),
                (false, false) => bytes.extend(word.to_le_bytes()),
                (false, true) => bytes.extend(halves.into_iter().flat_map(u16::to_le_bytes)),
            }
        }
        bytes.extend([0; 16]);
        let mut sleigh = Sleigh::new(Box::new(Bytes(bytes)), Box::new(ContextInternal::new()));
        sleigh.initialize_from_sla(&sla).unwrap();
        sleigh.translate_base_mut().set_default_float_formats();
        sleigh.set_context_default("REL6", spec.release6 as u32);
        if micro {
            sleigh.set_context_default("ISA_MODE", 1);
        }
        let manager = sleigh.base().manager_rc();
        let ram = Rc::clone(manager.get_space_by_name("ram").unwrap());
        let trans: Rc<dyn Translate> = Rc::new(sleigh);
        let mut state = MemoryState::new(Rc::clone(&trans));
        for name in ["ram", "register", "unique"] {
            let space = Rc::clone(manager.get_space_by_name(name).unwrap());
            state.set_memory_bank(Rc::new(RefCell::new(MemoryHashOverlay::new(space, 8, 64, 1 << 14, None))));
        }
        let state = Rc::new(RefCell::new(state));
        let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
        Machine {
            emulator: EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks),
            state,
            ram,
            fpr: if spec.pairs { ["f0_1", "f2_3", "f4_5"] } else { ["f0", "f2", "f4"] },
            label: format!("{} micro={micro}", spec.name),
        }
    }

    fn set(&self, name: &str, value: u64) {
        self.state.borrow_mut().set_value_by_name(name, value).unwrap();
    }

    fn get(&self, name: &str) -> u64 {
        self.state.borrow().get_value_by_name(name).unwrap()
    }

    /// Execute the instruction with this index and return the address it continues at.
    fn step(&mut self, index: usize) -> u64 {
        let address = Address::new(Rc::clone(&self.ram), BASE + 8 * index as u64);
        self.emulator.set_execute_address(&address).unwrap();
        self.emulator.execute_instruction().unwrap();
        self.emulator.get_execute_address().get_offset()
    }
}

struct Spec {
    name: &'static str,
    big: bool,
    /// A doubleword FPR is a pair of 32-bit registers.
    pairs: bool,
    release6: bool,
    /// The spec decodes microMIPS too.
    micro: bool,
}

const fn spec(name: &'static str, big: bool, pairs: bool) -> Spec {
    Spec { name, big, pairs, release6: false, micro: true }
}

const SPECS: [Spec; 6] = [
    spec("mips32be", true, true),
    spec("mips32le", false, true),
    spec("mips64be", true, false),
    spec("mips64le", false, false),
    spec("mips64be32addr_fp32", true, true),
    Spec { micro: false, ..spec("octeonbe", true, false) },
];

fn machines(words: impl Fn(bool) -> Vec<u32>) -> impl Iterator<Item = Machine> {
    let words = [words(false), words(true)];
    SPECS.iter().flat_map(move |spec| {
        let words = words.clone();
        [false, true]
            .into_iter()
            .filter(|&micro| spec.micro || !micro)
            .map(move |micro| Machine::new(spec, micro, &words[micro as usize]))
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    Single,
    Double,
    PairedSingle,
}
use Format::*;
const FORMATS: [Format; 3] = [Single, Double, PairedSingle];

/// The FCSR bit of an FP condition code.
fn bit(cc: u32) -> u32 {
    if cc == 0 { 1 << 23 } else { 1 << (24 + cc) }
}

/// The three low bits of a compare's condition ask for unordered, equal and less.
fn compare(condition: u32, a: f64, b: f64) -> bool {
    let unordered = a.is_nan() || b.is_nan();
    (condition & 1 != 0 && unordered) || (condition & 2 != 0 && a == b) || (condition & 4 != 0 && a < b)
}

/// `c.cond.fmt cc, f2, f4`
fn compare_word(micro: bool, format: Format, cc: u32, condition: u32) -> u32 {
    if micro {
        0x5482_003c | cc << 13 | (format as u32) << 10 | condition << 6
    } else {
        0x4604_1030 | [0, 1, 6][format as usize] << 21 | cc << 8 | condition
    }
}

#[test]
fn a_compare_writes_only_the_flags_of_its_condition_code() {
    let cases: Vec<_> = FORMATS
        .into_iter()
        .flat_map(|format| (0..8).map(move |cc| (format, cc)))
        .filter(|&(format, cc)| format != PairedSingle || cc % 2 == 0)
        .flat_map(|(format, cc)| (0..16).map(move |condition| (format, cc, condition)))
        .collect();
    let values = [
        (1.0, 2.0),
        (2.0, 1.0),
        (-3.5, -3.5),
        (0.0, -0.0),
        (f64::NAN, 1.0),
        (1.0, f64::NAN),
        (f64::NAN, f64::NAN),
        (f64::NEG_INFINITY, f64::INFINITY),
    ];
    let single = |value: f64| (value as f32).to_bits() as u64;
    for mut machine in machines(|micro| cases.iter().map(|&(f, cc, c)| compare_word(micro, f, cc, c)).collect()) {
        for (index, &(format, cc, condition)) in cases.iter().enumerate() {
            for (i, &(a, b)) in values.iter().enumerate() {
                // The upper halves hold another pair, which only a paired-single compare may read.
                let (upper_a, upper_b) = values[(i + 3) % values.len()];
                let (fs, ft) = if format == Double {
                    (a.to_bits(), b.to_bits())
                } else {
                    (single(upper_a) << 32 | single(a), single(upper_b) << 32 | single(b))
                };
                for before in [0, CONDITIONS, 0x5480_0003, 0xaa00_0f80] {
                    machine.set(machine.fpr[1], fs);
                    machine.set(machine.fpr[2], ft);
                    machine.set("fcsr", before as u64);
                    machine.step(index);
                    let mut expected = before & !bit(cc) | if compare(condition, a, b) { bit(cc) } else { 0 };
                    if format == PairedSingle {
                        expected = expected & !bit(cc + 1)
                            | if compare(condition, upper_a, upper_b) { bit(cc + 1) } else { 0 };
                    }
                    let label = &machine.label;
                    assert_eq!(
                        machine.get("fcsr"),
                        expected as u64,
                        "{label}: condition {condition} {format:?} cc{cc} of {a}, {b} from {before:#x}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_conditional_move_reads_the_flag_of_its_condition_code() {
    // (format or None for `movf v0,a0,cc`, moves on true, condition code)
    let cases: Vec<_> = [None, Some(Single), Some(Double), Some(PairedSingle)]
        .into_iter()
        .flat_map(|format| (0..8).map(move |cc| (format, cc)))
        .filter(|&(format, cc)| format != Some(PairedSingle) || cc % 2 == 0)
        .flat_map(|(format, cc)| [(format, 0, cc), (format, 1, cc)])
        .collect();
    let word = |micro: bool, &(format, on_true, cc): &(Option<Format>, u32, u32)| match (micro, format) {
        (false, None) => 0x0080_1001 | cc << 18 | on_true << 16,
        (true, None) => 0x5444_017b | cc << 13 | on_true << 11,
        (false, Some(f)) => 0x4600_1011 | [0, 1, 6][f as usize] << 21 | cc << 18 | on_true << 16,
        (true, Some(f)) => 0x5402_0020 | cc << 13 | (f as u32) << 9 | on_true << 6,
    };
    let (old, new) = (0x1111_2222_3333_4444u64, 0xaaaa_bbbb_cccc_ddddu64);
    let low = 0xffff_ffffu64;
    for mut machine in machines(|micro| cases.iter().map(|case| word(micro, case)).collect()) {
        for (index, &(format, on_true, cc)) in cases.iter().enumerate() {
            for flags in (0..8).flat_map(|n| [bit(n), CONDITIONS & !bit(n)]).chain([0, CONDITIONS]) {
                let moves = |cc| (flags & bit(cc) != 0) == (on_true == 1);
                machine.set("fcsr", flags as u64);
                let (from, to) = if format.is_some() { (machine.fpr[1], machine.fpr[0]) } else { ("a0", "v0") };
                machine.set(from, 0);
                machine.set(to, 0);
                let width = if format.is_none() && machine.label.starts_with("mips32") { low } else { u64::MAX };
                machine.set(from, new & width);
                machine.set(to, old & width);
                machine.step(index);
                let (mut got, mut expected) = (machine.get(to), if moves(cc) { new } else { old } & width);
                match format {
                    // A single-precision result leaves the upper half unpredictable.
                    Some(Single) => (got, expected) = (got & low, expected & low),
                    Some(PairedSingle) => {
                        expected = expected & low | if moves(cc + 1) { new } else { old } & !low;
                    }
                    _ => {}
                }
                let label = &machine.label;
                assert_eq!(got, expected, "{label}: {format:?} on {on_true} cc{cc} with {flags:#x}");
            }
        }
    }
}

#[test]
fn a_paired_single_move_on_a_register_tests_that_register() {
    // movn.ps f0,f2,a1 ; movz.ps f0,f2,a1
    for mut machine in machines(|micro| if micro { vec![0x54a2_0238, 0x54a2_0278] } else { vec![0x46c5_1013, 0x46c5_1012] }) {
        for index in 0..2 {
            for (a1, flags) in [(0, 0), (0, CONDITIONS), (4, 0), (4, CONDITIONS)] {
                machine.set("a1", a1);
                machine.set("fcsr", flags as u64);
                machine.set(machine.fpr[0], 0x1111_2222_3333_4444);
                machine.set(machine.fpr[1], 0xaaaa_bbbb_cccc_dddd);
                machine.step(index);
                let moved = (a1 == 0) == (index == 1);
                let expected = if moved { 0xaaaa_bbbb_cccc_dddd } else { 0x1111_2222_3333_4444 };
                assert_eq!(machine.get(machine.fpr[0]), expected, "{}: {index} a1={a1}", machine.label);
            }
        }
    }
}

#[test]
fn a_branch_reads_the_flag_of_its_condition_code() {
    // Each branch goes 16 bytes past its own address and has a nop in its delay slot. microMIPS
    // has no likely form.
    let cases: Vec<_> = (0..8u32).flat_map(|cc| (0..4u32).map(move |form| (cc, form & 1, form >> 1))).collect();
    let word = |micro: bool, &(cc, on_true, likely): &(u32, u32, u32)| {
        if micro {
            0x4380_0006 | cc << 18 | on_true << 21
        } else {
            0x4500_0003 | cc << 18 | likely << 17 | on_true << 16
        }
    };
    for mut machine in machines(|micro| cases.iter().map(|case| word(micro, case)).collect()) {
        for (index, &(cc, on_true, _)) in cases.iter().enumerate() {
            for flags in (0..8).flat_map(|n| [bit(n), CONDITIONS & !bit(n)]).chain([0, CONDITIONS]) {
                machine.set("fcsr", flags as u64);
                let taken = (flags & bit(cc) != 0) == (on_true == 1);
                let address = BASE + 8 * index as u64;
                let next = address + if taken { 16 } else { 8 };
                let label = machine.label.clone();
                assert_eq!(machine.step(index), next, "{label}: on {on_true} cc{cc} with {flags:#x}");
            }
        }
    }
}

#[test]
fn a_word_count_ignores_the_upper_half_of_the_register() {
    // clz v0,a0 ; clo v0,a0 ; and on MIPS64 dclz v0,a0 ; dclo v0,a0 ; drotrv v0,a0,a1 ;
    // drotr v0,a0,7 ; drotr32 v0,a0,7 ; rotrv v0,a0,a1
    let classic = vec![
        0x7082_1020, 0x7082_1021, 0x7082_1024, 0x7082_1025, 0x00a4_1056, 0x0024_11fa, 0x0024_11fe, 0x00a4_1046,
    ];
    let micro = vec![
        0x0044_5b3c, 0x0044_4b3c, 0x5844_5b3c, 0x5844_4b3c, 0x5885_10d0, 0x5844_38c0, 0x5844_38c8, 0x0085_10d0,
    ];
    let release6 = vec![
        0x0080_1050, 0x0080_1051, 0x0080_1052, 0x0080_1053, 0x00a4_1056, 0x0024_11fa, 0x0024_11fe, 0x00a4_1046,
    ];
    let r6 = Spec { release6: true, ..spec("mips64be", true, false) };
    let mut list = vec![Machine::new(&r6, false, &release6)];
    list.extend(machines(|m| if m { micro.clone() } else { classic.clone() }));
    let sign = |word: u32| word as i32 as i64 as u64;
    for mut machine in list {
        let wide = !machine.label.starts_with("mips32");
        for value in [0, 1, 0x7fff_ffff, 0xffff_ffff_8000_0000, 0xffff_ffff_ffff_fff0, u64::MAX, 0x1234_5678] {
            for amount in [0, 1, 31, 32, 33, 63, 64, 0xffff_ffff_ffff_ffe5] {
                let word = value as u32;
                let expected = [
                    word.leading_zeros() as u64,
                    word.leading_ones() as u64,
                    value.leading_zeros() as u64,
                    value.leading_ones() as u64,
                    value.rotate_right((amount & 63) as u32),
                    value.rotate_right(7),
                    value.rotate_right(39),
                    sign(word.rotate_right((amount & 31) as u32)),
                ];
                for (index, &expected) in expected.iter().enumerate() {
                    if !wide && (2..7).contains(&index) {
                        continue;
                    }
                    let mask = if wide { u64::MAX } else { 0xffff_ffff };
                    machine.set("a0", value & mask);
                    machine.set("a1", amount & mask);
                    machine.step(index);
                    let label = &machine.label;
                    assert_eq!(machine.get("v0"), expected & mask, "{label}: {index} of {value:#x} by {amount}");
                }
            }
        }
    }
}

#[test]
fn a_release_6_compare_writes_a_mask_with_the_unordered_result() {
    // cmp.cond.fmt f0,f2,f4. Bit 4 of the condition inverts the predicate of the low bits.
    let names: Vec<u32> = (0..16).chain([17, 18, 19, 25, 26, 27]).collect();
    let cases: Vec<_> = [Single, Double].into_iter().flat_map(|f| names.iter().map(move |&c| (f, c))).collect();
    let r6 = Spec { release6: true, ..spec("mips64be", true, false) };
    let words = [
        cases.iter().map(|&(f, c)| 0x4684_1000 | (f as u32) << 21 | c).collect::<Vec<_>>(),
        cases.iter().map(|&(f, c)| 0x5482_0005 | (f as u32) << 4 | c << 6).collect(),
    ];
    for micro in [false, true] {
        let mut machine = Machine::new(&r6, micro, &words[micro as usize]);
        for (index, &(format, condition)) in cases.iter().enumerate() {
            for (a, b) in [(1.0, 2.0), (2.0, 1.0), (1.5, 1.5), (f64::NAN, 1.0), (1.0, f64::NAN)] {
                let bits = |v: f64| if format == Single { (v as f32).to_bits() as u64 } else { v.to_bits() };
                machine.set("f2", bits(a));
                machine.set("f4", bits(b));
                machine.set("f0", 0x1234_5678_9abc_def0);
                machine.step(index);
                let holds = compare(condition, a, b) != (condition & 16 != 0);
                let mask = if format == Single { 0xffff_ffff } else { u64::MAX };
                let expected = if holds { mask } else { 0 };
                assert_eq!(machine.get("f0") & mask, expected, "micro={micro} {condition} {format:?} of {a}, {b}");
            }
        }
    }
}
