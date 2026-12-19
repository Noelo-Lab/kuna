use super::*;

#[test]
fn a_caller_is_due_once_the_callee_it_copied_in_is_filed() {
    let mut ledger = Ledger { recording: true, ..Ledger::default() };
    let (caller, other, callee) = ((1, 0x10), (1, 0x20), (1, 0x30));
    ledger.waiting.entry(callee).or_default().extend([caller, other]);
    assert!(ledger.take_due().is_empty());
    ledger.callable.insert(callee, Callee { stated: true, returns: true });
    assert_eq!(ledger.take_due(), BTreeSet::from([caller, other]));
    assert!(ledger.waiting.is_empty());
    assert!(ledger.take_due().is_empty());
}

#[test]
fn nothing_is_due_outside_a_callee_first_run() {
    let mut ledger = Ledger::default();
    ledger.waiting.entry((1, 0x30)).or_default().insert((1, 0x10));
    ledger.callable.insert((1, 0x30), Callee { stated: false, returns: false });
    assert!(ledger.take_due().is_empty());
    assert_eq!(ledger.waiting.len(), 1);
}

#[test]
fn a_refused_caller_is_due_again_once() {
    let mut ledger = Ledger { recording: true, ..Ledger::default() };
    let (caller, callee) = ((1, 0x10), (1, 0x30));
    ledger.callable.insert(callee, Callee { stated: true, returns: true });
    ledger.refused.insert((caller, callee));
    ledger.waiting.entry(callee).or_default().insert(caller);
    assert_eq!(ledger.take_due(), BTreeSet::from([caller]));
    assert!(ledger.take_due().is_empty());
    assert!(ledger.refused.contains(&(caller, callee)));
}

#[test]
fn a_caller_waits_for_every_planned_callee_it_copied_in() {
    let (caller, a, b, unplanned) = ((1, 0x10), (1, 0x20), (1, 0x30), (1, 0x40));
    let mut ledger = Ledger { recording: true, ..Ledger::default() };
    ledger.planned.extend([caller, a, b]);
    ledger.seen.insert(caller);
    for k in [a, b, unplanned] {
        ledger.waiting.entry(k).or_default().insert(caller);
    }
    ledger.seen.insert(a);
    ledger.callable.insert(a, Callee { stated: true, returns: true });
    assert!(ledger.take_due().is_empty());
    ledger.seen.insert(b);
    assert_eq!(ledger.take_due(), BTreeSet::from([caller]));
    assert!(ledger.waiting.is_empty());
}

#[test]
fn a_refusal_is_due_before_the_other_callees_are_decompiled() {
    let (caller, callee, later) = ((1, 0x10), (1, 0x30), (1, 0x50));
    let mut ledger = Ledger { recording: true, ..Ledger::default() };
    ledger.planned.extend([caller, callee, later]);
    ledger.seen.extend([caller, callee]);
    ledger.callable.insert(callee, Callee { stated: true, returns: true });
    ledger.refused.insert((caller, callee));
    ledger.waiting.entry(callee).or_default().insert(caller);
    ledger.waiting.entry(later).or_default().insert(caller);
    assert_eq!(ledger.take_due(), BTreeSet::from([caller]));
    assert!(ledger.waiting.is_empty());
}

/// A stub refused before its export was decompiled never reached `record`, so its pair is
/// still in `bound`: it is due once the export is decompiled, and only once.
#[test]
fn a_refused_stub_is_due_once_its_export_is_decompiled() {
    let (stub, export) = ((1, 0x580), (1, 0x660));
    let mut ledger = Ledger { recording: true, ..Ledger::default() };
    ledger.planned.extend([stub, export]);
    ledger.seen.insert(stub);
    ledger.bound.borrow_mut().insert((stub, export));
    assert!(ledger.take_due().is_empty());
    assert_eq!(ledger.stubs.get(&stub), Some(&export));
    ledger.seen.insert(export);
    assert_eq!(ledger.take_due(), BTreeSet::from([stub]));
    // Refused again after the export was decompiled: the refusal stands.
    ledger.bound.borrow_mut().insert((stub, export));
    assert!(ledger.take_due().is_empty());
    assert!(ledger.stubs.is_empty());
}

/// An export outside the run's plan is never decompiled, so its refused stub does not wait.
#[test]
fn a_refused_stub_of_an_unplanned_export_does_not_wait() {
    let (stub, export) = ((1, 0x580), (1, 0x660));
    let mut ledger = Ledger { recording: true, ..Ledger::default() };
    ledger.planned.insert(stub);
    ledger.bound.borrow_mut().insert((stub, export));
    assert!(ledger.take_due().is_empty());
    assert!(ledger.stubs.is_empty());
}

/// `return_hint_caller.c`'s `alloc_node` is first stated `void`, and its stub is refused on that
/// statement. A caller reads its result, so the run decompiles it again returning a pointer, and
/// the stub is stale from then on, whatever its own later decompiles read: a round that redoes the
/// stub may keep its first result. Once taken, the stub is stale again only if the export is
/// decompiled after the redo. A stub whose export was not decompiled again is never stale.
#[test]
fn a_stub_is_stale_once_its_export_is_decompiled_again_after_the_stubs_first_decompile() {
    let (stub, export) = ((1, 0x1060), (1, 0x10b0));
    let (steady, its_export) = ((1, 0x10a0), (1, 0x10e0));
    let mut ledger = Ledger { recording: true, ..Ledger::default() };
    ledger.note_parked(export);
    ledger.note_parked(its_export);
    ledger.note_read(stub, export);
    ledger.note_read(steady, its_export);
    ledger.note_parked(export);
    ledger.note_read(stub, export);
    assert_eq!(ledger.take_stale_stubs(), BTreeSet::from([stub]));
    // The redo the caller makes reads the export's last statement.
    ledger.note_read(stub, export);
    assert!(ledger.take_stale_stubs().is_empty());
    ledger.note_parked(export);
    assert_eq!(ledger.take_stale_stubs(), BTreeSet::from([stub]));
    assert_eq!(ledger.first_read.borrow().get(&steady), Some(&(its_export, 1)));
}

/// A stub planned before its export reads no statement: the export's first decompile makes it
/// stale, as a later one does.
#[test]
fn a_stub_decompiled_before_its_export_is_stale_once_the_export_is_decompiled() {
    let (stub, export) = ((1, 0x580), (1, 0x660));
    let mut ledger = Ledger { recording: true, ..Ledger::default() };
    ledger.note_read(stub, export);
    assert!(ledger.take_stale_stubs().is_empty());
    ledger.note_parked(export);
    assert_eq!(ledger.take_stale_stubs(), BTreeSet::from([stub]));
}

/// Outside a callee-first run nothing is redone.
#[test]
fn no_stub_is_stale_outside_a_callee_first_run() {
    let (stub, export) = ((1, 0x580), (1, 0x660));
    let mut ledger = Ledger::default();
    ledger.note_read(stub, export);
    ledger.note_parked(export);
    assert!(ledger.take_stale_stubs().is_empty());
}
