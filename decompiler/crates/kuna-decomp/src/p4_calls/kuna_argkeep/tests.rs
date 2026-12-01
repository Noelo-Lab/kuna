//! Tests for the read and never-take evidence. The walks and the call-site
//! rules need a translator and a function; they are pinned end to end by
//! `tests/stages/kuna-argkeep.xml` and the `argkeep_round_trip` CLI test.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};

use crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead;

/// The register space is index 3 here; RSI at 0x30, RDI at 0x38.
const REG: i32 = 3;

fn reg(off: u64) -> Address {
    let space = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "register",
        false,
        8,
        1,
        REG,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    Address::new(space, off)
}

fn code(off: u64) -> Address {
    let space = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "ram",
        false,
        8,
        1,
        REG + 1,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    Address::new(space, off)
}

#[test]
fn a_read_on_an_abandoned_walk_still_counts() {
    let read_rdi = CalleeEntryDead::from_parts(REG, vec![(REG, 0x38, 8)], vec![(0x38..0x40).map(|b| (REG, b)).collect()], true);
    assert!(read_rdi.prefix_reads_low_byte(&reg(0x38), 8));
    let abandoned = read_rdi.abandoned();
    assert!(!abandoned.is_complete());
    assert!(!abandoned.proves_input(&reg(0x38), 8), "the shipped evidence needs a whole walk");
    assert!(abandoned.prefix_reads_low_byte(&reg(0x38), 8), "the test of rdi before the walk gave up is a read");
    assert!(!abandoned.prefix_reads_low_byte(&reg(0x30), 8), "a register it never read is not one");
}

#[test]
fn a_store_is_no_read() {
    let saved = CalleeEntryDead::from_parts(REG, vec![(REG, 0x30, 8)], Vec::new(), true).with_stored_byte(0x30);
    assert!(saved.proves_input(&reg(0x30), 8), "the shipped evidence counts the register save");
    assert!(!saved.prefix_reads_low_byte(&reg(0x30), 8), "a variadic register save takes nothing");
}

#[test]
fn a_register_handed_unwritten_to_a_call_is_answered_by_the_target() {
    let target = code(0x1000);
    let forwards = CalleeEntryDead::from_parts(REG, Vec::new(), Vec::new(), true).with_handed(target.clone(), Vec::new());
    assert!(!forwards.never_takes(&reg(0x30), 8), "on its own the walk cannot say");
    assert_eq!(forwards.never_takes_but_handed(&reg(0x30), 8), Some(vec![target.clone()]));
    let writes_first = CalleeEntryDead::from_parts(REG, Vec::new(), Vec::new(), true)
        .with_handed(target, (0x30..0x38).map(|b| (REG, b)).collect());
    assert_eq!(writes_first.never_takes_but_handed(&reg(0x30), 8), Some(Vec::new()), "the callee's own value goes on");
    let reads = CalleeEntryDead::from_parts(REG, vec![(REG, 0x30, 4)], vec![Vec::new()], true);
    assert_eq!(reads.never_takes_but_handed(&reg(0x30), 8), None);
}
