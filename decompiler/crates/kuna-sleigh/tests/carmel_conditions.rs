//! Observe both condition channels after each issued packet, not each lane.
use std::{cell::RefCell, rc::Rc};

use crate::carmel_machine;

use kuna_base::address::Address;
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulatePcodeCache},
    translate::Translate,
};

#[test]
fn condition_selectors_and_swaps_sample_once_per_issue_including_filled_slots() {
    // nop || nop; goto 6 {1} || nop; nop || nop; goto 8 || nop; nop || nop.
    let words = [0x2bec00u32, 0x2bec00, 0x2b0022, 0x2bec00, 0x2bec00, 0x2bec00,
        0x2b0010, 0x2bec00, 0x2bec00, 0x2bec00];
    let bytes = words.into_iter().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect();
    let sleigh = carmel_machine::program(bytes, &[]);
    let manager = sleigh.base().manager_rc();
    let code = Rc::clone(manager.get_space_by_name("CODE").unwrap());
    let memory = carmel_machine::memory(&sleigh, &["unique", "register"]);
    let trans: Rc<dyn Translate> = sleigh;
    let state = Rc::new(RefCell::new(memory));
    let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
    let mut cpu = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks);
    // Copy one input into CE1 and invert the neighbouring selector into
    // CE2. One-hot flags distinguish a wrong position from a constant.
    // The last two selectors read zero even when the top bits are set.
    const BITS: [u32; 16] = [1, 7, 0, 6, 2, 8, 4, 10, 3, 9, 5, 11, 12, 13, 16, 16];
    for (shift, table) in [(8, 0xf0u64), (4, 0xcc), (0, 0xaa)] {
        for sel in 0..16 {
            for bit in 0..16 {
                let old = 1u64 << bit;
                let init = [
                    ("est", old), ("ccfg1", 0x1000 | (sel as u64) << shift),
                    ("ccfg2", 0x1000 | ((sel ^ 1) as u64) << shift), ("ctbl", table | (table ^ 0xff) << 8),
                ];
                for (reg, value) in init {
                    state.borrow_mut().set_value_by_name(reg, value).unwrap();
                }
                cpu.set_execute_address(&Address::new(Rc::clone(&code), 0)).unwrap();
                cpu.execute_instruction().unwrap();
                let actual = state.borrow().get_value_by_name("est").unwrap() >> 12 & 3;
                let want = u64::from(BITS[sel] == bit) | (u64::from(BITS[sel ^ 1] != bit) << 1);
                assert_eq!(actual, want, "selector {sel}, shift {shift}, bit {bit}");
            }
        }
    }
    // The static or full neighbour keeps its old bit even when its
    // lookup would also change. The other channel uses its own table.
    for (first, second, after) in [(0x1000, 0x2000, 0), (0x3000, 0, 0x3000)] {
        for (reg, value) in [("est", 0x5041), ("ccfg1", first), ("ccfg2", second), ("ctbl", 0xff00)] {
            state.borrow_mut().set_value_by_name(reg, value).unwrap();
        }
        cpu.set_execute_address(&Address::new(Rc::clone(&code), 0)).unwrap();
        cpu.execute_instruction().unwrap();
        assert_eq!(state.borrow().get_value_by_name("est").unwrap(), after | 0x4041, "{first:#x}, {second:#x}");
    }
    // Each table copies its third input: old CE2 for channel one and old CE1
    // for channel two. Sequential updates would make both bits equal.
    for (mode, after) in [(0, 0x2000), (0x1000, 0x2000), (0x2000, 0x1000), (0x3000, 0x1000)] {
        for (reg, value) in [("est", 0x5041), ("ccfg1", mode | 13), ("ccfg2", mode | 12), ("ctbl", 0xaaaa)] {
            state.borrow_mut().set_value_by_name(reg, value).unwrap();
        }
        cpu.set_execute_address(&Address::new(Rc::clone(&code), 0)).unwrap();
        // The first jump and its filled slot swap twice. Empty clocks never swap.
        for (next, flags) in [(2, after), (6, after), (8, 0x1000)] {
            cpu.execute_instruction().unwrap();
            assert_eq!(cpu.get_execute_address().get_offset(), next * 3);
            assert_eq!(state.borrow().get_value_by_name("est").unwrap(), flags | 0x4041, "mode {mode:#x}, next {next}");
        }
    }
}
