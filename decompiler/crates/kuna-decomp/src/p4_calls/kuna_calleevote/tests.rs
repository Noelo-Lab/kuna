//! Unit tests for the caller-to-callee decision. The end-to-end witness -- a
//! callee decompiled again with the type its one caller passes -- is the
//! two-pass stage test `tests/stages/kuna-calleevote.xml` and the CLI probe.

use super::*;

use kuna_base::space::{spacetype, AddrSpace};

use crate::dtype::{flags, sub_metatype, DatatypeKind};

thread_local! {
    static REG: Rc<AddrSpace> =
        Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 8, 1, 1, 0, 0, 0));
}

fn reg() -> Rc<AddrSpace> {
    REG.with(Rc::clone)
}

fn at(space: &Rc<AddrSpace>, off: uintb) -> Address {
    Address::new(Rc::clone(space), off)
}

fn ptr_to(ptrto: Rc<Datatype>) -> Rc<Datatype> {
    let mut p = Datatype::new(8, type_metatype::TYPE_PTR);
    p.submeta = sub_metatype::SUB_PTR;
    p.kind = DatatypeKind::Pointer { ptrto, spaceid: None, truncate: None, wordsize: 1 };
    Rc::new(p)
}

fn record(name: &str) -> Rc<Datatype> {
    let mut t = Datatype::new(0x18, type_metatype::TYPE_STRUCT);
    t.name = name.to_string();
    Rc::new(t)
}

/// A synthesized record with one field, `field_0x10`, as `structsynth` mints
/// it for a closed getter.
fn lone(name: &str) -> Rc<Datatype> {
    let mut t = Datatype::new(0x18, type_metatype::TYPE_STRUCT);
    t.name = name.to_string();
    t.kind = DatatypeKind::Struct {
        field: vec![crate::dtype::TypeField {
            ident: 0,
            offset: 0x10,
            name: "field_0x10".to_string(),
            field_type: long8(),
        }],
        bitfield: Vec::new(),
    };
    Rc::new(t)
}

/// A synthesized record read past its start, as `structheadless` mints
/// it for `tail`'s `parse_obsolete_option`: `field_0x8` and `field_0x10`, nothing
/// at 0.
fn headless(name: &str) -> Rc<Datatype> {
    let mut t = Datatype::new(0x18, type_metatype::TYPE_STRUCT);
    t.name = name.to_string();
    let field = |offset: int4| crate::dtype::TypeField {
        ident: offset,
        offset,
        name: format!("field_0x{offset:x}"),
        field_type: long8(),
    };
    t.kind = DatatypeKind::Struct { field: vec![field(8), field(0x10)], bitfield: Vec::new() };
    Rc::new(t)
}

/// A libc shell as `libctypes` interns one without `glibc` layouts: a name, a
/// size, and no fields.
fn shell(name: &str) -> Rc<Datatype> {
    let mut t = Datatype::new(0xd8, type_metatype::TYPE_STRUCT);
    t.name = name.to_string();
    t.flags |= flags::type_incomplete;
    Rc::new(t)
}

fn char1() -> Rc<Datatype> {
    let mut t = Datatype::new(1, type_metatype::TYPE_INT);
    t.flags |= flags::chartype;
    Rc::new(t)
}

/// A one-byte character type: the target's own `char` when `core`, else a
/// DWARF `signed char` (`TYPE_INT`) or `unsigned char` (`TYPE_UINT`).
fn character(name: &str, meta: type_metatype, core: bool) -> Rc<Datatype> {
    let mut t = Datatype::new(1, meta);
    t.name = name.to_string();
    t.flags |= flags::chartype;
    if core {
        t.flags |= flags::coretype;
    }
    Rc::new(t)
}

fn plain_char() -> Rc<Datatype> {
    character("char", type_metatype::TYPE_INT, true)
}

fn uchar() -> Rc<Datatype> {
    character("unsigned char", type_metatype::TYPE_UINT, false)
}

fn schar() -> Rc<Datatype> {
    character("signed char", type_metatype::TYPE_INT, false)
}

fn voidt() -> Rc<Datatype> {
    Rc::new(Datatype::new(0, type_metatype::TYPE_VOID))
}

fn long8() -> Rc<Datatype> {
    Rc::new(Datatype::new(8, type_metatype::TYPE_INT))
}

