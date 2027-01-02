//! (kuna `voidret`) How much of a result its callers may test in place.
//!
//! A caller compares `eax` with a constant, and the callee returns `rax`. C compares all of
//! `f(x)`. Both agree if the callee returns the zero- or sign-extension of `eax` and the sign
//! bit of the constant is clear. Otherwise the call is cut to the tested width first
//! ([`super::narrowed_call_result`]).
//!
//! A summary names the callees whose results a function hands on instead of copying what is
//! known of them, so it stays right when one of them is decompiled again. A caller that left
//! out the cut is decompiled again when its callee no longer allows that ([`misread`]).

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::{calc_mask, sign_extend_sized, Address};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode::*;

use super::{key, same_low_end, signed_use, Returns};
use crate::architecture::Architecture;
use crate::funcdata::Funcdata;
use crate::kuna_zextreturn::wider_over;
use crate::varnode::Varnode;

type Key = (int4, kuna_base::types::uintb);

/// Values followed from one function's returns.
const MAX_VALUES: usize = 64;
/// Functions followed from one summary.
const MAX_CALLEES: usize = 64;
/// How often a caller is decompiled again for one callee. Once is enough unless it fails.
const MAX_TRIES: usize = 2;

/// What a function returns.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Summary {
    /// Every value it returns is the extension of this many low bytes (0 if there is none),
    /// except for
    from: int4,
    /// what these calls return, each with the storage it is read in.
    calls: Vec<(Key, Address, int4)>,
}

/// A result that a function uses in place without a cut, read in `size` bytes at `addr`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Use {
    addr: Address,
    size: int4,
    /// Its sign or width counts, so that no wider result will do. Otherwise it is only compared
    /// with constants whose sign bit is clear.
    signed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Ledger {
    summaries: BTreeMap<Key, Summary>,
    /// Per function, those that hand on its result. Entries are never removed.
    wrappers: BTreeMap<Key, BTreeSet<Key>>,
    /// Per function and callee, the results it uses without a cut.
    uncut: BTreeMap<Key, BTreeMap<Key, Vec<Use>>>,
    /// Per callee, the functions that ever had such a use.
    testers: BTreeMap<Key, BTreeSet<Key>>,
    /// The functions whose summary or storage changed since [`misread`] last looked.
    moved: BTreeSet<Key>,
    /// The functions that a caller trusted wrongly, with the widest result seen then.
    untrusted: BTreeMap<Key, int4>,
    /// How often a caller was decompiled again for a callee.
    tries: BTreeMap<(Key, Key), usize>,
}

/// The rows of one function, to put back when a decompile of it is discarded.
#[derive(Clone, Debug, Default)]
pub(super) struct Rows {
    summary: Option<Summary>,
    uncut: Option<BTreeMap<Key, Vec<Use>>>,
}

/// What the live RETURNs of `data` return.
fn summarize(data: &Funcdata) -> Summary {
    let mut out = Summary { from: 0, calls: Vec::new() };
    let mut work: Vec<_> = data
        .obank()
        .iter_code(CPUI_RETURN)
        .filter_map(|id| data.obank().get(id))
        .filter(|o| !o.is_dead() && o.get_halt_type() == 0)
        .map(|o| o.get_in(1))
        .collect();
    if work.is_empty() {
        out.from = int4::MAX;
    }
    let mut seen = BTreeSet::new();
    while let Some(vn) = work.pop() {
        let Some((vn, v)) = vn.and_then(|vn| Some((vn, data.vbank().get(vn)?))) else {
            out.from = int4::MAX;
            break;
        };
        if !seen.insert(vn) {
            continue;
        }
        let size = v.get_size();
        // Masks and constants hold 64 bits.
        if size > 8 || seen.len() > MAX_VALUES {
            out.from = int4::MAX;
            break;
        }
        if v.is_constant() {
            let value = v.get_offset();
            let extends = |&n: &int4| {
                let low = value & calc_mask(n);
                value == low || value == sign_extend_sized(low, n, size)
            };
            out.from = out.from.max((1..size).find(extends).unwrap_or(size));
            continue;
        }
        let def = v.get_def().and_then(|op| Some((op, data.obank().get(op)?)));
        let mut from = size;
        if let Some((op, o)) = def {
            match o.code() {
                CPUI_COPY | CPUI_CAST => {
                    work.push(o.get_in(0));
                    continue;
                }
                CPUI_MULTIEQUAL => {
                    work.extend((0..o.num_input()).map(|i| o.get_in(i)));
                    continue;
                }
                CPUI_INT_ZEXT | CPUI_INT_SEXT => {
                    from = o.get_in(0).and_then(|vn| data.vbank().get(vn)).map_or(size, |v| v.get_size());
                }
                CPUI_CALL => {
                    let callee = data.get_call_specs_index(op).and_then(|i| key(data.get_call_specs(i).get_entry_address()));
                    if let Some(callee) = callee {
                        out.calls.push((callee, v.get_addr().clone(), size));
                        continue;
                    }
                }
                _ => {}
            }
        }
        let zeros = (1..size).find(|&n| v.get_nz_mask() & !calc_mask(n) == 0).unwrap_or(size);
        out.from = out.from.max(from.min(zeros));
    }
    out
}

