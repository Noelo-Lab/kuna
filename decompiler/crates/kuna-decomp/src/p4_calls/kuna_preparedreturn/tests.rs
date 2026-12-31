//! Tests for the callee-side evidence. The caller-side tests need a heritaged
//! function; `tests/stages/kuna-preparedreturn.xml` pins them end to end.

use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace};

use super::*;

const REG: i32 = 3;

fn space(name: &str, idx: i32) -> Rc<AddrSpace> {
    Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        name,
        true,
        4,
        1,
        idx,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ))
}

fn r3() -> Address {
    Address::new(space("register", REG), 0xc)
}

fn code(off: u64) -> Address {
    Address::new(space("ram", REG + 1), off)
}

fn r3_bytes() -> Vec<(int4, u64)> {
    (0xc..0x10).map(|b| (REG, b)).collect()
}

/// A body whose only path returns, having read `reads`.
fn body(reads: Vec<(int4, u64, int4)>) -> CalleeEntryDead {
    CalleeEntryDead::from_parts(REG, reads, vec![Vec::new()], true)
}

struct Table<'a> {
    bodies: &'a [(u64, CalleeEntryDead)],
    declared: &'a [u64],
    no_return: &'a [u64],
}

impl Targets for Table<'_> {
    fn node(&mut self, entry: &Address) -> Node {
        if self.declared.contains(&entry.get_offset()) {
            return Node::External;
        }
        self.bodies.iter().find(|(a, _)| *a == entry.get_offset()).map_or(Node::Unknown, |(_, d)| Node::Body(Rc::new(d.clone())))
    }

    fn no_return(&mut self, entry: &Address) -> bool {
        self.no_return.contains(&entry.get_offset())
    }
}

fn takes_none_with(bodies: &[(u64, CalleeEntryDead)], declared: &[u64], no_return: &[u64], entry: u64) -> bool {
    let mut table = Table { bodies, declared, no_return };
    tree_takes_none(&mut table, &code(entry), &r3(), 4, 0, &mut Vec::new())
}

fn takes_none(bodies: &[(u64, CalleeEntryDead)], declared: &[u64], entry: u64) -> bool {
    takes_none_with(bodies, declared, &[], entry)
}

/// A body that writes r3 and returns.
fn clobbers() -> CalleeEntryDead {
    CalleeEntryDead::from_parts(REG, Vec::new(), vec![r3_bytes()], true)
}

#[test]
fn a_body_that_returns_without_reading_the_register_takes_none() {
    assert!(takes_none(&[(0x100, body(Vec::new()))], &[], 0x100));
    assert!(!takes_none(&[(0x100, body(vec![(REG, 0xc, 4)]))], &[], 0x100), "addi r3,r3,1 reads it");
    assert!(!takes_none(&[(0x100, body(vec![(REG, 0xf, 1)]))], &[], 0x100), "one byte read is a read");
    assert!(!takes_none(&[], &[], 0x100), "no body to read");
    assert!(!takes_none(&[(0x100, body(Vec::new()).abandoned())], &[], 0x100), "an abandoned walk says nothing");
}

/// `bl z0; ...; str r0,[r3]`: the walk ends at the call, and what follows may
/// read a register the target left alone.
#[test]
fn a_register_handed_on_needs_a_target_nothing_comes_back_from() {
    let relay = || body(Vec::new()).with_handed(code(0x200), Vec::new());
    assert!(!takes_none(&[(0x100, relay()), (0x200, body(Vec::new()))], &[], 0x100), "the target leaves r3 alone");
    assert!(takes_none_with(&[(0x100, relay()), (0x200, body(Vec::new()))], &[], &[0x200], 0x100), "it does not return");
    assert!(takes_none(&[(0x100, relay()), (0x200, clobbers())], &[], 0x100), "it writes r3 before returning");
    assert!(!takes_none_with(&[(0x100, relay()), (0x200, body(vec![(REG, 0xc, 4)]))], &[], &[0x200], 0x100), "it reads r3");
    assert!(!takes_none(&[(0x100, relay())], &[], 0x100), "an import with no declaration");
    assert!(takes_none(&[(0x100, relay())], &[0x200], 0x100), "void __stack_chk_fail(void)");
    let writes_first = body(Vec::new()).with_handed(code(0x200), r3_bytes());
    assert!(takes_none(&[(0x100, writes_first)], &[], 0x100), "the body's own value goes on");
}

