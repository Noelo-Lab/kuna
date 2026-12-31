//! TriCore TC1.6.2 instruction set, DVSTEP.U (RRR), pp. 3-95–96.
use std::{cell::RefCell, path::PathBuf, rc::Rc};

use kuna_base::address::Address;
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulatePcodeCache},
    globalcontext::ContextInternal,
    loadimage::RawLoadImage,
    memstate::{MemoryHashOverlay, MemoryState},
    sleigh::Sleigh,
    translate::Translate,
};

fn machine() -> (EmulatePcodeCache, Rc<RefCell<MemoryState>>, Address) {
    // Distinct E2,E4,D6; in-place E2,E2,D6; divisor in either half of E14.
    let code = vec![
        0x6b, 0x60, 0xe0, 0x24, 0x6b, 0x60, 0xe0, 0x22, 0x6b, 0xe0, 0xe0, 0xe4, 0x6b, 0xf0,
        0xe0, 0xe4, 0, 0,
    ];
    let image = RawLoadImage::from_bytes("dvstep.u", code);
    let mut sleigh = Sleigh::new(Box::new(image), Box::new(ContextInternal::new()));
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = root.join("specs/Ghidra/Processors/tricore/data/languages/tricore.sla");
    sleigh
        .initialize_from_sla(&std::fs::read(sla).unwrap())
        .unwrap();
    let manager = sleigh.base().manager_rc();
    let start = Address::new(Rc::clone(manager.get_space_by_name("ram").unwrap()), 0);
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
    let emulator = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks);
    (emulator, state, start)
}

#[test]
fn result_pair_can_overlap_the_divisor() {
    let (mut cpu, state, start) = machine();
    for (offset, divisor) in [(8, "d14"), (12, "d15")] {
        state
            .borrow_mut()
            .set_value_by_name("e4", 0xf1234567)
            .unwrap();
        state.borrow_mut().set_value_by_name(divisor, 17).unwrap();
        cpu.set_execute_address(&(&start + offset)).unwrap();
        cpu.execute_instruction().unwrap();
        let regs = state.borrow();
        // 0xf1 / 17 = 14 remainder 3, with 24 dividend bits still to consume.
        assert_eq!(regs.get_value_by_name("d14").unwrap(), 0x2345670e);
        assert_eq!(regs.get_value_by_name("d15").unwrap(), 3);
        assert_eq!(regs.get_value_by_name("e4").unwrap(), 0xf1234567);
    }
}

#[test]
fn four_steps_divide_unsigned_words() {
    let (mut cpu, state, start) = machine();
    for dividend in [0, 0x80000001, 0xf1234567, 0xffffffff] {
        for divisor in [1, 17, 0x7fffffff, 0x80000000, 0x80000001, 0xffffffff] {
            state.borrow_mut().set_value_by_name("e4", dividend).unwrap();
            state.borrow_mut().set_value_by_name("d6", divisor).unwrap();
            cpu.set_execute_address(&start).unwrap();
            cpu.execute_instruction().unwrap();
            for _ in 0..3 {
                cpu.set_execute_address(&(&start + 4)).unwrap();
                cpu.execute_instruction().unwrap();
            }
            let regs = state.borrow();
            assert_eq!(regs.get_value_by_name("d2").unwrap(), dividend / divisor);
            assert_eq!(regs.get_value_by_name("d3").unwrap(), dividend % divisor);
            assert_eq!(regs.get_value_by_name("e4").unwrap(), dividend);
            assert_eq!(regs.get_value_by_name("d6").unwrap(), divisor);
        }
    }
}
