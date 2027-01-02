//! SPARC integer `ldd`/`std` and `ldda`/`stda` move both registers of an even/odd pair.
//! The expected registers and memory are what qemu-sparc64 and qemu-sparc32plus give.
use std::{cell::RefCell, path::PathBuf, rc::Rc};

use kuna_base::{address::Address, error::KunaResult, space::AddrSpace};
use kuna_num::pcoderaw::PcodeOpRaw;
use kuna_sleigh::{
    emulate::{BreakCallBack, BreakTableCallBack, Emulate, EmulateMemory, EmulatePcodeCache},
    globalcontext::ContextInternal,
    loadimage::LoadImage,
    memstate::{MemoryHashOverlay, MemoryState},
    sleigh::Sleigh,
    translate::Translate,
};

const BUF: u64 = 0x4000;
const NAMES: [&str; 32] = [
    "g0", "g1", "g2", "g3", "g4", "g5", "g6", "g7", "o0", "o1", "o2", "o3", "o4", "o5", "sp", "o7",
    "l0", "l1", "l2", "l3", "l4", "l5", "l6", "l7", "i0", "i1", "i2", "i3", "i4", "i5", "fp", "i7",
];

struct Word(u32);
impl LoadImage for Word {
    fn get_file_name(&self) -> &str {
        "synthetic-sparc-register-pair"
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _: i64) {}
    fn load_fill(&mut self, out: &mut [u8], addr: &Address) -> KunaResult<()> {
        let bytes = self.0.to_be_bytes();
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = addr
                .get_offset()
                .checked_sub(0x1000)
                .and_then(|offset| bytes.get(offset as usize + i))
                .copied()
                .unwrap_or(0);
        }
        Ok(())
    }
}

/// `segment(asi)`: the base of the address space, 0 here.
struct FlatSegment;
impl BreakCallBack for FlatSegment {
    fn pcode_callback(
        &mut self,
        emulator: &mut dyn EmulateMemory,
        op: &PcodeOpRaw,
    ) -> KunaResult<bool> {
        let state = emulator.get_memory_state();
        state
            .borrow_mut()
            .set_value_data(op.get_output().unwrap(), 0)?;
        Ok(true)
    }
}

fn sparc(bits: u32, word: u32) -> Sleigh {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = std::fs::read(root.join(format!(
        "specs/Ghidra/Processors/Sparc/data/languages/SparcV9_{bits}.sla"
    )))
    .unwrap();
    let mut sleigh = Sleigh::new(Box::new(Word(word)), Box::new(ContextInternal::new()));
    sleigh.initialize_from_sla(&sla).unwrap();
    sleigh
}

struct Machine {
    state: Rc<RefCell<MemoryState>>,
    ram: Rc<AddrSpace>,
}

impl Machine {
    /// Run one instruction on bytes 80 81 82 .. at BUF.
    fn run(bits: u32, word: u32, registers: &[(&str, u64)]) -> Self {
        let sleigh = sparc(bits, word);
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
        let bytes: Vec<u8> = (0x80..0xc0).collect();
        state.set_chunk(&bytes, &ram, BUF).unwrap();
        for (name, value) in registers {
            state.set_value_by_name(name, *value).unwrap();
        }
        let state = Rc::new(RefCell::new(state));
        let mut table = BreakTableCallBack::new(Rc::clone(&trans));
        table
            .register_pcode_callback("segment", Rc::new(RefCell::new(FlatSegment)))
            .unwrap();
        let mut emulator = EmulatePcodeCache::new(
            trans,
            manager,
            Rc::clone(&state),
            Rc::new(RefCell::new(table)),
        );
        emulator
            .set_execute_address(&Address::new(Rc::clone(&ram), 0x1000))
            .unwrap();
        emulator.execute_instruction().unwrap();
        Machine { state, ram }
    }

    fn register(&self, name: &str) -> u64 {
        self.state.borrow().get_value_by_name(name).unwrap()
    }

    fn memory(&self, offset: u64) -> u32 {
        self.state
            .borrow()
            .get_value(&self.ram, BUF + offset, 4)
            .unwrap() as u32
    }
}

fn memory_op(op3: u32, rd: u32, rs1: u32, low: u32) -> u32 {
    3 << 30 | rd << 25 | op3 << 19 | rs1 << 14 | low
}

const LDD: u32 = 0x03;
const STD: u32 = 0x07;
const LDDA: u32 = 0x13;
const STDA: u32 = 0x17;
const SIMM: u32 = 1 << 13;
const O4: u32 = 12;
const O0: u32 = 8;
const ASI_PRIMARY: u32 = 0x80 << 5;

/// The addressing forms of `op3` (plain, or alternate-space) and the offset each one names:
/// `[%o0+%o4]` and `[%o0+8]` with %o4 = 16, `[%o0]` as register and as immediate.
fn forms(plain: u32, alternate: u32) -> [(u32, u32, u64); 7] {
    [
        (plain, O4, 16),
        (plain, SIMM | 8, 8),
        (plain, 0, 0),
        (plain, SIMM, 0),
        (alternate, ASI_PRIMARY | O4, 16),
        (alternate, SIMM | 8, 8),
        (alternate, SIMM, 0),
    ]
}

/// Every pair for the `[%o0+8]` forms, and %g0, %o2 and %sp for the others.
fn destinations(operand: u32) -> Vec<u32> {
    if operand == SIMM | 8 {
        (0..32)
            .step_by(2)
            .filter(|rd| *rd != O0 && *rd != O4)
            .collect()
    } else {
        vec![0, 10, 14]
    }
}

