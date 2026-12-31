//! TriCore TC1.6.2 instruction set, DIV and DIV.U (RR), DVADJ, DVSTEP and
//! DVSTEP.U (RRR).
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
    // DVSTEP.U with distinct E2,E4,D6; in-place E2,E2,D6; divisor in either half
    // of E14. Then DVINIT E2,D4,D6; DVSTEP E2,E2,D6; DVADJ E2,E2,D6 and, with the
    // divisor in the result pair, DVADJ E2,E4,D3. Last DIV and DIV.U E2,D4,D6.
    let code = vec![
        0x6b, 0x60, 0xe0, 0x24, 0x6b, 0x60, 0xe0, 0x22, 0x6b, 0xe0, 0xe0, 0xe4, 0x6b, 0xf0,
        0xe0, 0xe4, 0x4b, 0x64, 0xa0, 0x21, 0x6b, 0x60, 0xf0, 0x22, 0x6b, 0x60, 0xd0, 0x22,
        0x6b, 0x30, 0xd0, 0x24, 0x4b, 0x64, 0x01, 0x22, 0x4b, 0x64, 0x11, 0x22, 0, 0,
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
            space, 8, 64, 512, None,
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
fn an_adjusted_sequence_divides_signed_words() {
    let (mut cpu, state, start) = machine();
    let values = [0, 1, 7, 8, i32::MAX, -1, -7, -8, i32::MIN + 1, i32::MIN];
    for dividend in values {
        for divisor in values.into_iter().filter(|&d| d != 0) {
            state.borrow_mut().set_value_by_name("d4", dividend as u32 as u64).unwrap();
            state.borrow_mut().set_value_by_name("d6", divisor as u32 as u64).unwrap();
            for offset in [16, 20, 20, 20, 20, 24] {
                cpu.set_execute_address(&(&start + offset)).unwrap();
                cpu.execute_instruction().unwrap();
            }
            let regs = state.borrow();
            let result = |name| regs.get_value_by_name(name).unwrap() as u32 as i32;
            assert_eq!(result("d2"), dividend.wrapping_div(divisor), "{dividend} / {divisor}");
            assert_eq!(result("d3"), dividend.wrapping_rem(divisor), "{dividend} % {divisor}");
        }
    }
}

/// Values from QEMU's tc37x. The remainder and quotient stay when the remainder
/// is larger than the divisor or equals it without being negative.
#[test]
fn an_adjustment_keeps_a_remainder_of_any_size() {
    let (mut cpu, state, start) = machine();
    for (offset, divisor_name, pair, quotient, remainder, divisor, expected) in [
        (24, "d6", ("d2", "d3"), 5, 9, 7, (5, 9)),
        (24, "d6", ("d2", "d3"), 5, 7, 7, (5, 7)),
        (24, "d6", ("d2", "d3"), 0xffff_ffff, 0, 0, (0xffff_ffff, 0)),
        (24, "d6", ("d2", "d3"), 5, 0xffff_fff9, 0xffff_fff9, (6, 0)),
        (28, "d3", ("d4", "d5"), 0xffff_fffe, 0xffff_fff9, 7, (0xffff_fffe, 0)),
        (28, "d3", ("d4", "d5"), 0xffff_fffe, 0xffff_fffa, 7, (0xffff_ffff, 0xffff_fffa)),
    ] {
        state.borrow_mut().set_value_by_name(pair.0, quotient).unwrap();
        state.borrow_mut().set_value_by_name(pair.1, remainder).unwrap();
        state.borrow_mut().set_value_by_name(divisor_name, divisor).unwrap();
        cpu.set_execute_address(&(&start + offset)).unwrap();
        cpu.execute_instruction().unwrap();
        let regs = state.borrow();
        let result = (regs.get_value_by_name("d2").unwrap(), regs.get_value_by_name("d3").unwrap());
        assert_eq!(result, expected, "{quotient:#x}, {remainder:#x} by {divisor:#x}");
    }
}

/// V tells of a zero divisor and, for DIV, of the most negative word divided by
/// -1. SV collects it, AV is cleared, and C, SAV and the rest of PSW are kept.
#[test]
fn a_division_sets_the_overflow_flags() {
    let (mut cpu, state, start) = machine();
    let (v, sv, av) = (1u64 << 30, 1u64 << 29, 1u64 << 28);
    for (offset, signed) in [(32, true), (36, false)] {
        for (dividend, divisor) in
            [(7, 2), (0, 0), (0x8000_0000, 0), (0x8000_0000, 0xffff_ffff), (0x8000_0001, 0xffff_ffff), (0x8000_0000, 1)]
        {
            let overflow = divisor == 0 || (signed && dividend == 0x8000_0000 && divisor == 0xffff_ffff);
            for psw in [0xb80, 0xffff_ffff, 0xb80 | sv, 0xb80 | v | av, 0x8800_0b80] {
                state.borrow_mut().set_value_by_name("d4", dividend).unwrap();
                state.borrow_mut().set_value_by_name("d6", divisor).unwrap();
                state.borrow_mut().set_value_by_name("PSW", psw).unwrap();
                cpu.set_execute_address(&(&start + offset)).unwrap();
                // The flags are written before p-code refuses a zero divisor.
                assert_eq!(cpu.execute_instruction().is_err(), divisor == 0);
                let expected = (psw & !(v | av)) | if overflow { v | sv } else { 0 };
                assert_eq!(
                    state.borrow().get_value_by_name("PSW").unwrap(),
                    expected,
                    "{dividend:#x} by {divisor:#x}, signed {signed}, PSW {psw:#x}"
                );
            }
        }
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
