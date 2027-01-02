//! (kuna) Arguments a caller passed before its callee stated its list.
//!
//! The callee-first order has no callee-first answer inside a recursive
//! component: one member is decompiled before a partner it calls, and scores
//! that call's arguments alone. A register that still holds the member's own
//! parameter, or an earlier call's leftover, then looks passed:
//! `f(p,0,a1)` beside `int f(void *,int)`, which is not C.
//!
//! [`crate::p4_calls::kuna_sharedslots::arrange_call`] drops such an accumulator
//! slot where the callee has stated its list, and
//! [`crate::p4_calls::kuna_pointerslots::fill_call`] a pointer register, and the first
//! of them also a stack word. So each decompile files the slots of all kinds
//! it passed without a statement against them, and a caller is decompiled
//! again once the callee states a list that leaves one out ([`due`]). The other way
//! round, a register that still holds what the member was entered with can look unused,
//! and `f()` stood beside `int f(void *,int)`. So a caller is decompiled again as well
//! once the callee states a register that it does not pass. Only a
//! compiler spec whose default prototype has `positional="all"` has these slots.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::Address;
use kuna_base::types::{int4, uintb};

use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;
use crate::kuna_protoorder::{lacks_parameter, stated_key, RecoveredTypes};

type Key = (int4, uintb);

/// The slots a function passed to each of its callees.
pub type Passed = BTreeMap<Key, Vec<(Address, int4)>>;

/// What a callee-first run knows about the slots its calls pass.
#[derive(Debug, Default)]
pub struct Ledger {
    /// Per caller, from the decompile the run keeps.
    passed: BTreeMap<Key, Passed>,
    /// Per callee, every function ever filed as passing it a slot. A caller
    /// that no longer does has no row in `passed`.
    callers: BTreeMap<Key, BTreeSet<Key>>,
    /// The callees decompiled since [`due`] last looked.
    settled: BTreeSet<Key>,
    /// How many parameters the callee stated when a (caller, callee) pair was
    /// last redone. Only a shorter list redoes the pair again, so it ends.
    redone: BTreeMap<(Key, Key), usize>,
    /// Per caller, what it passes to each callee in registers, and how many parameters
    /// the callee stated then.
    saw: BTreeMap<Key, BTreeMap<Key, (usize, Vec<(Address, int4)>)>>,
    /// How often a (caller, callee) pair was redone for a parameter it did not pass.
    completed: BTreeMap<(Key, Key), usize>,
}

/// Two members of a cycle can each add a parameter that they only hand to the other.
const MAX_COMPLETED: usize = 3;

/// Does `stated` take a register that none of `passed` is in?
fn takes_another(stated: &RecoveredTypes, passed: &[(Address, int4)]) -> bool {
    stated.inputs.iter().filter(|(at, _, _)| !on_stack(at) && !at.is_join()).any(|(at, size, _)| {
        !crate::kuna_entryreads::overlaps(passed, at, *size)
    })
}

/// Does `stated` leave out the slot `[addr, addr+size)`, and does nothing in the
/// callee's finished body still use what arrives there?
///
/// A slot is named by the parameter that starts at it. A long takes the place of
/// two words, so where the callee takes `a0`, the word in `a0h` is one argument
/// too many, and the redo passes both halves as the long. A long passed where the
/// callee takes only `a0l` is one argument either way. The body uses a named
/// parameter as that parameter, so it is no other use of a slot inside it.
///
/// A stack word is left out only where the callee takes nothing on the stack: a register
/// that the caller saves across the call stands where an argument would.
pub(crate) fn left_out(stated: &RecoveredTypes, addr: &Address, size: int4) -> bool {
    let named = |a: &Address| stated.inputs.iter().any(|(input, _, _)| input == a);
    let Some(live) = &stated.live else { return false };
    if on_stack(addr) {
        return !stated.inputs.iter().any(|(input, _, _)| on_stack(input) || input.is_join())
            && !live.iter().any(|(at, _)| on_stack(at));
    }
    !named(addr)
        && !live.iter().any(|(a, n)| !named(a) && crate::kuna_entryreads::overlaps(&[(a.clone(), *n)], addr, size))
}

pub(crate) fn on_stack(addr: &Address) -> bool {
    addr.get_space().is_some_and(|space| space.get_type() == kuna_base::space::spacetype::IPTR_SPACEBASE)
}