fn typed(space: &Rc<AddrSpace>, off: uintb, ct: &Rc<Datatype>) -> Typed {
    Typed { addr: at(space, off), size: 8, ct: Rc::clone(ct), frame: false, null: false, proven: false, by_class: false, made: false }
}

const CALLEE: (int4, uintb) = (1, 0x5c70);

/// A ledger holding one callee with a `void *` parameter in `rdi` and one call
/// from each caller, each passing `passed[i]` there.
fn ledger(passed: &[(uintb, Rc<Datatype>)]) -> Ledger {
    let r = reg();
    let mut l = Ledger::default();
    l.own.insert(CALLEE, vec![typed(&r, 0x38, &ptr_to(voidt()))]);
    let sites = passed
        .iter()
        .map(|(caller, ct)| CallSite { caller: *caller, at: caller + 5, args: vec![Some(typed(&r, 0x38, ct))], viewed: false })
        .collect();
    l.sites.insert(CALLEE, sites);
    l
}

fn all_calls(l: &Ledger) -> impl Fn((int4, uintb)) -> Option<Vec<uintb>> + '_ {
    move |k| Some(l.sites.get(&k).map(|s| s.iter().map(|c| c.at).collect()).unwrap_or_default())
}

#[test]
fn option_parses_the_three_values() {
    assert_eq!(OptionCalleeVote.apply("off").unwrap().0, CalleeVoteMode::Off);
    assert_eq!(OptionCalleeVote.apply("types").unwrap().0, CalleeVoteMode::Types);
    assert_eq!(OptionCalleeVote.apply("fields").unwrap().0, CalleeVoteMode::Fields);
    assert!(OptionCalleeVote.apply("on").is_err());
    assert!(!CalleeVoteMode::Off.is_on() && CalleeVoteMode::Types.is_on());
    assert!(CalleeVoteMode::Fields.fields() && !CalleeVoteMode::Types.fields());
}

#[test]
fn a_laid_out_record_or_a_character_pointer_is_committed_and_a_shell_is_not() {
    assert!(committed(&ptr_to(record("struct_2"))));
    assert!(committed(&ptr_to(char1())));
    assert!(committed(&ptr_to(ptr_to(char1()))));
    assert!(!committed(&ptr_to(voidt())));
    assert!(!committed(&ptr_to(long8())));
    assert!(!committed(&ptr_to(record(""))));
    assert!(!committed(&long8()));
    // `FILE *` is a commitment only where the shell carries its fields, which
    // is `--option libctypes glibc`; the default interns the name alone.
    assert!(!committed(&ptr_to(shell("FILE"))));
    assert!(committed(&ptr_to(record("FILE"))));
}

#[test]
fn only_a_bare_pointer_or_a_word_is_uncommitted() {
    assert!(uncommitted(&ptr_to(voidt()), 8));
    assert!(uncommitted(&long8(), 8));
    assert!(!uncommitted(&Datatype::new(4, type_metatype::TYPE_INT), 8));
    assert!(!uncommitted(&ptr_to(record("struct_2")), 8));
    assert!(!uncommitted(&ptr_to(char1()), 8));
}

#[test]
fn every_caller_passing_one_record_states_it() {
    let rec = ptr_to(record("struct_2"));
    let l = ledger(&[(0x6600, Rc::clone(&rec)), (0x6800, Rc::clone(&rec))]);
    let got = decide_ledger(&l, 8, &all_calls(&l));
    assert_eq!(got.len(), 1);
    let stated = &got[0].1;
    let ct = &stated.at(&at(&reg(), 0x38), 8).expect("stated for rdi").ct;
    assert!(Rc::ptr_eq(ct, &rec));
    assert!(stated.at(&at(&reg(), 0x30), 8).is_none());
}

#[test]
fn callers_that_disagree_state_nothing() {
    let l = ledger(&[(0x6600, ptr_to(record("struct_2"))), (0x6800, ptr_to(record("struct_3")))]);
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
}

#[test]
fn one_caller_passing_void_states_nothing() {
    let l = ledger(&[(0x6600, ptr_to(record("struct_2"))), (0x6800, ptr_to(voidt()))]);
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
}

#[test]
fn a_call_the_graph_has_and_no_decompile_recorded_states_nothing() {
    let l = ledger(&[(0x6600, ptr_to(record("struct_2")))]);
    let more = |_k: (int4, uintb)| Some(vec![0x6605, 0x7005]);
    assert!(decide_ledger(&l, 8, &more).is_empty());
}

