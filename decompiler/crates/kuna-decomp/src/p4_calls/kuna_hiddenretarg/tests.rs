//! Unit tests for the hidden-return argument veto.

use std::rc::Rc;

use kuna_base::space::spacetype;

use super::*;
use crate::kuna_calleedeadarg::CalleeEntryDead;

fn x8() -> Address {
    let reg = Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "register",
        false,
        8,
        1,
        3,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    Address::new(reg, 0x4040)
}

fn x8_bytes() -> Vec<(int4, u64)> {
    (0x4040u64..0x4048).map(|b| (3, b)).collect()
}

/// `add x0,x0,#1; ret`: x8 is neither read nor written, and the only path
/// returns. `proves_dead` wants a write before the RETURN; `never_takes` does not.
#[test]
fn a_leaf_that_never_touches_x8_does_not_take_it() {
    let leaf = CalleeEntryDead::from_parts(3, Vec::new(), vec![Vec::new()], true);
    assert!(leaf.never_takes(&x8(), 8));
    assert!(!leaf.proves_dead(&x8(), 8));
}

/// `str x0,[x8]; ret` is a real hidden return.
#[test]
fn a_callee_that_reads_x8_takes_it() {
    let reads = vec![(3, 0x4040, 8)];
    let mk = CalleeEntryDead::from_parts(3, reads, vec![Vec::new()], true);
    assert!(!mk.never_takes(&x8(), 8));
    let low_half = CalleeEntryDead::from_parts(3, vec![(3, 0x4040, 4)], vec![Vec::new()], true);
    assert!(!low_half.never_takes(&x8(), 8));
}

/// A path that leaves for unread code with x8 unwritten may hand it on; one
/// that wrote x8 first (`mov x8,#98; svc #0`) cannot.
#[test]
fn a_transfer_needs_x8_written_first() {
    let ret = || CalleeEntryDead::from_parts(3, Vec::new(), vec![Vec::new()], true);
    assert!(!ret().with_opaque_cut(Vec::new()).never_takes(&x8(), 8));
    assert!(ret().with_opaque_cut(x8_bytes()).never_takes(&x8(), 8));
    let target = Address::new(x8().get_space().unwrap().clone(), 0x1000);
    assert!(!ret().with_named_cut(target.clone(), Vec::new()).never_takes(&x8(), 8));
    assert!(ret().with_named_cut(target, x8_bytes()).never_takes(&x8(), 8));
}

#[test]
fn an_uncovered_walk_proves_nothing() {
    assert!(!CalleeEntryDead::default().never_takes(&x8(), 8));
    let no_cuts = CalleeEntryDead::from_parts(3, Vec::new(), Vec::new(), true);
    assert!(!no_cuts.never_takes(&x8(), 8));
    let incomplete = CalleeEntryDead::from_parts(3, Vec::new(), vec![Vec::new()], false);
    assert!(!incomplete.never_takes(&x8(), 8));
    let other_space = CalleeEntryDead::from_parts(4, Vec::new(), vec![Vec::new()], true);
    assert!(!other_space.never_takes(&x8(), 8));
}

/// `helper: svc #0; ret` reaches the kernel with the caller's x8, which it
/// reads as the syscall number; `mov x8,#98; svc #0` brings its own.
#[test]
fn a_system_call_with_x8_unwritten_takes_it() {
    let consumer = CalleeEntryDead::from_parts(3, Vec::new(), vec![Vec::new()], true)
        .with_trap_cut(Vec::new());
    assert!(consumer.traps_unwritten(&x8(), 8));
    assert!(!consumer.never_takes(&x8(), 8));
    let own = CalleeEntryDead::from_parts(3, Vec::new(), vec![Vec::new()], true)
        .with_trap_cut(x8_bytes());
    assert!(!own.traps_unwritten(&x8(), 8));
    assert!(own.never_takes(&x8(), 8));
}

/// `mov x8,x19; movk x8,#0xaea0,lsl #48` is `(x19 & 0xffffffffffff) |
/// 0xaea0000000000000`: bits 48..55 are known to be 0xa0 whatever `x19` is.
#[test]
fn a_blended_modifier_is_not_an_address() {
    let unknown = (0, 0);
    let constant = |c: u64| (u64::MAX, c);
    let blend = |d: u64| or_bits(and_bits(unknown, constant(0xffff_ffff_ffff)), constant(d << 48));
    assert!(mixed_address_sign(blend(0xaea0)));
    assert!(mixed_address_sign(constant(0xaea0_fff0_0a64_e488)));
    assert!(!mixed_address_sign(blend(0xae00)), "a tagged user address");
    assert!(!mixed_address_sign(blend(0xaeff)), "a tagged kernel address");
    assert!(!mixed_address_sign(constant(0xffff_fff0_0a64_e488)));
    assert!(!mixed_address_sign(unknown));
    assert!(!mixed_address_sign(or_bits(unknown, constant(0xaea0 << 48))), "bits the OR left open");
}

/// `mov w8,#-128` and `mov x8,#-1` leave numbers. An address of a global, or of the kernel's
/// half, is no small one.
#[test]
fn a_small_negative_number_is_not_an_address() {
    assert_eq!([0, 0xfff, 0xffff_ff80, u64::MAX].map(is_small), [true; 4]);
    assert_eq!([0x1000, 0x10_3010, 0xffff_f000, 0x1_ffff_ff80, u64::MAX - 0xfff].map(is_small), [false; 5]);
}