#[test]
fn a_transfer_the_walk_cannot_name_takes_the_register() {
    assert!(!takes_none(&[(0x100, body(Vec::new()).with_opaque_cut(Vec::new()))], &[], 0x100), "bctr with r3 unwritten");
}

#[test]
fn recursion_and_depth_end_the_walk() {
    let to = |t: u64| body(Vec::new()).with_handed(code(t), Vec::new());
    let all: Vec<u64> = (1..10).map(|k| 0x100 * k).collect();
    assert!(!takes_none_with(&[(0x100, to(0x100))], &[], &all, 0x100), "a body that calls itself");
    assert!(!takes_none_with(&[(0x100, to(0x200)), (0x200, to(0x100))], &[], &all, 0x100));
    let chain = |n: u64| -> Vec<(u64, CalleeEntryDead)> {
        (0..n).map(|k| (0x100 * (k + 1), if k + 1 == n { body(Vec::new()) } else { to(0x100 * (k + 2)) })).collect()
    };
    let deep = crate::p4_calls::kuna_callkeep::MAX_TREE_DEPTH as u64;
    assert!(takes_none_with(&chain(deep + 1), &[], &all, 0x100));
    assert!(!takes_none_with(&chain(deep + 2), &[], &all, 0x100));
}

#[test]
fn only_the_registers_the_callee_was_asked_about_are_decided() {
    let regs = vec![(r3(), 4), (Address::new(space("register", REG), 0x18), 8)];
    assert!(held_by(&regs, &r3(), 4));
    assert!(held_by(&regs, &Address::new(space("register", REG), 0x1c), 4), "the low word of a wider register");
    assert!(!held_by(&regs, &Address::new(space("register", REG), 0x4000), 8), "a floating-point register");
    assert!(!held_by(&regs, &Address::new(space("register", REG), 0xe), 4), "a range that runs past the register");
    assert!(!held_by(&regs, &Address::new(space("ram", REG + 1), 0xc), 4));
}

#[test]
fn a_declaration_answers_only_where_nothing_comes_back() {
    let kind = |n: Node| match n {
        Node::External => "external",
        Node::Body(_) => "body",
        Node::Unknown => "unknown",
    };
    let rc = |d: CalleeEntryDead| Some(Rc::new(d));
    assert_eq!(kind(classify(None, true, || false)), "external", "an import with no bytes");
    assert_eq!(kind(classify(None, false, || true)), "unknown", "nothing declares it");
    assert_eq!(kind(classify(rc(body(Vec::new())), true, || false)), "body", "a declared body is read as a body");
    assert_eq!(kind(classify(rc(body(Vec::new())), true, || true)), "external", "void abort(void)");
    assert_eq!(kind(classify(rc(body(Vec::new()).abandoned()), true, || false)), "unknown", "declared, unread, and it returns");
    assert_eq!(kind(classify(rc(body(Vec::new()).abandoned()), true, || true)), "external");
    assert_eq!(kind(classify(rc(body(Vec::new()).abandoned()), false, || true)), "unknown");
}

/// At the top of a 64-bit space a range is placed in the space's arithmetic,
/// without passing `u64::MAX`; a constant's range lies in no register.
#[test]
fn a_range_at_the_top_of_a_space_lies_in_a_register() {
    let wide = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 8, 1, REG, 0, 0, 0));
    let top = 8u64.wrapping_neg();
    let regs = vec![(Address::new(Rc::clone(&wide), top), 8)];
    assert!(held_by(&regs, &Address::new(Rc::clone(&wide), top + 4), 4));
    assert!(!held_by(&regs, &Address::new(Rc::clone(&wide), top + 4), 8));
    let constant = Rc::new(kuna_base::space::ConstantSpace::new());
    let regs = vec![(Address::new(Rc::clone(&constant), u64::MAX), 8)];
    assert!(!held_by(&regs, &Address::new(constant, u64::MAX), 8));
}