#[test]
fn an_escaping_address_states_nothing() {
    let l = ledger(&[(0x6600, ptr_to(record("struct_2")))]);
    assert!(decide_ledger(&l, 8, &|_k| None).is_empty());
}

#[test]
fn a_recursive_call_is_not_a_vote() {
    let rec = ptr_to(record("struct_2"));
    let mut l = ledger(&[(0x6600, Rc::clone(&rec))]);
    let r = reg();
    l.sites.get_mut(&CALLEE).unwrap().push(CallSite {
        caller: CALLEE.1,
        at: CALLEE.1 + 0x20,
        args: vec![Some(typed(&r, 0x38, &ptr_to(voidt())))],
        viewed: false,
    });
    let expect = |_k: (int4, uintb)| Some(vec![0x6605]);
    assert_eq!(decide_ledger(&l, 8, &expect).len(), 1);
}

#[test]
fn a_different_storage_states_nothing() {
    let r = reg();
    let mut l = ledger(&[]);
    l.sites.insert(
        CALLEE,
        vec![CallSite { caller: 0x6600, at: 0x6605, args: vec![Some(typed(&r, 0x30, &ptr_to(record("struct_2"))))], viewed: false }],
    );
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
}

#[test]
fn a_committed_parameter_is_never_voted_on() {
    let mut l = ledger(&[(0x6600, ptr_to(record("struct_2")))]);
    let r = reg();
    l.own.insert(CALLEE, vec![typed(&r, 0x38, &ptr_to(char1()))]);
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
}

#[test]
fn an_unchanged_statement_is_not_decided_again() {
    let rec = ptr_to(record("struct_2"));
    let mut l = ledger(&[(0x6600, Rc::clone(&rec))]);
    let first = decide_ledger(&l, 8, &all_calls(&l));
    for (k, st) in first {
        l.stated.insert(k, Rc::new(st));
    }
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
}

#[test]
fn a_forgotten_function_keeps_no_statement() {
    let rec = ptr_to(record("struct_2"));
    let mut l = ledger(&[(0x6600, Rc::clone(&rec))]);
    let first = decide_ledger(&l, 8, &all_calls(&l));
    for (k, st) in first {
        l.stated.insert(k, Rc::new(st));
    }
    l.forget(CALLEE);
    assert!(!l.stated.contains_key(&CALLEE));
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
}

#[test]
fn a_declined_function_keeps_the_statement_its_kept_body_used() {
    let first = ptr_to(record("struct_2"));
    let mut l = ledger(&[(0x6600, Rc::clone(&first))]);
    let decided = decide_ledger(&l, 8, &all_calls(&l));
    for (k, st) in decided {
        l.stated.insert(k, Rc::new(st));
    }
    // Round one bought the redo and the driver kept that body.
    l.keep(CALLEE);
    // A later round decides something else about it, and the budget is gone.
    let second = ptr_to(record("struct_9"));
    l.stated.insert(CALLEE, Rc::new(CallerTypes { inputs: vec![typed(&reg(), 0x38, &second)], pointers_only: false, new_headless: false, headless_only: false, libc_only: false }));
    l.decline(CALLEE);
    let kept = l.stated.get(&CALLEE).expect("the statement its body was printed with");
    assert!(Rc::ptr_eq(&kept.at(&at(&reg(), 0x38), 8).expect("stated").ct, &first));
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
}

#[test]
fn a_declined_function_that_was_never_redone_keeps_no_statement() {
    let rec = ptr_to(record("struct_2"));
    let mut l = ledger(&[(0x6600, Rc::clone(&rec))]);
    let decided = decide_ledger(&l, 8, &all_calls(&l));
    for (k, st) in decided {
        l.stated.insert(k, Rc::new(st));
    }
    l.decline(CALLEE);
    assert!(!l.stated.contains_key(&CALLEE));
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
}

#[test]
fn a_first_statement_that_repeats_the_callees_record_is_not_made() {
    let rec = ptr_to(lone("struct_7"));
    assert!(uncommitted(&rec, 8) && committed(&rec));
    let mut l = ledger(&[(0x6600, Rc::clone(&rec)), (0x6800, Rc::clone(&rec))]);
    let r = reg();
    l.own.insert(CALLEE, vec![typed(&r, 0x38, &rec)]);
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
}

