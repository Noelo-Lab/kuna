//! LoongArch instructions run through the p-code emulator. The expected values are those of
//! QEMU 10 (`qemu-loongarch64`) and of the LoongArch Reference Manual, Volume 1. QEMU adds
//! `rj` and `rk` to form the address of the floating-point bound-check accesses, so for
//! `fldle.d` they are the manual's alone.
use std::{cell::RefCell, path::PathBuf, rc::Rc};

use kuna_base::{address::Address, error::KunaResult, space::AddrSpace};
use kuna_sleigh::{
    emulate::{BreakCallBack, BreakTableCallBack, Emulate, EmulatePcodeCache},
    globalcontext::ContextInternal,
    loadimage::LoadImage,
    memstate::{MemoryHashOverlay, MemoryState},
    sleigh::Sleigh,
    translate::Translate,
};

const CODE: u64 = 0x1000;
const DATA: u64 = 0x2000;
const NOP: u32 = 0x0340_0000;

struct Bytes(Vec<u8>);
impl LoadImage for Bytes {
    fn get_file_name(&self) -> &str {
        "synthetic-loongarch"
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _: i64) {}
    fn load_fill(&mut self, out: &mut [u8], addr: &Address) -> KunaResult<()> {
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = addr
                .get_offset()
                .checked_sub(CODE)
                .and_then(|offset| self.0.get(offset as usize + i))
                .copied()
                .unwrap_or(0);
        }
        Ok(())
    }
}

struct Machine {
    emulator: EmulatePcodeCache,
    state: Rc<RefCell<MemoryState>>,
    ram: Rc<AddrSpace>,
}

impl Machine {
    fn new(spec: &str, word: u32) -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let sla = std::fs::read(root.join(format!(
            "specs/Ghidra/Processors/Loongarch/data/languages/{spec}.sla"
        )))
        .unwrap();
        let code = [word, NOP, NOP]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let mut sleigh = Sleigh::new(Box::new(Bytes(code)), Box::new(ContextInternal::new()));
        sleigh.initialize_from_sla(&sla).unwrap();
        sleigh.translate_base_mut().set_default_float_formats();
        let manager = sleigh.base().manager_rc();
        let ram = Rc::clone(manager.get_space_by_name("ram").unwrap());
        let trans: Rc<dyn Translate> = Rc::new(sleigh);
        let mut state = MemoryState::new(Rc::clone(&trans));
        for name in ["ram", "register", "unique"] {
            let space = Rc::clone(manager.get_space_by_name(name).unwrap());
            state.set_memory_bank(Rc::new(RefCell::new(MemoryHashOverlay::new(
                space, 8, 64, 64, None,
            ))));
        }
        let state = Rc::new(RefCell::new(state));
        let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
        breaks
            .borrow_mut()
            .register_pcode_callback("dbar", Rc::new(RefCell::new(Ignore)))
            .unwrap();
        let emulator = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks);
        Machine {
            emulator,
            state,
            ram,
        }
    }

    /// Sets the registers and the doubleword at `DATA`, and runs the instruction.
    fn run(&mut self, registers: &[(&str, u64)], memory: u64) {
        {
            let mut state = self.state.borrow_mut();
            for (name, value) in registers {
                state.set_value_by_name(name, *value).unwrap();
            }
            state.set_value(&self.ram, DATA, 8, memory).unwrap();
        }
        self.emulator
            .set_execute_address(&Address::new(Rc::clone(&self.ram), CODE))
            .unwrap();
        self.emulator.execute_instruction().unwrap();
        assert_eq!(self.emulator.get_execute_address().get_offset(), CODE + 4);
    }

    fn read(&self, name: &str) -> u64 {
        self.state.borrow().get_value_by_name(name).unwrap()
    }

    fn memory(&self) -> u64 {
        self.state.borrow().get_value(&self.ram, DATA, 8).unwrap()
    }
}

/// Runs a barrier as no operation.
struct Ignore;
impl BreakCallBack for Ignore {}

const LA64: &str = "loongarch64_f64";
const A1: u64 = 0x99aa_bbcc_ddee_ff01;
const A2: u64 = 0x1122_3344_5566_7788;
const MEMORY: u64 = 0xf1e2_d3c4_b5a6_9788;