/// Is the call result `v` read only by CASTs to fewer bytes, which print the cut?
fn is_cut(data: &Funcdata, v: &Varnode) -> bool {
    let mut readers = v.descend_iter().filter_map(|op| data.obank().get(op)).filter(|o| !o.is_dead()).peekable();
    readers.peek().is_some()
        && readers.all(|o| {
            let to = o.get_out().and_then(|out| data.vbank().get(out));
            o.code() == CPUI_CAST && to.is_some_and(|to| to.get_size() < v.get_size())
        })
}

/// The results that `data` uses in place without a cut where a wider one could change what C
/// computes, by callee.
fn uncut_uses(data: &Funcdata) -> BTreeMap<Key, Vec<Use>> {
    let mut out: BTreeMap<Key, Vec<Use>> = BTreeMap::new();
    for fc in (0..data.num_calls()).map(|i| data.get_call_specs(i)) {
        let Some(callee) = key(fc.get_entry_address()).filter(|_| !fc.proto().is_output_locked()) else { continue };
        let Some(vn) = data.obank().get(fc.get_op()).filter(|o| !o.is_dead()).and_then(|o| o.get_out()) else { continue };
        let Some(v) = data.vbank().get(vn).filter(|v| v.is_implied() && !v.is_type_lock()) else { continue };
        if is_cut(data, v) || signed_use(data, vn, true, false).is_none() {
            continue;
        }
        let signed = signed_use(data, vn, true, true).is_some();
        let new = Use { addr: v.get_addr().clone(), size: v.get_size(), signed };
        let uses = out.entry(callee).or_default();
        if !uses.contains(&new) {
            uses.push(new);
        }
    }
    out
}

/// File what `data`, the function keyed `own`, returns in `storage`, and which results it
/// uses without a cut.
pub(super) fn record(arch: &mut Architecture, own: Key, data: &Funcdata, storage: Option<&(Address, int4)>) {
    let summary = storage.map(|_| summarize(data));
    let uncut = uncut_uses(data);
    let before = arch.kuna_voidret.storage.get(&own);
    let ledger = &mut arch.kuna_voidret.extension;
    if before != storage || ledger.summaries.get(&own) != summary.as_ref() {
        ledger.moved.insert(own);
    }
    for (callee, ..) in summary.iter().flat_map(|s| &s.calls) {
        ledger.wrappers.entry(*callee).or_default().insert(own);
    }
    for callee in uncut.keys() {
        ledger.testers.entry(*callee).or_default().insert(own);
        // It can have been recorded before this function.
        ledger.moved.insert(*callee);
    }
    restore(arch, own, Rows { summary, uncut: Some(uncut) });
}

pub(super) fn rows(arch: &Architecture, k: Key) -> Rows {
    let ledger = &arch.kuna_voidret.extension;
    Rows { summary: ledger.summaries.get(&k).cloned(), uncut: ledger.uncut.get(&k).cloned() }
}

pub(super) fn restore(arch: &mut Architecture, k: Key, was: Rows) {
    let ledger = &mut arch.kuna_voidret.extension;
    match was.summary {
        Some(summary) => ledger.summaries.insert(k, summary),
        None => ledger.summaries.remove(&k),
    };
    match was.uncut.filter(|uses| !uses.is_empty()) {
        Some(uses) => ledger.uncut.insert(k, uses),
        None => ledger.uncut.remove(&k),
    };
}

/// The fewest low bytes that everything the function keyed `k` returns is the extension of,
/// if that is known: the least solution over the functions whose results it hands on. A
/// result that a function gets from a call to itself was returned by another RETURN first.
/// Functions that only hand on each other's results have none, and nothing is known of them.
fn extended(arch: &Architecture, k: Key) -> Option<int4> {
    let ledger = &arch.kuna_voidret.extension;
    let storage = &arch.kuna_voidret.storage;
    ledger.summaries.get(&k)?;
    let mut low = BTreeMap::from([(k, 0)]);
    let mut work = vec![k];
    while let Some(k) = work.pop() {
        for (callee, ..) in &ledger.summaries[&k].calls {
            if ledger.summaries.contains_key(callee) && !low.contains_key(callee) {
                low.insert(*callee, 0);
                work.push(*callee);
            }
        }
        if low.len() > MAX_CALLEES {
            return None;
        }
    }
    let members: Vec<Key> = low.keys().copied().collect();
    loop {
        let mut changed = false;
        for member in &members {
            let summary = &ledger.summaries[member];
            let handed = summary.calls.iter().map(|(callee, addr, size)| match (storage.get(callee), low.get(callee)) {
                (Some((at, n)), Some(&low)) if same_low_end(addr, *size, at, *n) => {
                    // C extends a narrower result of the callee.
                    if n < size { *n } else { low.min(*size) }
                }
                _ => *size,
            });
            let n = handed.fold(summary.from, int4::max);
            changed |= low.insert(*member, n) != Some(n);
        }
        if !changed {
            return low.get(&k).copied().filter(|&n| n > 0);
        }
    }
}