#[test]
fn a_callers_record_replaces_the_callees_lone_record() {
    let mine = ptr_to(lone("struct_7"));
    let theirs = ptr_to(record("struct_9"));
    let mut l = ledger(&[(0x6600, Rc::clone(&theirs))]);
    let r = reg();
    l.own.insert(CALLEE, vec![typed(&r, 0x38, &mine)]);
    let got = decide_ledger(&l, 8, &all_calls(&l));
    assert_eq!(got.len(), 1);
    assert!(Rc::ptr_eq(&got[0].1.at(&at(&r, 0x38), 8).expect("stated").ct, &theirs));
}

#[test]
fn a_statement_naming_a_superseded_record_is_forgotten() {
    let rec = ptr_to(record("struct_2"));
    let mut l = ledger(&[(0x6600, Rc::clone(&rec))]);
    let first = decide_ledger(&l, 8, &all_calls(&l));
    for (k, st) in first {
        l.stated.insert(k, Rc::new(st));
    }
    l.forget_naming(&["struct_20".to_string()]);
    assert!(l.stated.contains_key(&CALLEE));
    l.forget_naming(&["struct_2".to_string()]);
    assert!(!l.stated.contains_key(&CALLEE));
}

/// Forgetting a superseded record forgets only the input that names it: tar's
/// `exclude_add_pattern_buffer` is redone for its `struct exclude *` and its
/// callers still pass the buffer as `char *`.
#[test]
fn only_the_input_naming_a_superseded_record_is_forgotten() {
    let r = reg();
    let rec = ptr_to(record("struct_2"));
    let text = ptr_to(char1());
    let mut l = Ledger::default();
    l.stated.insert(
        CALLEE,
        Rc::new(CallerTypes { inputs: vec![typed(&r, 0x38, &rec), typed(&r, 0x30, &text)], pointers_only: false, new_headless: false, headless_only: false, libc_only: false }),
    );
    l.forget_naming(&["struct_2".to_string()]);
    let kept = l.stated.get(&CALLEE).expect("the character pointer is still stated");
    assert!(kept.at(&at(&r, 0x38), 8).is_none());
    assert!(Rc::ptr_eq(&kept.at(&at(&r, 0x30), 8).expect("stated").ct, &text));
}

/// A `char **` one caller passes as the address of its own frame object marks
/// the statement, so the callee's redo can refuse it where it reads past that
/// one pointer; a statement no caller passes that way is unmarked.
#[test]
fn a_frame_address_from_any_caller_marks_the_statement() {
    let pp = ptr_to(ptr_to(char1()));
    let r = reg();
    for (frames, marked) in [([false, false], false), ([false, true], true)] {
        let mut l = ledger(&[(0x6600, Rc::clone(&pp)), (0x6800, Rc::clone(&pp))]);
        for (site, frame) in l.sites.get_mut(&CALLEE).unwrap().iter_mut().zip(frames) {
            site.args[0].as_mut().unwrap().frame = frame;
        }
        let got = decide_ledger(&l, 8, &all_calls(&l));
        assert_eq!(got.len(), 1);
        let t = got[0].1.at(&at(&r, 0x38), 8).expect("stated for rdi");
        assert!(Rc::ptr_eq(&t.ct, &pp));
        assert_eq!(t.frame, marked);
    }
}

/// (kuna `structheadless`) `tail`'s `parse_obsolete_option` reads `argv[1]` and
/// `argv[2]` only, and its first decompile under `closed` took them as a record
/// read past its start. The `char **` its one caller passes replaces that record
/// under the rule, and nowhere else; a record read at offset 0 stays the
/// callee's own either way.
#[test]
fn a_callers_argument_vector_replaces_a_headless_record_only_under_the_rule() {
    let mine = ptr_to(headless("struct_19"));
    let argv = ptr_to(ptr_to(char1()));
    let mut l = ledger(&[(0x6600, Rc::clone(&argv))]);
    let r = reg();
    l.own.insert(CALLEE, vec![typed(&r, 0x38, &mine)]);
    assert!(!uncommitted(&mine, 8) && uncommitted_under(&mine, 8, true));
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
    assert!(decide_ledger_under(&l, 8, false, &all_calls(&l)).is_empty());
    let got = decide_ledger_under(&l, 8, true, &all_calls(&l));
    assert_eq!(got.len(), 1);
    assert!(Rc::ptr_eq(&got[0].1.at(&at(&r, 0x38), 8).expect("stated for rsi's slot").ct, &argv));

    let rec = ptr_to(record("struct_2"));
    assert!(!uncommitted_under(&rec, 8, true));
    l.own.insert(CALLEE, vec![typed(&r, 0x38, &rec)]);
    assert!(decide_ledger_under(&l, 8, true, &all_calls(&l)).is_empty());
}

