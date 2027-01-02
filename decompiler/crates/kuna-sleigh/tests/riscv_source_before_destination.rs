//! RISC-V instructions that name one register twice read it before they write it.
//! The expected registers are what qemu-riscv64 gives.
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

/// One instruction at 0x1000, `c.nop` everywhere else.
struct Bytes(Vec<u8>);
impl LoadImage for Bytes {
    fn get_file_name(&self) -> &str {
        "synthetic-riscv-aliased-operand"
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
                .unwrap_or(u8::from((addr.get_offset() + i as u64) % 2 == 0));
        }
        Ok(())
    }
}

struct Machine {
    emulator: EmulatePcodeCache,
    state: Rc<RefCell<MemoryState>>,
}

impl Machine {
    fn run(spec: &str, bytes: &[u8], registers: &[(&str, u64)]) -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let sla = std::fs::read(root.join(format!(
            "specs/Ghidra/Processors/RISCV/data/languages/{spec}.sla"
        )))
        .unwrap();
        let mut sleigh = Sleigh::new(
            Box::new(Bytes(bytes.to_vec())),
            Box::new(ContextInternal::new()),
        );
        sleigh.initialize_from_sla(&sla).unwrap();
        let manager = sleigh.base().manager_rc();
        let ram: Rc<AddrSpace> = Rc::clone(manager.get_space_by_name("ram").unwrap());
        let trans: Rc<dyn Translate> = Rc::new(sleigh);
        let mut state = MemoryState::new(Rc::clone(&trans));
        for name in ["ram", "register", "csreg", "unique"] {
            let space = Rc::clone(manager.get_space_by_name(name).unwrap());
            state.set_memory_bank(Rc::new(RefCell::new(MemoryHashOverlay::new(
                space, 8, 64, 64, None,
            ))));
        }
        for (name, value) in registers {
            state.set_value_by_name(name, *value).unwrap();
        }
        let state = Rc::new(RefCell::new(state));
        let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
        let mut emulator = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks);
        emulator
            .set_execute_address(&Address::new(ram, 0x1000))
            .unwrap();
        emulator.execute_instruction().unwrap();
        Machine { emulator, state }
    }

    fn next(&self) -> u64 {
        self.emulator.get_execute_address().get_offset()
    }

    fn read(&self, name: &str) -> u64 {
        self.state.borrow().get_value_by_name(name).unwrap()
    }
}

/// The 64-bit languages and the 32-bit ones, by `.sla`.
const SPECS: [&str; 3] = ["riscv.lp64d", "riscv.ilp32d", "andestar_v5"];
const NAMES: [&str; 32] = [
    "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4",
    "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
    "t5", "t6",
];

#[test]
fn an_indirect_call_goes_to_the_old_value_of_its_register() {
    for spec in SPECS {
        for rs1 in [1, 5, 8, 10, 15, 31] {
            let name = NAMES[rs1];
            // c.jalr rs1
            let word = 0x9002 | (rs1 as u16) << 7;
            let machine = Machine::run(spec, &word.to_le_bytes(), &[(name, 0x2000)]);
            assert_eq!(machine.next(), 0x2000, "{spec} c.jalr {name}");
            assert_eq!(machine.read("ra"), 0x1002, "{spec} c.jalr {name}");
            // c.jr rs1
            let word = 0x8002 | (rs1 as u16) << 7;
            let machine = Machine::run(spec, &word.to_le_bytes(), &[("ra", 7), (name, 0x2000)]);
            assert_eq!(machine.next(), 0x2000, "{spec} c.jr {name}");
            // jalr rd, 16(rs1), with rd = rs1 and with rd = ra
            for rd in [rs1, 1] {
                let word = 0x67 | (rd as u32) << 7 | (rs1 as u32) << 15 | 16 << 20;
                let machine = Machine::run(spec, &word.to_le_bytes(), &[(name, 0x2000)]);
                assert_eq!(machine.next(), 0x2010, "{spec} jalr x{rd}, 16({name})");
                assert_eq!(
                    machine.read(NAMES[rd]),
                    0x1004,
                    "{spec} jalr x{rd}, 16({name})"
                );
            }
        }
    }
}

#[test]
fn a_float_csr_swap_writes_the_old_value_of_its_register() {
    for spec in SPECS {
        // csrrw rd, csr, rs1: fflags (5 bits), frm (3 bits) and fcsr
        for (number, csr, mask) in [(1, "fflags", 0x1f), (2, "frm", 7), (3, "fcsr", 0xff)] {
            for (rd, rs1) in [(15, 15), (1, 1), (10, 15), (0, 15)] {
                let word = 0x1073 | rd << 7 | rs1 << 15 | number << 20;
                let machine = Machine::run(
                    spec,
                    &u32::to_le_bytes(word),
                    &[(csr, 0x65 & mask), (NAMES[rs1 as usize], 0x9a)],
                );
                let context = format!("{spec} {csr} x{rd}, x{rs1}");
                assert_eq!(machine.read(csr), 0x9a & mask, "{context}");
                if rd != 0 {
                    assert_eq!(machine.read(NAMES[rd as usize]), 0x65 & mask, "{context}");
                }
            }
        }
    }
}