/// File the slots the finished function `data`, entered at `entry`, passes.
/// A slot its callee's statement already spoke against stays for another
/// reason, and another decompile would keep it again. One the statement names is
/// filed too: a member of a cycle that is redone can state a shorter list than
/// the one its partner read.
pub fn record(arch: &mut Architecture, entry: &Address, data: &Funcdata) {
    if arch.default_fp().and_then(|model| crate::p4_calls::kuna_sharedslots::half_width(model)).is_none() {
        return;
    }
    let Some(own) = stated_key(entry) else { return };
    // The compiler of TASKING C refuses any argument that the definition lacks.
    let tasking = arch.tasking_c;
    let mut passed = Passed::new();
    let mut saw: BTreeMap<Key, (usize, Vec<(Address, int4)>)> = BTreeMap::new();
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        if fc.is_input_locked() || fc.is_dotdotdot() {
            continue;
        }
        // A function never reads its own statement.
        let Some(callee) = stated_key(fc.get_entry_address()).filter(|k| *k != own) else { continue };
        let seen = data.kuna_binding_statement(fc.get_entry_address());
        let registers = fc.final_input_storage().iter().filter(|(addr, _)| !on_stack(addr)).cloned().collect::<Vec<_>>();
        let known = seen.map_or(0, |stated| stated.inputs.len());
        // Of two calls the one that passes less decides.
        let fewer = saw.get(&callee).is_none_or(|(_, before)| registers.len() < before.len());
        if fewer {
            saw.insert(callee, (known, registers));
        }
        let slots = fc.final_input_storage().iter().filter(|(addr, size)| {
            if tasking { return !seen.is_some_and(|stated| lacks_parameter(stated, addr, *size)); }
            (crate::p4_calls::kuna_sharedslots::is_slot(fc.proto(), addr, *size)
                || crate::p4_calls::kuna_pointerslots::is_slot(fc.proto(), addr, *size)
                || on_stack(addr))
                && !seen.is_some_and(|stated| left_out(stated, addr, *size))
        });
        for slot in slots {
            let filed = passed.entry(callee).or_default();
            if !filed.contains(slot) {
                filed.push(slot.clone());
            }
        }
    }
    let ledger = &mut arch.kuna_cycleargs;
    for callee in saw.keys() {
        ledger.callers.entry(*callee).or_default().insert(own);
    }
    ledger.saw.insert(own, saw);
    file(ledger, own, passed);
}

fn file(ledger: &mut Ledger, own: Key, passed: Passed) {
    for callee in passed.keys() {
        ledger.callers.entry(*callee).or_default().insert(own);
    }
    if passed.is_empty() {
        ledger.passed.remove(&own);
    } else {
        ledger.passed.insert(own, passed);
    }
    if ledger.callers.contains_key(&own) {
        ledger.settled.insert(own);
    }
}

/// The callers to decompile again: each passes a slot that a callee decompiled
/// since the last look now leaves out of a list that binds its calls, or does not pass
/// a register that the list now has. A body
/// that was cut short, a variadic list and a declared one bind none.
pub fn due(arch: &mut Architecture) -> BTreeSet<Key> {
    // Overlap keeps both halves live during trial recovery. It does not
    // make the upper word a separate argument after the callee joins them.
    let tasking = arch.tasking_c;
    let refuses = |stated: &RecoveredTypes, addr: &Address, size| {
        if tasking {
            lacks_parameter(stated, addr, size) || (!on_stack(addr) && !addr.is_join() && left_out(stated, addr, size))
        } else {
            left_out(stated, addr, size)
        }
    };
    let ledger = &mut arch.kuna_cycleargs;
    let mut out = BTreeSet::new();
    for callee in std::mem::take(&mut ledger.settled) {
        let Some(stated) = arch.kuna_protoorder_types.get(&callee).filter(|s| !s.cut_short) else { continue };
        let taken = stated.inputs.len();
        for &caller in ledger.callers.get(&callee).into_iter().flatten() {
            let saw = ledger.saw.get(&caller).and_then(|saw| saw.get(&callee));
            if saw.is_some_and(|(known, passed)| *known < taken && takes_another(stated, passed)) {
                let times = ledger.completed.entry((caller, callee)).or_default();
                if *times < MAX_COMPLETED {
                    *times += 1;
                    out.insert(caller);
                    continue;
                }
            }
            let slots = ledger.passed.get(&caller).and_then(|passed| passed.get(&callee));
            if !slots.is_some_and(|slots| slots.iter().any(|(addr, size)| refuses(stated, addr, *size))) {
                continue;
            }
            let last = ledger.redone.entry((caller, callee)).or_insert(usize::MAX);
            if taken < *last {
                *last = taken;
                out.insert(caller);
            }
        }
    }
    out
}

/// What the function keyed `k` passes, for [`restore`].
pub fn passed(arch: &Architecture, k: Key) -> Option<Passed> {
    arch.kuna_cycleargs.passed.get(&k).cloned()
}

/// Put back what the function keyed `k` passed before a decompile the run then
/// discarded.
pub fn restore(arch: &mut Architecture, k: Key, passed: Option<Passed>) {
    file(&mut arch.kuna_cycleargs, k, passed.unwrap_or_default());
}

#[cfg(test)]
mod tests;