/// (kuna `structheadless`) A record another function synthesized is one more
/// partial view: the callee's own headless record stands against it, while a
/// `void *` parameter still takes it.
#[test]
fn a_callers_synthesized_record_does_not_replace_a_headless_record() {
    let theirs = ptr_to(headless("struct_20"));
    let mut l = ledger(&[(0x6600, Rc::clone(&theirs))]);
    let r = reg();
    assert_eq!(decide_ledger_under(&l, 8, true, &all_calls(&l)).len(), 1);
    l.own.insert(CALLEE, vec![typed(&r, 0x38, &ptr_to(headless("struct_19")))]);
    assert!(decide_ledger_under(&l, 8, true, &all_calls(&l)).is_empty());
}

/// A declared `unsigned char *` is a character pointer like `char *`, and
/// callers that all pass it state it.
#[test]
fn every_caller_passing_an_unsigned_char_pointer_states_it() {
    assert!(committed(&ptr_to(uchar())));
    assert!(committed(&ptr_to(ptr_to(schar()))));
    let p = ptr_to(uchar());
    let l = ledger(&[(0x6600, Rc::clone(&p)), (0x6800, ptr_to(uchar()))]);
    let got = decide_ledger(&l, 8, &all_calls(&l));
    assert_eq!(got.len(), 1);
    let ct = &got[0].1.at(&at(&reg(), 0x38), 8).expect("stated for rdi").ct;
    assert!(same_type(ct, &p));
}

/// Callers that pass `char *` and `unsigned char *` for the same value (one
/// casts it at the call) agree on `char *`, whichever comes first; a
/// `char **` and an `unsigned char **` likewise.
#[test]
fn callers_differing_only_in_the_sign_of_a_character_agree_on_char() {
    for (first, second) in [(ptr_to(plain_char()), ptr_to(uchar())), (ptr_to(uchar()), ptr_to(plain_char()))] {
        let l = ledger(&[(0x6600, first), (0x6800, second), (0x6a00, ptr_to(schar()))]);
        let got = decide_ledger(&l, 8, &all_calls(&l));
        assert_eq!(got.len(), 1);
        let ct = &got[0].1.at(&at(&reg(), 0x38), 8).expect("stated for rdi").ct;
        assert!(same_type(ct, &ptr_to(plain_char())));
    }
    let l = ledger(&[(0x6600, ptr_to(ptr_to(uchar()))), (0x6800, ptr_to(ptr_to(plain_char())))]);
    let got = decide_ledger(&l, 8, &all_calls(&l));
    let ct = &got[0].1.at(&at(&reg(), 0x38), 8).expect("stated for rdi").ct;
    assert!(same_type(ct, &ptr_to(ptr_to(plain_char()))));
}

/// With no caller passing plain `char *` there is no type to agree on, and a
/// character pointer still disagrees with any other pointer.
#[test]
fn callers_mixing_signed_and_unsigned_characters_state_nothing() {
    let l = ledger(&[(0x6600, ptr_to(uchar())), (0x6800, ptr_to(schar()))]);
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
    let l = ledger(&[(0x6600, ptr_to(plain_char())), (0x6800, ptr_to(ptr_to(uchar())))]);
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
    let l = ledger(&[(0x6600, ptr_to(uchar())), (0x6800, ptr_to(record("struct_2")))]);
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty());
}

/// (`callerptr`) One call's argument: a type, and whether it is a null or a
/// value the caller holds as an address for a reason of its own.
fn arg(ct: Rc<Datatype>, null: bool, proven: bool) -> Typed {
    Typed { null, proven, ..typed(&reg(), 0x38, &ct) }
}