fn word_at(offset: u64) -> u32 {
    let first = 0x80 + offset as u32;
    u32::from_be_bytes([
        first as u8,
        first as u8 + 1,
        first as u8 + 2,
        first as u8 + 3,
    ])
}

const VALUES: [u64; 2] = [0x5555_6666_7777_8888, 0x9999_aaaa_bbbb_cccc];

fn low(value: u64, bits: u32) -> u64 {
    if bits == 32 {
        value & 0xffff_ffff
    } else {
        value
    }
}

#[test]
fn doubleword_loads_write_both_registers() {
    for bits in [32, 64] {
        for (op3, operand, offset) in forms(LDD, LDDA) {
            for rd in destinations(operand) {
                let (even, odd) = (NAMES[rd as usize], NAMES[rd as usize + 1]);
                let machine = Machine::run(
                    bits,
                    memory_op(op3, rd, O0, operand),
                    &[
                        ("g0", 0),
                        ("o0", BUF),
                        ("o4", 16),
                        ("ASI", 0x80),
                        ("didrestore", 0),
                        (odd, low(VALUES[1], bits)),
                    ],
                );
                let context = format!("SPARC{bits} op3={op3:#x} operand={operand:#x} rd={even}");
                let first = if rd == 0 {
                    0
                } else {
                    u64::from(word_at(offset))
                };
                assert_eq!(machine.register(even), first, "{context}");
                assert_eq!(
                    machine.register(odd),
                    u64::from(word_at(offset + 4)),
                    "{context}"
                );
                assert_eq!(
                    machine.register("didrestore"),
                    u64::from(odd == "o7"),
                    "{context}"
                );
            }
        }
    }
}

#[test]
fn doubleword_loads_read_the_address_before_they_write_the_pair() {
    for bits in [32, 64] {
        for (op3, asi) in [(LDD, 0), (LDD, SIMM), (LDDA, ASI_PRIMARY), (LDDA, SIMM)] {
            for rs1 in [10, 11] {
                let machine = Machine::run(
                    bits,
                    memory_op(op3, 10, rs1, asi),
                    &[(NAMES[rs1 as usize], BUF), ("ASI", 0x80), ("g0", 0)],
                );
                let context = format!("SPARC{bits} op3={op3:#x} asi={asi:#x} rs1={rs1}");
                assert_eq!(machine.register("o2"), 0x8081_8283, "{context}");
                assert_eq!(machine.register("o3"), 0x8485_8687, "{context}");
            }
        }
    }
}

#[test]
fn doubleword_stores_write_both_registers() {
    for bits in [32, 64] {
        for (op3, operand, offset) in forms(STD, STDA) {
            for rd in destinations(operand) {
                let (even, odd) = (NAMES[rd as usize], NAMES[rd as usize + 1]);
                let machine = Machine::run(
                    bits,
                    memory_op(op3, rd, O0, operand),
                    &[
                        ("o0", BUF),
                        ("o4", 16),
                        ("ASI", 0x80),
                        (even, low(VALUES[0], bits)),
                        (odd, low(VALUES[1], bits)),
                    ],
                );
                let context = format!("SPARC{bits} op3={op3:#x} operand={operand:#x} rd={even}");
                for at in (0..64).step_by(4) {
                    let expected = match at {
                        _ if at == offset && rd == 0 => 0,
                        _ if at == offset => VALUES[0] as u32,
                        _ if at == offset + 4 => VALUES[1] as u32,
                        _ => word_at(at),
                    };
                    assert_eq!(machine.memory(at), expected, "{context} at {at}");
                }
            }
        }
    }
}

#[test]
fn twin_asi_loads_two_extended_words() {
    let twin = [
        0x22, 0x23, 0x24, 0x26, 0x27, 0x2a, 0x2b, 0x2c, 0x2e, 0x2f, 0x34, 0x3c, 0xe2, 0xe3, 0xea,
        0xeb,
    ];
    let check = |asi: u32, form: u32, rd: u32, rs1: u32| {
        let machine = Machine::run(
            64,
            memory_op(LDDA, rd, rs1, form),
            &[
                ("g0", 0),
                ("ASI", u64::from(asi)),
                (NAMES[rs1 as usize], BUF),
            ],
        );
        let (first, second) = if twin.contains(&asi) {
            (0x8081_8283_8485_8687, 0x8889_8a8b_8c8d_8e8f)
        } else {
            (0x8081_8283, 0x8485_8687)
        };
        let context = format!("ASI {asi:#x} form={form:#x} rd={rd} rs1={rs1}");
        let first = if rd == 0 { 0 } else { first };
        assert_eq!(machine.register(NAMES[rd as usize]), first, "{context}");
        assert_eq!(
            machine.register(NAMES[rd as usize + 1]),
            second,
            "{context}"
        );
    };
    for asi in 0..256u32 {
        // ldda [%o0] asi,%o2 ; ldda [%o0] %asi,%o2
        check(asi, asi << 5, 10, O0);
        check(asi, SIMM, 10, O0);
    }
    for asi in [0x80, 0xe2] {
        for (rd, rs1) in [(10, 10), (10, 11), (0, O0)] {
            check(asi, asi << 5, rd, rs1);
            check(asi, SIMM, rd, rs1);
        }
    }
}

#[test]
fn an_odd_destination_is_not_an_instruction() {
    for bits in [32, 64] {
        for op3 in [LDD, STD, LDDA, STDA] {
            for rd in [1, 9, 15, 31] {
                let sleigh = sparc(bits, memory_op(op3, rd, O0, SIMM | 8));
                let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
                assert!(
                    sleigh
                        .instruction_length(&Address::new(ram, 0x1000))
                        .is_err(),
                    "SPARC{bits} op3={op3:#x} rd={rd}"
                );
            }
        }
    }
}