#[test]
fn bound_checked_loads_and_stores_use_their_own_width() {
    for (word, limit, expected) in [
        (0x387a18a4, DATA, 0xffff_ffff_ffff_ff88), // ldle.b $a0, $a1, $a2
        (0x387a98a4, DATA, 0xffff_ffff_ffff_9788), // ldle.h
        (0x387b18a4, DATA, 0xffff_ffff_b5a6_9788), // ldle.w
        (0x387b98a4, DATA, MEMORY),                // ldle.d
        (0x387998a4, DATA - 1, MEMORY),            // ldgt.d
    ] {
        let mut m = Machine::new(LA64, word);
        m.run(&[("a1", DATA), ("a2", limit)], MEMORY);
        assert_eq!(m.read("a0"), expected, "{word:#x}");
    }
    let mut m = Machine::new(LA64, 0x387598a0); // fldle.d $fa0, $a1, $a2
    m.run(&[("a1", DATA), ("a2", DATA)], MEMORY);
    assert_eq!(m.read("fa0"), MEMORY);
    // stle.d and stgt.d $a3, $a1, $a2
    for (word, limit) in [(0x387f98a7, DATA), (0x387d98a7, DATA - 1)] {
        let mut m = Machine::new(LA64, word);
        m.run(&[("a1", DATA), ("a2", limit), ("a3", A1)], MEMORY);
        assert_eq!(m.memory(), A1, "{word:#x}");
    }
}

/// `op.d` and `op.s $fa0, $fa1, $fa2`, each run on a pair of numbers or NaNs.
fn float_pair(double: u32, single: u32, a: f64, b: f64) -> (f64, f64) {
    let mut m = Machine::new(LA64, double);
    m.run(&[("fa1", a.to_bits()), ("fa2", b.to_bits())], 0);
    let d = f64::from_bits(m.read("fa0"));
    let mut m = Machine::new(LA64, single);
    m.run(
        &[
            ("fa1_lo", (a as f32).to_bits().into()),
            ("fa2_lo", (b as f32).to_bits().into()),
        ],
        0,
    );
    (d, f32::from_bits(m.read("fa0_lo") as u32).into())
}

#[test]
fn maximum_and_minimum_return_the_number_beside_a_nan() {
    let nan = f64::NAN;
    // fmax, fmin, fmaxa and fmina of each pair
    for (a, b, expected) in [
        (1.5, nan, [1.5; 4]),
        (nan, 1.5, [1.5; 4]),
        (-1.5, nan, [-1.5; 4]),
        (nan, -1.5, [-1.5; 4]),
        (1.5, 2.25, [2.25, 1.5, 2.25, 1.5]),
        (2.25, 1.5, [2.25, 1.5, 2.25, 1.5]),
        (-2.25, 1.5, [1.5, -2.25, -2.25, 1.5]),
        (1.5, -2.25, [1.5, -2.25, -2.25, 1.5]),
        (-2.25, 2.25, [2.25, -2.25, 2.25, -2.25]),
        (2.25, -2.25, [2.25, -2.25, 2.25, -2.25]),
        (
            f64::NEG_INFINITY,
            3.0,
            [3.0, f64::NEG_INFINITY, f64::NEG_INFINITY, 3.0],
        ),
    ] {
        for ((double, single), want) in [
            (0x01090820, 0x01088820),
            (0x010b0820, 0x010a8820),
            (0x010d0820, 0x010c8820),
            (0x010f0820, 0x010e8820),
        ]
        .into_iter()
        .zip(expected)
        {
            assert_eq!(
                float_pair(double, single, a, b),
                (want, want),
                "{double:#x} {a} {b}"
            );
        }
    }
    for (double, single) in [(0x01090820, 0x01088820), (0x010f0820, 0x010e8820)] {
        let (d, s) = float_pair(double, single, nan, nan);
        assert!(d.is_nan() && s.is_nan(), "{double:#x}");
    }
}