/// (`callerptr`) A ledger whose callee recovered an integer in `rdi`, called
/// once from each caller with the argument `passed[i]`.
fn integer_ledger(passed: Vec<Typed>) -> Ledger {
    let r = reg();
    let mut l = Ledger::default();
    l.own.insert(CALLEE, vec![typed(&r, 0x38, &long8())]);
    let sites = passed
        .into_iter()
        .enumerate()
        .map(|(i, a)| CallSite { caller: 0x6600 + 0x200 * i as uintb, at: 0x6605 + 0x200 * i as uintb, args: vec![Some(a)], viewed: false })
        .collect();
    l.sites.insert(CALLEE, sites);
    l
}

fn caller_pointer_vote(l: &Ledger) -> Option<Typed> {
    let got = decide_ledger_with(l, 8, false, Some(&ptr_to(voidt())), &all_calls(l));
    got.into_iter().next().and_then(|(_, stated)| stated.at(&at(&reg(), 0x38), 8).cloned())
}

#[test]
fn callers_passing_two_different_records_state_void_pointer() {
    let l = integer_ledger(vec![
        arg(ptr_to(record("struct_2")), false, true),
        arg(ptr_to(record("struct_3")), false, true),
    ]);
    let t = caller_pointer_vote(&l).expect("a pointer is stated");
    assert!(same_type(&t.ct, &ptr_to(voidt())) && t.by_class);
    let got = decide_ledger_with(&l, 8, false, Some(&ptr_to(voidt())), &all_calls(&l));
    assert!(got[0].1.pointers_only);
    assert!(decide_ledger(&l, 8, &all_calls(&l)).is_empty(), "calleevote alone states nothing");
}

#[test]
fn a_null_beside_one_committed_pointer_states_that_pointer() {
    let l = integer_ledger(vec![arg(ptr_to(plain_char()), false, true), arg(long8(), true, false)]);
    let t = caller_pointer_vote(&l).expect("a pointer is stated");
    assert!(same_type(&t.ct, &ptr_to(plain_char())));
}

#[test]
fn agreeing_on_a_pointer_at_nothing_in_particular_states_void_pointer() {
    let l = integer_ledger(vec![arg(ptr_to(long8()), false, true), arg(ptr_to(long8()), false, true)]);
    let t = caller_pointer_vote(&l).expect("a pointer is stated");
    assert!(same_type(&t.ct, &ptr_to(voidt())));
}

#[test]
fn an_unproven_pointer_an_integer_or_only_nulls_state_nothing() {
    for passed in [
        vec![arg(ptr_to(record("struct_2")), false, true), arg(ptr_to(record("struct_3")), false, false)],
        vec![arg(ptr_to(record("struct_2")), false, true), arg(long8(), false, false)],
        vec![arg(long8(), true, false), arg(long8(), true, false)],
    ] {
        assert!(caller_pointer_vote(&integer_ledger(passed)).is_none());
    }
}

#[test]
fn a_parameter_that_is_already_a_pointer_takes_no_pointer_class_vote() {
    let mut l = integer_ledger(vec![
        arg(ptr_to(record("struct_2")), false, true),
        arg(ptr_to(record("struct_3")), false, true),
    ]);
    l.own.insert(CALLEE, vec![typed(&reg(), 0x38, &ptr_to(voidt()))]);
    assert!(caller_pointer_vote(&l).is_none());
}

/// (`callerptr`) A statement whose committed part only repeats what the
/// function already has is charged as the pointer vote it adds, not as a new
/// committed type.
#[test]
fn a_committed_vote_repeating_the_own_type_beside_a_pointer_vote_is_pointers_only() {
    let r = reg();
    let text = ptr_to(lone("struct_9"));
    let mut l = Ledger::default();
    l.own.insert(CALLEE, vec![typed(&r, 0x38, &text), typed(&r, 0x30, &long8())]);
    let site = |caller: uintb, rec: &str| CallSite {
        caller,
        at: caller + 5,
        args: vec![
            Some(Typed { proven: true, ..typed(&r, 0x38, &text) }),
            Some(Typed { proven: true, ..typed(&r, 0x30, &ptr_to(record(rec))) }),
        ],
        viewed: false,
    };
    l.sites.insert(CALLEE, vec![site(0x6600, "struct_2"), site(0x6800, "struct_3")]);
    let got = decide_ledger_with(&l, 8, false, Some(&ptr_to(voidt())), &all_calls(&l));
    assert_eq!(got.len(), 1);
    assert!(got[0].1.at(&at(&r, 0x38), 8).is_some_and(|t| !t.by_class), "the repeated record is stated");
    assert!(got[0].1.pointers_only);
    let pointer = got[0].1.at(&at(&r, 0x30), 8).expect("stated for rsi");
    assert!(pointer.by_class && same_type(&pointer.ct, &ptr_to(voidt())));
}

