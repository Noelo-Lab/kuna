//! Synthetic PowerPC extended divides, scalar VSX doubles, `friz` and vector compares, checked by
//! running their p-code. The expected values are those of `qemu-ppc64 -cpu power9` and `qemu-ppc64le`.
use kuna_base::space::{spacetype, AddrSpace, RegisterLookup};
use kuna_base::{address::Address, error::KunaResult};
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
use kuna_sleigh::{
    globalcontext::ContextInternal,
    loadimage::LoadImage,
    sleigh::Sleigh,
    translate::{AssemblyEmit, PcodeEmit, Translate},
};
use std::{collections::BTreeMap, path::PathBuf, rc::Rc};

struct Bytes(Vec<u8>);
impl LoadImage for Bytes {
    fn get_file_name(&self) -> &str {
        "synthetic-ppc-vector-and-divide"
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _: i64) {}
    fn load_fill(&mut self, out: &mut [u8], addr: &Address) -> KunaResult<()> {
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = addr
                .get_offset()
                .checked_sub(0x1000)
                .and_then(|offset| self.0.get(offset as usize + i))
                .copied()
                .unwrap_or(0);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Mnemonic(String);
impl AssemblyEmit for Mnemonic {
    fn dump(&mut self, _: &Address, mnemonic: &str, _: &str) {
        self.0 = mnemonic.to_string();
    }
}

fn mask(size: u32) -> u128 {
    u128::MAX >> (128 - 8 * size)
}

fn signed(value: u128, size: u32) -> i128 {
    let unused = 128 - 8 * size;
    ((value << unused) as i128) >> unused
}

/// Runs straight-line p-code. Bytes never written read as 0.
struct Machine {
    ram: Rc<AddrSpace>,
    state: BTreeMap<(i32, u64), u8>,
    user_ops: Vec<String>,
    /// The result every user op returns, and the user ops that ran.
    opaque: u128,
    called: Vec<String>,
}

impl Machine {
    fn read(&self, v: &VarnodeData) -> u128 {
        let space = v.space.as_ref().unwrap();
        if space.get_type() == spacetype::IPTR_CONSTANT {
            return v.offset as u128 & mask(v.size);
        }
        (0..v.size as u64).fold(0, |value, i| {
            let at = if space.is_big_endian() { i } else { v.size as u64 - 1 - i };
            value << 8 | self.state.get(&(space.get_index(), v.offset + at)).copied().unwrap_or(0) as u128
        })
    }

    fn write(&mut self, v: &VarnodeData, value: u128) {
        let space = v.space.as_ref().unwrap();
        for i in 0..v.size as u64 {
            let at = if space.is_big_endian() { v.size as u64 - 1 - i } else { i };
            self.state.insert((space.get_index(), v.offset + at), (value >> (8 * i)) as u8);
        }
    }
}

impl PcodeEmit for Machine {
    fn dump(&mut self, _: &Address, code: OpCode, out: Option<&VarnodeData>, vars: &[VarnodeData]) {
        let arg = |i: usize| self.read(&vars[i]);
        let double = |i: usize| f64::from_bits(arg(i) as u64);
        let value = match code {
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => arg(0),
            OpCode::CPUI_INT_SEXT => signed(arg(0), vars[0].size) as u128,
            OpCode::CPUI_INT_NEGATE => !arg(0),
            OpCode::CPUI_INT_ADD => arg(0).wrapping_add(arg(1)),
            OpCode::CPUI_INT_SUB => arg(0).wrapping_sub(arg(1)),
            OpCode::CPUI_INT_AND | OpCode::CPUI_BOOL_AND => arg(0) & arg(1),
            OpCode::CPUI_INT_OR | OpCode::CPUI_BOOL_OR => arg(0) | arg(1),
            OpCode::CPUI_INT_XOR => arg(0) ^ arg(1),
            OpCode::CPUI_INT_LEFT => arg(0) << arg(1),
            OpCode::CPUI_SUBPIECE => arg(0) >> (8 * arg(1)),
            OpCode::CPUI_INT_EQUAL => (arg(0) == arg(1)) as u128,
            OpCode::CPUI_INT_NOTEQUAL => (arg(0) != arg(1)) as u128,
            OpCode::CPUI_INT_LESSEQUAL => (arg(0) <= arg(1)) as u128,
            OpCode::CPUI_INT_SLESS => (signed(arg(0), vars[0].size) < signed(arg(1), vars[1].size)) as u128,
            OpCode::CPUI_INT_DIV => arg(0).checked_div(arg(1)).unwrap_or(0),
            OpCode::CPUI_INT_SDIV => {
                signed(arg(0), vars[0].size).checked_div(signed(arg(1), vars[1].size)).unwrap_or(0) as u128
            }
            OpCode::CPUI_FLOAT_ADD => (double(0) + double(1)).to_bits() as u128,
            OpCode::CPUI_FLOAT_FLOAT2FLOAT => (double(0) as f32).to_bits() as u128,
            OpCode::CPUI_FLOAT_LESS => (double(0) < double(1)) as u128,
            OpCode::CPUI_FLOAT_EQUAL => (double(0) == double(1)) as u128,
            OpCode::CPUI_FLOAT_NAN => double(0).is_nan() as u128,
            OpCode::CPUI_LOAD => {
                let ram = Some(Rc::clone(&self.ram));
                self.read(&VarnodeData { space: ram, offset: arg(1) as u64, size: out.unwrap().size })
            }
            OpCode::CPUI_CALLOTHER => {
                let name = self.user_ops[vars[0].offset as usize].clone();
                self.called.push(name);
                if out.is_none() {
                    return;
                }
                self.opaque
            }
            other => panic!("unexpected p-code op {other:?}"),
        };
        self.write(out.unwrap(), value & mask(out.unwrap().size));
    }
}

struct Processor {
    spec: &'static str,
    sleigh: Sleigh,
    /// An address and the doubleword there.
    memory: (u64, u64),
}

impl Processor {
    fn new(spec: &'static str) -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let sla = std::fs::read(root.join(format!("specs/Ghidra/Processors/PowerPC/data/languages/{spec}.sla"))).unwrap();
        let mut sleigh = Sleigh::new(Box::new(Bytes(Vec::new())), Box::new(ContextInternal::new()));
        sleigh.initialize_from_sla(&sla).unwrap();
        Processor { spec, sleigh, memory: (0, 0) }
    }

    fn register(&self, name: &str) -> VarnodeData {
        let reg = self.sleigh.get_register(name).unwrap();
        VarnodeData { space: reg.space.clone(), offset: reg.offset, size: reg.size }
    }

    /// Runs `word` with `inputs` set and `opaque` as the result of its user ops.
    fn run(&mut self, mnemonic: &str, word: u32, inputs: &[(&str, u128)], opaque: u128) -> Machine {
        let bytes = if self.spec.ends_with("_le") { word.to_le_bytes() } else { word.to_be_bytes() };
        self.sleigh.set_loader(Box::new(Bytes(bytes.to_vec())));
        let ram = Rc::clone(self.sleigh.base().manager().get_space_by_name("ram").unwrap());
        let addr = Address::new(Rc::clone(&ram), 0x1000);
        let mut asm = Mnemonic::default();
        assert_eq!(self.sleigh.print_assembly(&mut asm, &addr).unwrap(), 4, "{mnemonic}, {}", self.spec);
        assert_eq!(asm.0, mnemonic, "{}", self.spec);
        let mut user_ops = Vec::new();
        self.sleigh.get_user_op_names(&mut user_ops);
        let mut machine = Machine { ram, state: BTreeMap::new(), user_ops, opaque, called: Vec::new() };
        for (name, value) in inputs {
            machine.write(&self.register(name), *value);
        }
        let space = Some(Rc::clone(&machine.ram));
        machine.write(&VarnodeData { space, offset: self.memory.0, size: 8 }, self.memory.1.into());
        self.sleigh.one_instruction(&mut machine, &addr).unwrap();
        machine
    }
}

const ISA: [&str; 4] = ["ppc_64_isa_be", "ppc_64_isa_le", "ppc_64_isa_altivec_be", "ppc_64_isa_altivec_le"];

/// `op r3,r4,r5` with the overflow bit (0x400) and the record bit (1).
fn divide(xo: u32, bits: u32) -> u32 {
    31 << 26 | 3 << 21 | 4 << 16 | 5 << 11 | xo << 1 | bits
}

const FORMS: [(&str, u32); 4] = [("", 0), (".", 1), ("o", 0x400), ("o.", 0x401)];

/// (r4, r5, r3). A result of `None` does not fit in a word or divides by 0.
#[test]
fn divide_word_extended_shifts_the_dividend_up_by_32_bits() {
    let cases: [(&str, u32, u64, u64, Option<u64>); 9] = [
        ("divwe", 427, 0x52ec, 0x002b_c937_e361_7138, Some(0xffff_ffff_fffd_1a44)),
        ("divwe", 427, 0x0001_1d69_f63f_2e99, 0x474c_54e5_80d3_2be9, Some(0x13a2_06a1)),
        ("divwe", 427, 0x7fff_ffff_ffff_ffff, 0x1c6, Some(0xffff_ffff_ff6f_a5c8)),
        ("divwe", 427, 0x1234_5678_0000_0000, 2, Some(0)),
        ("divwe", 427, 1, 2, None),
        ("divwe", 427, 5, 0x1_0000_0000, None),
        ("divweu", 395, 1, 2, Some(0x8000_0000)),
        ("divweu", 395, 0xffff_ffff_0000_0001, 0xffff_ffff_0000_0003, Some(0x5555_5555)),
        ("divweu", 395, 3, 3, None),
    ];
    for spec in ISA {
        let mut cpu = Processor::new(spec);
        for (base, xo, a, b, expected) in cases {
            for (suffix, bits) in FORMS {
                let mnemonic = format!("{base}{suffix}");
                let m = cpu.run(&mnemonic, divide(xo, bits), &[("r4", a.into()), ("r5", b.into())], 0);
                let context = format!("{mnemonic} {a:#x},{b:#x}, {spec}");
                if let Some(expected) = expected {
                    let r3 = m.read(&cpu.register("r3")) as u64;
                    assert_eq!(r3, expected, "{context}: {r3:#x} for {expected:#x}");
                    if bits & 1 != 0 {
                        let flags = [8, 2, 4][((expected as i32).signum() + 1) as usize];
                        assert_eq!(m.read(&cpu.register("cr0")), flags, "{context}: cr0");
                    }
                }
                let overflow = (bits & 0x400 != 0 && expected.is_none()) as u128;
                assert_eq!(m.read(&cpu.register("xer_ov")), overflow, "{context}: xer_ov");
                assert_eq!(m.read(&cpu.register("xer_so")), overflow, "{context}: xer_so");
            }
        }
    }
}

/// The 128-bit dividend stays out of the p-code. The quotient is an opaque value of r4 and r5.
#[test]
fn divide_doubleword_extended_is_not_a_64_bit_divide() {
    for spec in ISA {
        let mut cpu = Processor::new(spec);
        for (suffix, bits) in FORMS {
            for (a, b, overflow) in [(2u128, 3u128, 0), (3, 3, 1), (0, 0, 1), (1 << 63, u64::MAX.into(), 0)] {
                let mnemonic = format!("divdeu{suffix}");
                let m = cpu.run(&mnemonic, divide(393, bits), &[("r4", a), ("r5", b)], 7);
                assert_eq!(m.called, ["divdeuOp"], "{mnemonic}, {spec}");
                assert_eq!(m.read(&cpu.register("r3")), 7, "{mnemonic}, {spec}");
                let overflow = if bits & 0x400 != 0 { overflow } else { 0 };
                assert_eq!(m.read(&cpu.register("xer_ov")), overflow, "{mnemonic} {a:#x},{b:#x}, {spec}");
            }
            let mnemonic = format!("divde{suffix}");
            let m = cpu.run(&mnemonic, divide(425, bits), &[("r4", 1), ("r5", 3)], 1);
            assert_eq!(m.called.last().unwrap(), "divdeOp", "{mnemonic}, {spec}");
            assert_eq!(m.read(&cpu.register("r3")), 1, "{mnemonic}, {spec}");
            assert_eq!(m.read(&cpu.register("xer_ov")), (bits & 0x400 != 0) as u128, "{mnemonic}, {spec}");
        }
    }
}

fn vector(high: u64, low: u64) -> u128 {
    (high as u128) << 64 | low as u128
}

/// Doubleword 0 of a VSR is its most significant half, and `f0`-`f31` name it.
#[test]
fn scalar_vsx_operands_are_doubleword_0() {
    let (a, b) = (vector(2.5f64.to_bits(), 100f64.to_bits()), vector(0.25f64.to_bits(), 200f64.to_bits()));
    for spec in ISA {
        let mut cpu = Processor::new(spec);
        for (word, names) in [(0xf022_1900, ["vs2", "vs3", "vs1"]), (0xf022_1907, ["vs34", "vs35", "vs33"])] {
            let m = cpu.run("xsadddp", word, &[(names[0], a), (names[1], b)], 0);
            assert_eq!((m.read(&cpu.register(names[2])) >> 64) as u64, 2.75f64.to_bits(), "xsadddp, {spec}");
        }
        let m = cpu.run("xsadddp", 0xf022_1900, &[("f2", 2.5f64.to_bits().into()), ("f3", 0.25f64.to_bits().into())], 0);
        assert_eq!(m.read(&cpu.register("f1")) as u64, 2.75f64.to_bits(), "xsadddp, {spec}");

        let m = cpu.run("xscvdpspn", 0xf020_1c2c, &[("vs3", a)], 0);
        assert_eq!((m.read(&cpu.register("vs1")) >> 64) as u64, 0x4020_0000_4020_0000, "xscvdpspn, {spec}");

        for (mnemonic, word, target) in
            [("lxsdx", 0x7c24_2c98, "f1"), ("lxsd", 57 << 26 | 1 << 21 | 4 << 16 | 0x100 | 2, "vr1_64_0")]
        {
            cpu.memory = (0x2100, 2.5f64.to_bits());
            let m = cpu.run(mnemonic, word, &[("r4", 0x2000), ("r5", 0x100)], 0);
            assert_eq!(m.read(&cpu.register(target)) as u64, 2.5f64.to_bits(), "{mnemonic}, {spec}");
        }
    }
}

/// P-code has no float-to-float truncation, so `friz` is the user op the decompiler types as one.
#[test]
fn friz_gives_a_float() {
    for spec in ISA {
        let mut cpu = Processor::new(spec);
        for (mnemonic, word) in [("friz", 0xfc20_1350), ("friz.", 0xfc20_1351)] {
            let rounded = (-2f64).to_bits();
            let m = cpu.run(mnemonic, word, &[("f2", (-2.75f64).to_bits().into())], rounded.into());
            assert_eq!(m.called, ["FLOAT_TRUNC"], "{mnemonic}, {spec}");
            assert_eq!(m.read(&cpu.register("f1")) as u64, rounded, "{mnemonic}, {spec}");
            assert_eq!(m.read(&cpu.register("fp_cc0")), 1, "{mnemonic}, {spec}: the result is negative");
        }
    }
}

fn check_cr6(cpu: &mut Processor, mnemonic: &str, word: u32, target: &str) {
    let bounds = mnemonic == "vcmpbfp.";
    for (result, flags) in [
        (u128::MAX, if bounds { 0 } else { 8 }),
        (0, 2),
        (vector(u64::MAX, 0), 0),
        (vector(0, u64::MAX), 0),
        (0xff, 0),
        (!0xff, 0),
        (0xff << 120, 0),
        (!(0xff << 120), 0),
    ] {
        let m = cpu.run(mnemonic, word, &[("cr6", 0xf)], result);
        assert_eq!(m.read(&cpu.register("cr6")), flags, "{mnemonic} {result:#x}, {}", cpu.spec);
        assert_eq!(m.read(&cpu.register(target)), result, "{mnemonic} {result:#x}, {}", cpu.spec);
        let without_record = cpu.run(mnemonic.trim_end_matches('.'), word & !(1 << 10), &[("cr6", 5)], result);
        assert_eq!(without_record.read(&cpu.register("cr6")), 5, "{mnemonic}, {}", cpu.spec);
    }
}

#[test]
fn vector_compares_with_the_record_bit_set_cr6() {
    let altivec = [
        ("vcmpbfp.", 966),
        ("vcmpeqfp.", 198),
        ("vcmpgefp.", 454),
        ("vcmpgtfp.", 710),
        ("vcmpequb.", 6),
        ("vcmpequh.", 70),
        ("vcmpequw.", 134),
        ("vcmpequd.", 199),
        ("vcmpgtsb.", 774),
        ("vcmpgtsh.", 838),
        ("vcmpgtsw.", 902),
        ("vcmpgtsd.", 967),
        ("vcmpgtub.", 518),
        ("vcmpgtuh.", 582),
        ("vcmpgtuw.", 646),
        ("vcmpgtud.", 711),
        ("vcmpneb.", 7),
        ("vcmpneh.", 71),
        ("vcmpnew.", 135),
        ("vcmpnezb.", 263),
        ("vcmpnezh.", 327),
        ("vcmpnezw.", 391),
    ];
    for spec in ["ppc_32_be", "ppc_32_le", "ppc_64_be", "ppc_64_le", "ppc_64_isa_altivec_be", "ppc_64_isa_altivec_le"] {
        let mut cpu = Processor::new(spec);
        for (mnemonic, xo) in altivec {
            check_cr6(&mut cpu, mnemonic, 4 << 26 | 1 << 21 | 2 << 16 | 3 << 11 | 1 << 10 | xo, "vs33");
        }
    }
    let vsx = [
        ("xvcmpeqsp.", 67),
        ("xvcmpgtsp.", 75),
        ("xvcmpgesp.", 83),
        ("xvcmpnesp.", 91),
        ("xvcmpeqdp.", 99),
        ("xvcmpgtdp.", 107),
        ("xvcmpgedp.", 115),
        ("xvcmpnedp.", 123),
    ];
    for spec in ISA {
        let mut cpu = Processor::new(spec);
        for (mnemonic, xo) in vsx {
            check_cr6(&mut cpu, mnemonic, 60 << 26 | 1 << 21 | 2 << 16 | 3 << 11 | 1 << 10 | xo << 3, "vs1");
        }
    }
}
