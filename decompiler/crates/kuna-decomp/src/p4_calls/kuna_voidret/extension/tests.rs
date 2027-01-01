use super::*;

const F: Key = (1, 0x100);
const G: Key = (1, 0x200);
const H: Key = (1, 0x300);
const CALLER: Key = (1, 0x400);

fn rax() -> Address {
    let space = kuna_base::space::AddrSpace::new(
        kuna_base::space::spacetype::IPTR_PROCESSOR,
        "register",
        false,
        4,
        1,
        2,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    );
    Address::new(std::rc::Rc::new(space), 0)
}

/// `k` returns values extended from `from` bytes in eight, and what `calls` return, read in
/// so many bytes.
fn file(arch: &mut Architecture, k: Key, from: int4, calls: &[(Key, int4)]) {
    let calls: Vec<_> = calls.iter().map(|(callee, size)| (*callee, rax(), *size)).collect();
    for (callee, ..) in &calls {
        arch.kuna_voidret.extension.wrappers.entry(*callee).or_default().insert(k);
    }
    arch.kuna_voidret.extension.moved.insert(k);
    arch.kuna_voidret.extension.summaries.insert(k, Summary { from, calls });
    arch.kuna_voidret.storage.insert(k, (rax(), 8));
    arch.kuna_voidret.returns.insert(k, Returns::Other);
}

fn tests_low_word(arch: &mut Architecture, callee: Key) {
    uses_low_word(arch, callee, false);
}

fn uses_low_word(arch: &mut Architecture, callee: Key, signed: bool) {
    let ledger = &mut arch.kuna_voidret.extension;
    ledger.uncut.insert(CALLER, BTreeMap::from([(callee, vec![Use { addr: rax(), size: 4, signed }])]));
    ledger.testers.entry(callee).or_default().insert(CALLER);
}

#[test]
fn one_dirty_return_counts_also_in_a_recursive_function() {
    let mut arch = super::super::tests::arch();
    file(&mut arch, F, 4, &[(F, 8)]);
    assert_eq!(extended(&arch, F), Some(4));
    file(&mut arch, F, 8, &[(F, 8)]);
    assert_eq!(extended(&arch, F), Some(8));
    // Two functions that call each other.
    file(&mut arch, F, 0, &[(G, 8)]);
    file(&mut arch, G, 4, &[(F, 8), (H, 8)]);
    file(&mut arch, H, 2, &[]);
    assert_eq!((extended(&arch, F), extended(&arch, G)), (Some(4), Some(4)));
    file(&mut arch, H, 8, &[]);
    assert_eq!((extended(&arch, F), extended(&arch, G)), (Some(8), Some(8)));
}

#[test]
fn a_wrapper_hands_on_no_more_than_it_reads_and_nothing_unknown() {
    let mut arch = super::super::tests::arch();
    file(&mut arch, G, 8, &[]);
    file(&mut arch, F, 0, &[(G, 4)]);
    assert_eq!(extended(&arch, F), Some(4));
    file(&mut arch, F, 0, &[(H, 8)]);
    assert_eq!(extended(&arch, F), Some(8), "H was never decompiled");
}

/// The callee of a wrapper is decompiled again and returns leftovers, in storage as wide as
/// before. The wrapper is not decompiled again, but what calls it is. Then it has the cut, and
/// nothing more is asked for, whatever becomes of the callee.
#[test]
fn a_caller_is_redone_when_the_callee_behind_a_wrapper_turns_dirty() {
    let mut arch = super::super::tests::arch();
    file(&mut arch, G, 4, &[]);
    file(&mut arch, F, 0, &[(G, 8)]);
    tests_low_word(&mut arch, F);
    assert_eq!(trusted(&arch, F), Some(4));
    assert!(misread(&mut arch).is_empty());
    file(&mut arch, G, 8, &[]);
    assert_eq!(misread(&mut arch), BTreeSet::from([CALLER]));
    arch.kuna_voidret.extension.uncut.remove(&CALLER);
    for from in [4, 8, 4, 8] {
        file(&mut arch, G, from, &[]);
        assert_eq!(trusted(&arch, F), None, "trusted again after it changed");
        assert!(misread(&mut arch).is_empty(), "the caller has the cut");
    }
}

/// The same behind two wrappers. What did not change asks for nothing, however often it is
/// decompiled again.
#[test]
fn a_change_behind_two_wrappers_is_seen_and_a_stable_result_asks_for_nothing() {
    let mut arch = super::super::tests::arch();
    file(&mut arch, H, 4, &[]);
    file(&mut arch, G, 0, &[(H, 8)]);
    file(&mut arch, F, 0, &[(G, 8)]);
    tests_low_word(&mut arch, F);
    for k in [H, G, F, H] {
        let rows = rows(&arch, k);
        arch.kuna_voidret.extension.moved.insert(k);
        restore(&mut arch, k, rows);
        assert!(misread(&mut arch).is_empty());
    }
    file(&mut arch, H, 8, &[]);
    assert_eq!(misread(&mut arch), BTreeSet::from([CALLER]));
    assert!(misread(&mut arch).is_empty());
}