#[test]
fn every_comparison_condition_decides_the_unordered_case() {
    let pairs = [
        (1.5, 2.25),
        (2.25, 1.5),
        (1.5, 1.5),
        (1.5, f64::NAN),
        (f64::NAN, 1.5),
    ];
    // The manual's condition codes, with the result for less, greater, equal and unordered.
    for (cond, less, greater, equal, unordered) in [
        (0x0, 0, 0, 0, 0),  // caf
        (0x8, 0, 0, 0, 1),  // cun
        (0x4, 0, 0, 1, 0),  // ceq
        (0xc, 0, 0, 1, 1),  // cueq
        (0x2, 1, 0, 0, 0),  // clt
        (0xa, 1, 0, 0, 1),  // cult
        (0x6, 1, 0, 1, 0),  // cle
        (0xe, 1, 0, 1, 1),  // cule
        (0x10, 1, 1, 0, 0), // cne
        (0x14, 1, 1, 1, 0), // cor
        (0x18, 1, 1, 0, 1), // cune
    ] {
        for signalling in [0, 1] {
            let field = (cond | signalling) << 15;
            // fcmp.<cond>.d and fcmp.<cond>.s $fcc0, $fa1, $fa2
            let mut double = Machine::new(LA64, 0x0c200820 | field);
            let mut single = Machine::new(LA64, 0x0c100820 | field);
            for ((a, b), expected) in pairs
                .into_iter()
                .zip([less, greater, equal, unordered, unordered])
            {
                let context = format!("cond={:#x} {a} {b}", cond | signalling);
                double.run(&[("fa1", a.to_bits()), ("fa2", b.to_bits())], 0);
                assert_eq!(double.read("fcc0"), expected, "double {context}");
                let (a, b) = ((a as f32).to_bits(), (b as f32).to_bits());
                single.run(&[("fa1_lo", a.into()), ("fa2_lo", b.into())], 0);
                assert_eq!(single.read("fcc0"), expected, "single {context}");
            }
        }
    }
}

#[test]
fn fused_multiply_reads_its_third_operand_register() {
    let (a, b, c) = (1.5f64, -2.25f64, 8.5f64);
    for (double, single, expected) in [
        (0x08218820, 0x08118820, a * b + c), // fmadd $fa0, $fa1, $fa2, $fa3
        (0x08618820, 0x08518820, a * b - c), // fmsub
        (0x08a18820, 0x08918820, -(a * b + c)), // fnmadd
        (0x08e18820, 0x08d18820, -(a * b - c)), // fnmsub
    ] {
        let mut m = Machine::new(LA64, double);
        m.run(
            &[
                ("fa1", a.to_bits()),
                ("fa2", b.to_bits()),
                ("fa3", c.to_bits()),
            ],
            0,
        );
        assert_eq!(f64::from_bits(m.read("fa0")), expected, "{double:#x}");
        for (spec, suffix) in [
            ("loongarch64_f64", "_lo"),
            ("loongarch64_f32", ""),
            ("loongarch32_f64", "_lo"),
            ("loongarch32_f32", ""),
        ] {
            let mut m = Machine::new(spec, single);
            let names = ["fa1", "fa2", "fa3", "fa0"].map(|r| format!("{r}{suffix}"));
            let bits = [a, b, c].map(|v| u64::from((v as f32).to_bits()));
            m.run(
                &[
                    (&names[0], bits[0]),
                    (&names[1], bits[1]),
                    (&names[2], bits[2]),
                ],
                0,
            );
            assert_eq!(
                f32::from_bits(m.read(&names[3]) as u32),
                expected as f32,
                "{spec} {single:#x}"
            );
        }
    }
    // fmadd.d $fa0, $fa2, $fa4, $fa6 on register pairs
    let mut m = Machine::new("loongarch64_f32", 0x08231040);
    m.run(
        &[
            ("fa2_3", a.to_bits()),
            ("fa4_5", b.to_bits()),
            ("fa6_7", c.to_bits()),
        ],
        0,
    );
    assert_eq!(f64::from_bits(m.read("fa0_1")), a * b + c);
}