/// (`callerptr`) A statement with no pointer-class vote in it is never charged
/// to the pointer budget, so with the option off the redo budget is
/// `calleevote`'s alone.
#[test]
fn a_statement_without_a_pointer_vote_is_not_pointers_only() {
    let rec = ptr_to(record("struct_2"));
    let l = ledger(&[(0x6600, Rc::clone(&rec)), (0x6800, Rc::clone(&rec))]);
    let got = decide_ledger_with(&l, 8, false, Some(&ptr_to(voidt())), &all_calls(&l));
    assert_eq!(got.len(), 1);
    assert!(!got[0].1.pointers_only);
    let got = decide_ledger(&l, 8, &all_calls(&l));
    assert!(!got[0].1.pointers_only);
}

/// Filing a function's calls replaces exactly what it filed before, as the scan
/// of every recorded call it replaces did: the same calls per callee in the
/// same order, the same emptied lists, after any mix of redos and forgets,
/// including two functions at one offset in different spaces.
#[test]
fn filing_calls_matches_the_scan_of_every_recorded_call() {
    fn scan(sites: &mut HashMap<(int4, uintb), Vec<CallSite>>, caller: uintb, calls: Vec<((int4, uintb), CallSite)>) {
        for list in sites.values_mut() {
            list.retain(|s| s.caller != caller);
        }
        for (callee, site) in calls {
            sites.entry(callee).or_default().push(site);
        }
    }
    fn shape(sites: &HashMap<(int4, uintb), Vec<CallSite>>) -> Vec<((int4, uintb), Vec<(uintb, uintb)>)> {
        let mut out: Vec<_> = sites.iter().map(|(k, v)| (*k, v.iter().map(|s| (s.caller, s.at)).collect())).collect();
        out.sort_unstable();
        out
    }
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for round in 0..200 {
        let mut l = Ledger::default();
        let mut reference: HashMap<(int4, uintb), Vec<CallSite>> = HashMap::new();
        for step in 0..60 {
            let caller = 0x1000 + next(12) * 0x10;
            let key = (next(2) as int4, caller);
            if next(5) == 0 {
                l.forget(key);
                scan(&mut reference, caller, Vec::new());
            } else {
                let calls: Vec<((int4, uintb), CallSite)> = (0..next(5))
                    .map(|i| {
                        let callee = (next(2) as int4, 0x1000 + next(12) * 0x10);
                        (callee, CallSite { caller, at: caller + 4 * i + step, args: Vec::new(), viewed: false })
                    })
                    .collect();
                let copy = calls.iter().map(|(k, s)| (*k, CallSite { caller: s.caller, at: s.at, args: Vec::new(), viewed: false })).collect();
                l.file_calls(caller, calls);
                scan(&mut reference, caller, copy);
            }
            assert_eq!(shape(&l.sites), shape(&reference), "round {round} step {step}");
        }
    }
}

#[test]
fn a_statement_new_only_in_libc_layouts_is_told_apart() {
    let types = crate::dtype::TypeFactoryImpl::new();
    types.kuna_mark_libc_layout("passwd");
    let mut l = Ledger::default();
    let r = reg();
    let unknown = Rc::new(Datatype::new(8, type_metatype::TYPE_UNKNOWN));
    l.own.insert(CALLEE, vec![typed(&r, 0x38, &unknown), typed(&r, 0x30, &unknown)]);
    let stated = |inputs: Vec<Typed>| CallerTypes {
        inputs,
        pointers_only: false,
        new_headless: false,
        headless_only: false,
        libc_only: false,
    };
    let laid = ptr_to(lone("passwd"));
    let only = stated(vec![typed(&r, 0x38, &laid)]);
    assert!(
        new_only_in_libc_layouts(&l, CALLEE, &only, &types),
        "gpasswd: a `passwd *` vote exists only because the table laid the record out"
    );
    let text = ptr_to(ptr_to(plain_char()));
    let mixed = stated(vec![typed(&r, 0x38, &laid), typed(&r, 0x30, &text)]);
    assert!(!new_only_in_libc_layouts(&l, CALLEE, &mixed, &types), "a new `char **` beside it is a statement without the layouts too");
    let dwarf = stated(vec![typed(&r, 0x38, &ptr_to(lone("group")))]);
    assert!(!new_only_in_libc_layouts(&l, CALLEE, &dwarf, &types), "a record the image defined is a commitment under any layout");
    l.stated.insert(CALLEE, Rc::new(stated(vec![typed(&r, 0x30, &text)])));
    let again = stated(vec![typed(&r, 0x38, &laid), typed(&r, 0x30, &text)]);
    assert!(new_only_in_libc_layouts(&l, CALLEE, &again, &types), "the `char **` the last statement held repeats it");
}