#[test]
fn a_cycle_without_a_return_of_its_own_is_unknown() {
    let mut arch = super::super::tests::arch();
    file(&mut arch, F, 0, &[(G, 8)]);
    file(&mut arch, G, 0, &[(F, 8)]);
    assert_eq!((extended(&arch, F), extended(&arch, G)), (None, None));
    tests_low_word(&mut arch, F);
    assert_eq!(misread(&mut arch), BTreeSet::from([CALLER]));
}

/// A chain longer than the bound is unknown, not clean.
#[test]
fn a_long_chain_of_wrappers_is_unknown() {
    let mut arch = super::super::tests::arch();
    let chain = |n: usize| (1, 0x1000 + n as kuna_base::types::uintb);
    for n in 0..=MAX_CALLEES {
        file(&mut arch, chain(n), 0, &[(chain(n + 1), 8)]);
    }
    file(&mut arch, chain(MAX_CALLEES + 1), 4, &[]);
    assert_eq!(extended(&arch, chain(0)), None);
    assert_eq!(extended(&arch, chain(MAX_CALLEES)), Some(4));
}

/// `f() < 5` needs the cut for every wider result, a clean one too.
#[test]
fn a_use_of_the_sign_is_redone_for_any_wider_result() {
    let mut arch = super::super::tests::arch();
    file(&mut arch, F, 4, &[]);
    arch.kuna_voidret.storage.insert(F, (rax(), 4));
    uses_low_word(&mut arch, F, true);
    assert!(misread(&mut arch).is_empty());
    file(&mut arch, F, 4, &[]);
    assert_eq!(misread(&mut arch), BTreeSet::from([CALLER]));
}

/// Summary and width change in turn, more often than a caller is decompiled again. It gets the
/// cut the first time and keeps it, also when it is decompiled while the callee is narrow.
#[test]
fn a_callee_that_changes_back_and_forth_is_cut_for_good() {
    let mut arch = super::super::tests::arch();
    file(&mut arch, F, 4, &[]);
    tests_low_word(&mut arch, F);
    assert_eq!((misread(&mut arch), always_cut(&arch, F)), (BTreeSet::new(), None));
    file(&mut arch, F, 8, &[]);
    assert_eq!(misread(&mut arch), BTreeSet::from([CALLER]));
    for (from, size) in [(4, 4), (8, 8), (4, 8), (4, 4), (8, 8), (1, 4), (8, 8)] {
        // The caller is decompiled again, and a call that is cut is not filed.
        assert_eq!((trusted(&arch, F), always_cut(&arch, F)), (None, Some(8)));
        arch.kuna_voidret.extension.uncut.remove(&CALLER);
        file(&mut arch, F, from, &[]);
        arch.kuna_voidret.storage.insert(F, (rax(), size));
        assert!(misread(&mut arch).is_empty());
    }
    look_at_all(&mut arch);
    assert!(misread(&mut arch).is_empty() && left_wrong(&arch).is_empty());
}

/// Each of twelve wrappers hands on what the one below it returns.
#[test]
fn a_change_below_twelve_wrappers_reaches_the_caller_at_once() {
    let mut arch = super::super::tests::arch();
    let chain = |n: usize| (1, 0x1000 + n as kuna_base::types::uintb);
    file(&mut arch, chain(0), 4, &[]);
    for n in 1..=12 {
        file(&mut arch, chain(n), 0, &[(chain(n - 1), 8)]);
    }
    tests_low_word(&mut arch, chain(12));
    assert_eq!(trusted(&arch, chain(12)), Some(4));
    assert!(misread(&mut arch).is_empty());
    file(&mut arch, chain(0), 8, &[]);
    assert_eq!(misread(&mut arch), BTreeSet::from([CALLER]));
}

/// The decompile that should add the cut fails each time, and the old C stays.
#[test]
fn a_caller_that_cannot_be_decompiled_again_is_reported() {
    let mut arch = super::super::tests::arch();
    file(&mut arch, F, 8, &[]);
    tests_low_word(&mut arch, F);
    let mut asked = 0;
    while !misread(&mut arch).is_empty() {
        asked += 1;
        look_at_all(&mut arch);
    }
    assert_eq!((asked, left_wrong(&arch)), (MAX_TRIES, vec![(CALLER, F)]));
}