#[test]
fn halfword_and_byte_moves_place_every_byte() {
    for (word, a1, expected) in [
        (0x000040a4, A1, 0xbbcc_99aa_ff01_ddee), // revh.2w $a0, $a1
        (0x000044a4, A1, 0xff01_ddee_bbcc_99aa), // revh.d
        (0x000818a4, A1, 0x5566_7788),           // bytepick.w $a0, $a1, $a2, 0
        (0x000898a4, A1, 0x6677_88dd),           // bytepick.w 1
        (0x000918a4, A1, 0x7788_ddee),           // bytepick.w 2
        (0x000998a4, A1, 0xffff_ffff_88dd_eeff), // bytepick.w 3
        (0x000c18a4, A1, A2),                    // bytepick.d $a0, $a1, $a2, 0
        (0x000c98a4, A1, 0x2233_4455_6677_8899), // bytepick.d 1
        (0x000e18a4, A1, 0x5566_7788_99aa_bbcc), // bytepick.d 4
        (0x000f98a4, A1, 0x8899_aabb_ccdd_eeff), // bytepick.d 7
    ] {
        let mut m = Machine::new(LA64, word);
        m.run(&[("a0", 0xdead_beef_cafe_f00d), ("a1", a1), ("a2", A2)], 0);
        assert_eq!(m.read("a0"), expected, "{word:#x}");
    }
}

#[test]
fn condition_flags_move_as_one_bit() {
    let mut m = Machine::new(LA64, 0x0114dc04); // movcf2gr $a0, $fcc0
    for flag in [0, 1] {
        m.run(&[("a0", A1), ("fcc0", flag)], 0);
        assert_eq!(m.read("a0"), flag);
    }
    let mut m = Machine::new(LA64, 0x0114d8a0); // movgr2cf $fcc0, $a1
    for value in [2, 3] {
        m.run(&[("a1", value)], 0);
        assert_eq!(m.read("fcc0"), value & 1);
    }
    let mut m = Machine::new(LA64, 0x0d000820); // fsel $fa0, $fa1, $fa2, $fcc0
    for (flag, expected) in [(0, A1), (1, A2)] {
        m.run(&[("fa1", A1), ("fa2", A2), ("fcc0", flag)], 0);
        assert_eq!(m.read("fa0"), expected);
    }
}

#[test]
fn store_conditional_reports_whether_it_stored() {
    for word in [0x200000a8, 0x220000a8] {
        let mut m = Machine::new(LA64, word); // ll.w and ll.d $a4, $a1, 0
        m.run(&[("a1", DATA), ("LLbit", 0)], MEMORY);
        assert_eq!(m.read("LLbit"), 1, "{word:#x}");
    }
    for (spec, word, stored) in [
        ("loongarch64_f64", 0x210000a4, 0xf1e2_d3c4_5566_7788), // sc.w $a0, $a1, 0
        ("loongarch32_f32", 0x210000a4, 0xf1e2_d3c4_5566_7788),
        ("loongarch64_f64", 0x230000a4, A2), // sc.d $a0, $a1, 0
    ] {
        for bit in [0, 1] {
            let mut m = Machine::new(spec, word);
            m.run(&[("a0", A2), ("a1", DATA), ("LLbit", bit)], MEMORY);
            assert_eq!(m.read("a0"), bit, "{spec} {word:#x}");
            assert_eq!(
                m.memory(),
                if bit == 1 { stored } else { MEMORY },
                "{spec} {word:#x}"
            );
        }
    }
    // sc.w $a1, $a1, 0 stores the address it writes to; sc.d $zero, $a1, 0 stores zero.
    let mut m = Machine::new(LA64, 0x210000a5);
    m.run(&[("a1", DATA), ("LLbit", 1)], 0);
    assert_eq!((m.read("a1"), m.memory()), (1, DATA));
    let mut m = Machine::new(LA64, 0x230000a0);
    m.run(&[("a1", DATA), ("LLbit", 1), ("zero", A1)], MEMORY);
    assert_eq!(m.memory(), 0);
}

#[test]
fn atomic_word_swaps_sign_extend_the_old_value() {
    for word in [0x38601ca4, 0x38691ca4] {
        let mut m = Machine::new(LA64, word); // amswap.w and amswap_db.w $a0, $a3, $a1
        m.run(&[("a1", DATA), ("a3", A2)], MEMORY);
        assert_eq!(m.read("a0"), 0xffff_ffff_b5a6_9788, "{word:#x}");
        assert_eq!(m.memory(), 0xf1e2_d3c4_5566_7788, "{word:#x}");
    }
}