/// [`extended`], for a caller that decides on a cut.
pub(super) fn trusted(arch: &Architecture, k: Key) -> Option<int4> {
    extended(arch, k).filter(|_| always_cut(arch, k).is_none())
}

/// The size to cut every result of the function keyed `k` from, whatever it returns now, if a
/// caller trusted it wrongly before. Its summary or width can change again, and a cut stays
/// right then.
pub(super) fn always_cut(arch: &Architecture, k: Key) -> Option<int4> {
    arch.kuna_voidret.extension.untrusted.get(&k).copied()
}

/// The callees for which [`misread`] named the function keyed `own`. A call through a pointer
/// in memory (a GOT slot) has no target yet when its caller is seeded.
pub(super) fn named_for(arch: &Architecture, own: Key) -> impl Iterator<Item = Key> + '_ {
    let all = (own, (int4::MIN, 0))..=(own, (int4::MAX, kuna_base::types::uintb::MAX));
    arch.kuna_voidret.extension.tries.range(all).map(|((_, callee), _)| *callee)
}

/// The uses without a cut that need one, among those of the results of `callees`: the
/// caller, the callee and the size of its result.
fn wrong_uses<'a>(arch: &'a Architecture, callees: impl Iterator<Item = &'a Key>) -> Vec<(Key, Key, int4)> {
    let ledger = &arch.kuna_voidret.extension;
    let mut found = Vec::new();
    for callee in callees {
        let Some(testers) = ledger.testers.get(callee) else { continue };
        let Some((at, size)) = arch.kuna_voidret.storage.get(callee).map(|(at, size)| (at, *size)) else { continue };
        if size > 8 || arch.kuna_voidret.returns.get(callee) != Some(&Returns::Other) {
            continue;
        }
        let from = extended(arch, *callee).unwrap_or(size).min(size);
        let wrong = |caller: &&Key| {
            let uses = ledger.uncut.get(*caller).and_then(|uses| uses.get(callee));
            uses.into_iter().flatten().any(|u| wider_over(at, size, &u.addr, u.size) && (u.signed || u.size < from))
        };
        found.extend(testers.iter().filter(wrong).map(|caller| (*caller, *callee, size)));
    }
    found
}

/// The functions that use a result without a cut which needs one now, to decompile again. They
/// get it then ([`always_cut`]). One whose decompile fails is named [`MAX_TRIES`] times.
pub fn misread(arch: &mut Architecture) -> BTreeSet<Key> {
    let mut moved = std::mem::take(&mut arch.kuna_voidret.extension.moved);
    let mut work: Vec<Key> = moved.iter().copied().collect();
    let ledger = &arch.kuna_voidret.extension;
    while let Some(k) = work.pop() {
        work.extend(ledger.wrappers.get(&k).into_iter().flatten().copied().filter(|k| moved.insert(*k)));
    }
    let found = wrong_uses(arch, moved.iter());
    let ledger = &mut arch.kuna_voidret.extension;
    let mut out = BTreeSet::new();
    for (caller, callee, size) in found {
        let widest = ledger.untrusted.entry(callee).or_default();
        *widest = size.max(*widest);
        let tries = ledger.tries.entry((caller, callee)).or_default();
        if *tries < MAX_TRIES {
            *tries += 1;
            out.insert(caller);
        }
    }
    out
}

/// Have [`misread`] look at every use again, not only at those of what changed.
pub fn look_at_all(arch: &mut Architecture) {
    let ledger = &mut arch.kuna_voidret.extension;
    ledger.moved.extend(ledger.testers.keys());
}

/// The functions that still use too much of a result, each with the callee, after
/// [`misread`] names none any more.
pub fn left_wrong(arch: &Architecture) -> Vec<(Key, Key)> {
    let wrong = wrong_uses(arch, arch.kuna_voidret.extension.testers.keys());
    wrong.into_iter().map(|(caller, callee, _)| (caller, callee)).collect()
}

#[cfg(test)]
mod tests;