/// The same register first holds a float, then an integer. Nothing else changed, so only the
/// look at every use finds it.
#[test]
fn a_float_that_turns_out_to_be_an_integer_is_found_at_the_end() {
    let mut arch = super::super::tests::arch();
    file(&mut arch, F, 8, &[]);
    arch.kuna_voidret.returns.insert(F, Returns::Float);
    tests_low_word(&mut arch, F);
    assert!(misread(&mut arch).is_empty() && left_wrong(&arch).is_empty());
    arch.kuna_voidret.returns.insert(F, Returns::Other);
    assert!(misread(&mut arch).is_empty());
    assert_eq!(left_wrong(&arch), [(CALLER, F)]);
    look_at_all(&mut arch);
    assert_eq!(misread(&mut arch), BTreeSet::from([CALLER]));
}

/// Results of three, five and six bytes, tested in one to four.
#[test]
fn widths_that_are_no_power_of_two_compare_as_they_are() {
    for (size, from, tested, wrong) in
        [(3, 3, 2, true), (3, 2, 2, false), (5, 5, 4, true), (5, 4, 4, false), (6, 3, 2, true), (6, 3, 4, false), (3, 3, 4, false)]
    {
        let mut arch = super::super::tests::arch();
        file(&mut arch, F, from, &[]);
        arch.kuna_voidret.storage.insert(F, (rax(), size));
        let test = Use { addr: rax(), size: tested, signed: false };
        arch.kuna_voidret.extension.uncut.insert(CALLER, BTreeMap::from([(F, vec![test])]));
        arch.kuna_voidret.extension.testers.insert(F, BTreeSet::from([CALLER]));
        assert_eq!(misread(&mut arch).contains(&CALLER), wrong, "{size} bytes from {from}, tested in {tested}");
        assert_eq!(always_cut(&arch, F), wrong.then_some(size));
    }
}

/// A function without code, to put operations in.
fn graph() -> Funcdata {
    use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};
    use std::rc::Rc;
    let mut manager = AddrSpaceManager::new();
    manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1));
    manager.insert_space(ram.clone()).unwrap();
    let context = Rc::new(crate::context::ArchContext::new(manager));
    Funcdata::new("test", "test", context, Address::new(ram, 0x1000), 0x1000_0000, 0x40).unwrap()
}

/// `code` of `inputs`, in `size` bytes and printed where it is read.
fn inline_op(fd: &mut Funcdata, code: kuna_num::opcodes::OpCode, inputs: &[crate::context::VarnodeId], size: int4) -> crate::context::VarnodeId {
    let at = fd.get_address().clone();
    let op = fd.new_op(inputs.len() as int4, at);
    fd.op_set_opcode_code(op, code);
    fd.op_set_all_input(op, inputs).unwrap();
    let out = fd.new_unique_out(size, op).unwrap();
    fd.obank_mut().mark_alive(op);
    fd.vbank_mut().get_mut(out).unwrap().set_implied();
    out
}

/// A result, `steps` copies of it in one expression, and the last one compared with 5.
fn compared_after(steps: usize) -> (Funcdata, crate::context::VarnodeId) {
    let mut fd = graph();
    let start = fd.new_constant(4, 1);
    let result = inline_op(&mut fd, CPUI_COPY, &[start], 4);
    let mut at = result;
    for _ in 0..steps {
        at = inline_op(&mut fd, CPUI_COPY, &[at], 4);
    }
    let five = fd.new_constant(4, 5);
    inline_op(&mut fd, CPUI_INT_EQUAL, &[at, five], 1);
    (fd, result)
}

/// An expression too long to follow to its end needs the cut, also of a clean result.
#[test]
fn an_expression_past_the_limit_needs_the_cut() {
    let (fd, result) = compared_after(3);
    assert_eq!(signed_use(&fd, result, true, true), None, "a clean result compares as it is");
    assert_eq!(signed_use(&fd, result, true, false), Some(false));
    let (fd, result) = compared_after(100);
    assert_eq!(signed_use(&fd, result, true, true), Some(false));
    assert_eq!(signed_use(&fd, result, true, false), Some(false));
}

/// One reader has a cast and the other one compares the result itself.
#[test]
fn a_cast_at_one_reader_is_no_cut_for_the_other() {
    let mut fd = graph();
    let start = fd.new_constant(4, 1);
    let result = inline_op(&mut fd, CPUI_COPY, &[start], 4);
    let cut = |fd: &Funcdata| is_cut(fd, fd.vbank().get(result).unwrap());
    assert!(!cut(&fd), "nothing reads it");
    inline_op(&mut fd, CPUI_CAST, &[result], 1);
    assert!(cut(&fd));
    inline_op(&mut fd, CPUI_CAST, &[result], 2);
    assert!(cut(&fd), "two casts to fewer bytes");
    let five = fd.new_constant(4, 5);
    inline_op(&mut fd, CPUI_INT_EQUAL, &[result, five], 1);
    assert!(!cut(&fd));
    // A cast that keeps the size is none either.
    let other = inline_op(&mut fd, CPUI_COPY, &[start], 4);
    inline_op(&mut fd, CPUI_CAST, &[other], 4);
    assert!(!is_cut(&fd, fd.vbank().get(other).unwrap()));
}