/// (`libctypes`) Callers that pass a laid-out record where the callee's own
/// decompile states a struct of the program's printed their argument cast to
/// that struct, so the vote is dropped; at a `void *` it stands, and so does a
/// `char **` beside it, and so does the record where no caller spells the
/// struct.
#[test]
fn a_laid_out_record_does_not_replace_the_callees_own_struct() {
    let types = crate::dtype::TypeFactoryImpl::new();
    types.kuna_mark_libc_layout("passwd");
    let r = reg();
    let stated = |inputs: Vec<Typed>| CallerTypes {
        inputs,
        pointers_only: false,
        new_headless: false,
        headless_only: false,
        libc_only: false,
    };
    let laid = ptr_to(lone("passwd"));
    let text = ptr_to(ptr_to(plain_char()));
    let mut l = ledger(&[(0x6600, Rc::clone(&laid))]);
    l.own.insert(CALLEE, vec![typed(&r, 0x38, &ptr_to(headless("struct_2"))), typed(&r, 0x30, &ptr_to(voidt()))]);
    let mut asked = Vec::new();
    let mut casts = |callers: &[uintb], name: &str| {
        asked.push((callers.to_vec(), name.to_string()));
        name == "struct_2"
    };
    let mut sushell = stated(vec![typed(&r, 0x38, &laid), typed(&r, 0x30, &text)]);
    assert!(keep_own_records(&l, CALLEE, &mut sushell, &types, &mut casts), "sulogin: main's `(struct_2 *)&pw` would go stale");
    assert_eq!(sushell.inputs.len(), 1);
    assert!(Rc::ptr_eq(&sushell.inputs[0].ct, &text), "the `char **` at the `void *` stands");
    assert_eq!(asked, vec![(vec![0x6600], "struct_2".to_string())], "the callers are asked about the callee's own struct");
    let mut open = stated(vec![typed(&r, 0x30, &laid)]);
    assert!(!keep_own_records(&l, CALLEE, &mut open, &types, &mut |_, _| true), "a `void *` parameter takes the record");
    let mut dwarf = stated(vec![typed(&r, 0x38, &ptr_to(lone("group")))]);
    assert!(!keep_own_records(&l, CALLEE, &mut dwarf, &types, &mut |_, _| true), "a record the image defined is no libc layout");
    let mut uncast = stated(vec![typed(&r, 0x38, &laid)]);
    assert!(
        !keep_own_records(&l, CALLEE, &mut uncast, &types, &mut |_, _| false),
        "dpkg secure_remove: a caller that spells no cast passes the record the vote states"
    );
    for site in l.sites.get_mut(&CALLEE).unwrap() {
        site.viewed = true;
    }
    let mut viewed = stated(vec![typed(&r, 0x38, &laid)]);
    let mut spells = |callers: &[uintb], _: &str| !callers.is_empty();
    assert!(!keep_own_records(&l, CALLEE, &mut viewed, &types, &mut spells), "a caller decompiled again drops its cast");
}

#[test]
fn a_caller_that_casts_an_argument_is_a_viewer_of_its_callee() {
    let mut l = ledger(&[(0x6600, ptr_to(record("struct_2"))), (0x6800, ptr_to(record("struct_3")))]);
    l.sites.get_mut(&CALLEE).unwrap()[1].viewed = true;
    assert_eq!(l.viewers(&[CALLEE]).into_iter().collect::<Vec<_>>(), [0x6800]);
    assert!(l.viewers(&[(CALLEE.0, CALLEE.1 + 0x10)]).is_empty());
}
