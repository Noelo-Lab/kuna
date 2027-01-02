//! (kuna) Which results of `void` functions the code behind a call really uses, for a
//! compiler spec with `positional="all"`.
//!
//! A function recovered as `void` can leave a value in the result register: its
//! argument as it came, or what a function it calls returned. `long g(long x) {
//! return h(x); }` and `void g(long x) { h(x); }` have the same code. A call overwrites
//! that register, so code behind the call that uses it uses what this function
//! left, and the C needs a result there, whatever the source had.
//!
//! A 64-bit result comes in two registers. A caller that uses the second one behind the
//! same call as the first asks for both, and the function returns both or nothing.
//!
//! What only drifts from call to call says nothing. So a read counts if it reaches a
//! [`Sink::Used`]: an operation that computes with the value, stores it or tests
//! it, also inside a function that it is passed to, or behind one that returns it. A
//! cycle of functions that only pass a value around has none. A function that was not
//! decompiled in the run decides nothing ([`Ledger::used`]).
//!
//! Where nothing uses the value on any way it goes, and every function on the way
//! was decompiled, the C needs no result either ([`unused`]): the calls that it is
//! passed to get 0. That holds for one register behind one call. A way that is not
//! followed to its end ([`Sink::Unknown`]) rules it out, and so does a function called
//! there that takes another parameter afterwards.
//!
//! [`crate::kuna_voidret`] files the read and decompiles the function again. For a
//! demanded one it takes the value at each RETURN as it is, if every path has one.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::kuna_voidret::Returns;
use crate::op::PcodeOp;
use crate::p4_calls::kuna_valueparts::{moved, Moved, Part};
use crate::varnode::varnode_flags;

type Key = (int4, uintb);
/// A register range: its space, offset and size.
type Place = (int4, uintb, int4);

/// Values followed from one result or parameter.
const MAX_VALUES: usize = 256;

/// Where a value goes unchanged.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Sink {
    /// An operation depends on it.
    Used,
    /// The function returns it.
    Returned,
    /// It is an argument of a function.
    Argument(Key, Place),
    /// It goes where nothing tells whether it is used, like a call without a known
    /// destination.
    Unknown,
}

type Sinks = BTreeSet<Sink>;

/// A result that a function reads.
#[derive(Clone, Debug)]
struct Read {
    callee: Key,
    /// Where the call is, or `None` for a read that names no single call.
    site: Option<uintb>,
    addr: Address,
    size: int4,
    /// The register that is read, if it is the second one of a 64-bit result.
    second: Option<(Address, int4)>,
    sinks: Sinks,
}

/// The results behind calls of one function that nothing uses.
#[derive(Default)]
struct Unused {
    /// By call and callee, the register.
    sites: BTreeMap<(uintb, Key), (Address, int4)>,
    /// What the functions called here read at their entry when this was found.
    parameters: BTreeMap<Key, BTreeSet<Place>>,
}

/// How often the unused results of a function are looked for again after a function
/// that it calls takes another parameter.
const MAX_ATTEMPTS: usize = 3;

/// What each function of a run does with the results it reads and with what it is
/// passed.
#[derive(Default)]
pub struct Ledger {
    results: BTreeMap<Key, Vec<Read>>,
    /// The functions that each one calls.
    callees: BTreeMap<Key, BTreeSet<Key>>,
    parameters: BTreeMap<Key, Vec<(Place, Sinks)>>,
    /// With the second register, if that is used too.
    demanded: BTreeMap<Key, Option<(Address, int4)>>,
    unused: BTreeMap<Key, Unused>,
    attempts: BTreeMap<Key, usize>,
    /// The functions in `unused` that were `void` before.
    void: BTreeSet<Key>,
    changed: bool,
}

impl Ledger {
    /// Do callers decide what the functions of this run return?
    pub fn decides(&self) -> bool {
        !self.results.is_empty()
    }

    /// Does the result of `callee` reach a use?
    pub fn demanded(&self, callee: Key) -> bool {
        self.demanded.contains_key(&callee)
    }

    /// The second register of the result of `callee`, if it reaches a use.
    pub(crate) fn second(&self, callee: Key) -> Option<&(Address, int4)> {
        self.demanded.get(&callee)?.as_ref()
    }

    /// Does `read` ask for a register that its function does not return yet?
    fn asks(&self, read: &Read, returns: &BTreeMap<Key, Returns>) -> bool {
        match self.demanded.get(&read.callee) {
            // The second register alone is no result.
            None => read.second.is_none() && returns.get(&read.callee) == Some(&Returns::Void),
            Some(second) => read.second.as_ref().is_some_and(|(_, size)| second.as_ref().is_none_or(|(_, known)| known < size)),
        }
    }

    /// Does one of `sinks`, in the function keyed `own`, lead to a use?
    fn used(&self, own: Key, sinks: &Sinks) -> bool {
        let mut seen = BTreeSet::new();
        let mut work: Vec<(Key, &Sink)> = sinks.iter().map(|sink| (own, sink)).collect();
        while let Some((own, sink)) = work.pop() {
            match sink {
                Sink::Used => return true,
                Sink::Returned if self.demanded(own) => return true,
                Sink::Returned | Sink::Unknown => {}
                Sink::Argument(callee, place) => {
                    for (at, sinks) in self.parameters.get(callee).into_iter().flatten() {
                        if overlap(at, place) && seen.insert((*callee, *at)) {
                            work.extend(sinks.iter().map(|sink| (*callee, sink)));
                        }
                    }
                }
            }
        }
        false
    }

    /// Is every way that `sinks`, in the function keyed `own`, lead to known to its end:
    /// each function on it was decompiled, and one that would return the value is `void`?
    fn known(&self, own: Key, sinks: &Sinks, returns: &BTreeMap<Key, Returns>) -> bool {
        let mut seen = BTreeSet::new();
        let mut work: Vec<(Key, &Sink)> = sinks.iter().map(|sink| (own, sink)).collect();
        while let Some((own, sink)) = work.pop() {
            match sink {
                Sink::Used | Sink::Unknown => return false,
                Sink::Returned if returns.get(&own) == Some(&Returns::Void) => {}
                Sink::Returned => return false,
                Sink::Argument(callee, place) => {
                    let Some(parameters) = self.parameters.get(callee) else { return false };
                    for (at, sinks) in parameters.iter().filter(|(at, _)| overlap(at, place)) {
                        if seen.insert((*callee, *at)) {
                            work.extend(sinks.iter().map(|sink| (*callee, sink)));
                        }
                    }
                }
            }
        }
        true
    }

    /// Does what was found for `own` still hold?
    fn still_unused(&self, own: Key, unused: &Unused, returns: &BTreeMap<Key, Returns>) -> bool {
        unused.parameters == self.callee_parameters(own)
            && self.results.get(&own).into_iter().flatten().all(|read| {
                !read.site.is_some_and(|at| unused.sites.contains_key(&(at, read.callee)))
                    || self.known(own, &read.sinks, returns)
            })
    }

    /// What the functions called in `own` read at their entry, and those that these pass
    /// something to, to the end.
    fn callee_parameters(&self, own: Key) -> BTreeMap<Key, BTreeSet<Place>> {
        let mut out = BTreeMap::new();
        let mut work: Vec<Key> = self.callees.get(&own).into_iter().flatten().copied().collect();
        while let Some(callee) = work.pop() {
            if out.contains_key(&callee) {
                continue;
            }
            let parameters = self.parameters.get(&callee).map_or(&[][..], |list| &list[..]);
            out.insert(callee, parameters.iter().map(|(at, _)| *at).collect());
            work.extend(parameters.iter().flat_map(|(_, sinks)| sinks).filter_map(|sink| match sink {
                Sink::Argument(next, _) => Some(*next),
                _ => None,
            }));
        }
        out
    }
}

fn overlap(a: &Place, b: &Place) -> bool {
    a.0 == b.0 && a.1 < b.1 + b.2 as uintb && b.1 < a.1 + a.2 as uintb
}

fn key(entry: &Address) -> Option<Key> {
    Some((entry.get_space()?.get_index(), entry.get_offset()))
}

fn place(addr: &Address, size: int4) -> Option<Place> {
    let space = addr.get_space().filter(|space| space.get_type() == spacetype::IPTR_PROCESSOR)?;
    Some((space.get_index(), addr.get_offset(), size))
}

pub(crate) fn applies(data: &Funcdata) -> bool {
    data.get_func_proto().has_model() && data.get_func_proto().model().output().is_positional()
}

/// Where the value `vn` goes through operations that only move it ([`crate::p4_calls::kuna_valueparts`]). Bytes
/// that are only beside it in a wider value are not followed.
fn sinks(data: &Funcdata, vn: VarnodeId) -> Sinks {
    use OpCode::*;
    let mut out = Sinks::new();
    let Some(size) = data.vbank().get(vn).map(|v| v.get_size()) else { return Sinks::from([Sink::Unknown]) };
    let start = Part { vn, at: 0, size };
    let mut seen = BTreeSet::from([start]);
    let mut work = vec![start];
    while let Some(part) = work.pop() {
        let vn = part.vn;
        let Some(v) = data.vbank().get(vn) else {
            out.insert(Sink::Unknown);
            continue;
        };
        for id in v.descend_iter() {
            let Some(op) = data.obank().get(id) else {
                out.insert(Sink::Unknown);
                continue;
            };
            if op.is_dead() {
                continue;
            }
            match op.code() {
                CPUI_RETURN => {
                    // The first input is where the function returns to.
                    if op.get_in(0) == Some(vn) {
                        out.insert(Sink::Used);
                    }
                    if (1..op.num_input()).any(|slot| op.get_in(slot) == Some(vn)) {
                        out.insert(if op.get_halt_type() == 0 { Sink::Returned } else { Sink::Unknown });
                    }
                }
                CPUI_CALL | CPUI_CALLIND if op.get_in(0) != Some(vn) => {
                    out.extend(arguments(data, id, op, vn).unwrap_or_else(|| Sinks::from([Sink::Unknown])));
                }
                _ => {
                    let Some((next, to)) = op.get_out().and_then(|next| Some((next, data.vbank().get(next)?))) else {
                        out.insert(Sink::Used);
                        continue;
                    };
                    // A call can read a local whose address it knows.
                    if op.code() == CPUI_INDIRECT && op.get_in(0) == Some(vn) && seen_by_call(data, op, to) {
                        out.insert(Sink::Unknown);
                    }
                    for slot in (0..op.num_input()).filter(|slot| op.get_in(*slot) == Some(vn)) {
                        let part = match moved(data, op, slot, part, next, to.get_size()) {
                            Moved::To(part) => part,
                            Moved::Gone => continue,
                            Moved::Computed => {
                                out.insert(Sink::Used);
                                continue;
                            }
                        };
                        // A global keeps the value for others.
                        if to.is_persist() && op.code() != CPUI_INDIRECT {
                            out.insert(Sink::Used);
                        } else if seen.contains(&part) {
                        } else if seen.len() < MAX_VALUES {
                            seen.insert(part);
                            work.push(part);
                        } else {
                            out.insert(Sink::Unknown);
                        }
                    }
                }
            }
        }
    }
    out
}

/// Does the INDIRECT `op` say that a call can change the local `local`, so that it can read it too?
fn seen_by_call(data: &Funcdata, op: &PcodeOp, local: &crate::varnode::Varnode) -> bool {
    let call = || {
        let iop = data.vbank().get(op.get_in(1)?).filter(|v| v.get_space().get_type() == spacetype::IPTR_IOP)?;
        data.obank().get(OpId::from(slotmap::KeyData::from_ffi(iop.get_offset())))
    };
    local.get_space().get_type() == spacetype::IPTR_SPACEBASE
        && call().is_some_and(|op| matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
}

/// The parameters that the call `id` passes `vn` in, or `None` if one is not known.
fn arguments(data: &Funcdata, id: OpId, op: &PcodeOp, vn: VarnodeId) -> Option<Sinks> {
    let fc = data.get_call_specs(data.get_call_specs_index(id)?);
    if fc.proto().is_input_locked() {
        return Some(Sinks::from([Sink::Used]));
    }
    let callee = key(fc.get_entry_address())?;
    let storage = fc.final_input_storage();
    if storage.len() + 1 != op.num_input() as usize {
        return None;
    }
    (1..op.num_input())
        .filter(|slot| op.get_in(*slot) == Some(vn))
        .map(|slot| {
            let (addr, size) = &storage[slot as usize - 1];
            Some(Sink::Argument(callee, place(addr, *size)?))
        })
        .collect()
}

/// What the call `call` leaves in `[addr, addr+size)` beside its result.
fn left(data: &Funcdata, call: OpId, (addr, size): &(Address, int4)) -> Vec<VarnodeId> {
    data.vbank()
        .iter_loc_addr_range(addr, &(addr + *size as i64))
        .filter(|vn| {
            data.vbank()
                .get(*vn)
                .and_then(|v| v.get_def())
                .and_then(|def| data.obank().get(def))
                .filter(|op| !op.is_dead() && op.is_indirect_creation())
                .and_then(|op| data.vbank().get(op.get_in(1)?))
                .filter(|vn| vn.get_space().get_type() == spacetype::IPTR_IOP)
                .is_some_and(|vn| OpId::from(slotmap::KeyData::from_ffi(vn.get_offset())) == call)
        })
        .collect()
}

/// Record what the function at `entry` does with results and parameters.
pub fn record(arch: &mut Architecture, entry: &Address, fd: &Funcdata) {
    if !applies(fd) {
        return;
    }
    let Some(own) = key(entry) else { return };
    let site = |op| fd.obank().get(op).filter(|op: &&PcodeOp| !op.is_dead()).map(|op| op.get_addr().get_offset());
    let pair = crate::p4_calls::kuna_pairslots::result_registers(fd.get_func_proto());
    let mut results = Vec::new();
    let mut callees = BTreeSet::new();
    for fc in fd.call_specs() {
        let Some(callee) = key(fc.get_entry_address()) else { continue };
        callees.insert(callee);
        if fc.proto().is_output_locked() {
            continue;
        }
        let Some(out) = fd.obank().get(fc.get_op()).filter(|op| !op.is_dead()).and_then(|op| op.get_out()) else {
            continue;
        };
        if let Some((addr, size)) = crate::kuna_voidret::result_storage(fd, out) {
            if let Some([first, second]) = pair.as_ref().filter(|_| addr.is_join()) {
                // Of the second register only the bytes that are used count.
                let bits = fd.vbank().get(out).map_or(uintb::MAX, |v| v.get_consume()) >> (8 * first.1);
                let half = second.1 / 2;
                let width = if bits >> (8 * half) != 0 { Some(second.1) } else { (bits != 0).then_some(half) };
                let sinks = sinks(fd, out);
                let whole = Read { callee, site: None, addr: first.0.clone(), size: first.1, second: None, sinks };
                if let Some(width) = width {
                    results.push(Read { second: Some((second.0.clone(), width)), ..whole.clone() });
                }
                results.push(whole);
                continue;
            }
            // An instruction that calls twice does not say which call it is.
            let site = site(fc.get_op())
                .filter(|at| fd.call_specs().iter().filter(|other| site(other.get_op()) == Some(*at)).count() == 1);
            if let Some([_, second]) = pair.as_ref().filter(|[first, _]| *first == (addr.clone(), size)) {
                // A 48-bit value has one word in the second register.
                let start = second.0.get_offset();
                for vn in left(fd, fc.get_op(), second) {
                    let Some(v) = fd.vbank().get(vn) else { continue };
                    let end = (v.get_offset() + v.get_size() as uintb - start) as int4;
                    let read = if 2 * end <= second.1 { second.1 / 2 } else { second.1 };
                    let sinks = sinks(fd, vn);
                    if !sinks.is_empty() {
                        let second = Some((second.0.clone(), read));
                        results.push(Read { callee, site: None, addr: addr.clone(), size, second, sinks });
                    }
                }
            }
            results.push(Read { callee, site, addr, size, second: None, sinks: sinks(fd, out) });
        }
    }
    for (callee, storage) in fd.kuna_forced_claims() {
        use crate::p4_calls::kuna_pairslots::{result_part, ResultPart};
        let part = pair.as_ref().map(|pair| (pair, result_part(pair, storage)));
        let (first, second) = match part {
            Some((_, ResultPart::Beside)) => continue,
            Some(([first, _], ResultPart::First(size))) => ((first.0.clone(), size), None),
            Some(([first, second], ResultPart::Second(size))) => (first.clone(), Some((second.0.clone(), size))),
            Some((_, ResultPart::Other)) | None => (storage.clone(), None),
        };
        let sinks = Sinks::from([Sink::Returned]);
        results.push(Read { callee: *callee, site: None, addr: first.0.clone(), size: first.1, second, sinks });
    }
    let parameters = fd
        .vbank()
        .iter_def_flag(varnode_flags::input)
        .filter_map(|vn| {
            let v = fd.vbank().get(vn)?;
            Some((place(v.get_addr(), v.get_size())?, sinks(fd, vn)))
        })
        .filter(|(_, sinks)| !sinks.is_empty())
        .collect();
    let ledger = &mut arch.kuna_liveresults;
    // What [`drop_unused`] took out of this decompile can still turn out to be used.
    if let (Some(unused), Some(before)) = (ledger.unused.get(&own), ledger.results.get(&own)) {
        let taken = |read: &&Read| read.site.is_some_and(|at| unused.sites.contains_key(&(at, read.callee)));
        results.extend(before.iter().filter(taken).cloned());
    }
    ledger.results.insert(own, results);
    ledger.callees.insert(own, callees);
    ledger.parameters.insert(own, parameters);
    ledger.changed = true;
}

/// The `void` functions whose result turns out to be used, to decompile again, and
/// those that failed to return because they return the result of such a function. A
/// function is demanded once, and once more for each of the two widths of its second
/// register, so each is named at most three times, and three more for each function it
/// calls.
pub fn due(arch: &mut Architecture) -> BTreeSet<Key> {
    if !std::mem::take(&mut arch.kuna_liveresults.changed) {
        return BTreeSet::new();
    }
    demand(arch, |ledger, own, read, _| ledger.used(own, &read.sinks))
}

/// The `void` functions whose result is still read where neither a use nor its absence is
/// proved: the value goes back to an unknown caller, or to a function that is not known. TASKING C
/// has no value of a `void` call, so these return what they leave. Asked when [`unused`] has
/// nothing left. Each function is named once.
pub fn unsettled(arch: &mut Architecture) -> BTreeSet<Key> {
    if !arch.tasking_c {
        return BTreeSet::new();
    }
    demand(arch, |ledger, own, read, returns| !read.sinks.is_empty() && !ledger.known(own, &read.sinks, returns))
}

/// Ask for every result that `wanted` picks.
fn demand(
    arch: &mut Architecture, wanted: impl Fn(&Ledger, Key, &Read, &BTreeMap<Key, Returns>) -> bool,
) -> BTreeSet<Key> {
    let mut out = BTreeSet::new();
    loop {
        let ledger = &arch.kuna_liveresults;
        let found: Vec<(Key, Read)> = ledger
            .results
            .iter()
            .flat_map(|(own, results)| results.iter().map(move |read| (*own, read)))
            .filter(|(own, read)| {
                let returns = &arch.kuna_voidret.returns;
                ledger.asks(read, returns) && wanted(ledger, *own, read, returns)
            })
            .map(|(own, read)| (own, read.clone()))
            .collect();
        if found.is_empty() {
            return out;
        }
        for (own, Read { callee, addr, size, second, .. }) in found {
            crate::kuna_voidret::file_live_result(arch, own, callee, (addr, size));
            let known = arch.kuna_liveresults.demanded.entry(callee).or_default();
            *known = known.take().into_iter().chain(second).max_by_key(|(_, size)| *size);
            arch.kuna_voidret.withdrawn.remove(&callee);
            arch.kuna_liveresults.void.remove(&callee);
            out.insert(callee);
            for (reader, unused) in &mut arch.kuna_liveresults.unused {
                let before = unused.sites.len();
                unused.sites.retain(|(_, other), _| *other != callee);
                if unused.sites.len() < before {
                    out.insert(*reader);
                }
            }
            if arch.kuna_liveresults.demanded(own) && arch.kuna_voidret.returns.get(&own) == Some(&Returns::Void) {
                // It can have been withdrawn because this result was missing.
                arch.kuna_voidret.withdrawn.remove(&own);
                arch.kuna_voidret.unset.remove(&own);
                out.insert(own);
            }
        }
    }
}

/// The functions to decompile again without the result of a `void` callee, because
/// nothing uses it, and those that need it back, because a function they call has
/// taken another parameter since. Asked once every function is decompiled. A result
/// is named once, or [`MAX_ATTEMPTS`] times if parameters change. The second set are
/// the functions whose present C must not stay, because it passes a 0 that is no
/// longer proved unused.
pub fn unused(arch: &mut Architecture) -> (BTreeSet<Key>, BTreeSet<Key>) {
    let returns = &arch.kuna_voidret.returns;
    let ledger = &mut arch.kuna_liveresults;
    let stale: BTreeSet<Key> = ledger
        .unused
        .iter()
        .filter(|(own, unused)| !unused.sites.is_empty() && !ledger.still_unused(**own, unused, returns))
        .map(|(own, _)| *own)
        .collect();
    if !stale.is_empty() {
        for own in &stale {
            ledger.unused.remove(own);
            ledger.void.remove(own);
        }
        return (stale.clone(), stale);
    }
    let mut out = BTreeSet::new();
    let mut found: Vec<(Key, Unused)> = Vec::new();
    for (own, results) in &ledger.results {
        if ledger.attempts.get(own).is_some_and(|n| *n >= MAX_ATTEMPTS) {
            continue;
        }
        let known = |read: &&Read| ledger.known(*own, &read.sinks, returns);
        let taken = |read: &&Read| {
            let unused = ledger.unused.get(own);
            unused.is_some_and(|unused| read.site.is_some_and(|at| unused.sites.contains_key(&(at, read.callee))))
        };
        // A read that names no call can be of any.
        let named = |read: &&Read| {
            let any = |r: &&Read| r.callee == read.callee && r.site.is_none() && r.second.is_none();
            results.iter().filter(any).all(|r| known(&r))
        };
        let sites: BTreeMap<_, _> = results
            .iter()
            .filter(|read| returns.get(&read.callee) == Some(&Returns::Void) && !ledger.demanded(read.callee))
            .filter(|read| !read.sinks.is_empty() && !taken(read) && known(read) && named(read))
            .filter_map(|read| Some(((read.site?, read.callee), (read.addr.clone(), read.size))))
            .collect();
        if !sites.is_empty() {
            found.push((*own, Unused { sites, parameters: ledger.callee_parameters(*own) }));
        }
    }
    for (own, new) in found {
        *ledger.attempts.entry(own).or_default() += 1;
        let unused = ledger.unused.entry(own).or_default();
        unused.sites.extend(new.sites);
        unused.parameters = new.parameters;
        if returns.get(&own) == Some(&Returns::Void) {
            ledger.void.insert(own);
        }
        out.insert(own);
    }
    // Reads that lead nowhere no longer ask a function for a result, unless another does.
    let wanted: BTreeSet<Key> = ledger
        .results
        .iter()
        .flat_map(|(own, results)| results.iter().map(move |read| (*own, read)))
        .filter(|(own, read)| read.second.is_none() && !read.sinks.is_empty() && !ledger.known(*own, &read.sinks, returns))
        .map(|(_, read)| read.callee)
        .collect();
    let left = out.iter().filter_map(|own| ledger.unused.get(own)).flat_map(|unused| unused.sites.keys());
    arch.kuna_voidret.withdrawn.extend(left.map(|(_, callee)| *callee).filter(|callee| !wanted.contains(callee)));
    (out, BTreeSet::new())
}

/// Set each result register that nothing uses to 0 behind its call. `data` is raw
/// p-code.
pub(crate) fn drop_unused(data: &mut Funcdata, arch: &Architecture) -> kuna_base::error::KunaResult<()> {
    let ledger = &arch.kuna_liveresults;
    let Some((own, unused)) = key(data.get_address()).and_then(|own| Some((own, ledger.unused.get(&own)?))) else {
        return Ok(());
    };
    let calls: Vec<(OpId, Address, (Address, int4))> = data
        .call_specs()
        .iter()
        .filter_map(|fc| {
            let at = data.obank().get(fc.get_op())?.get_addr().clone();
            let register = unused.sites.get(&(at.get_offset(), key(fc.get_entry_address())?))?.clone();
            Some((fc.get_op(), at, register))
        })
        .collect();
    for (call, at, (addr, size)) in calls {
        let op = data.new_op(1, at.clone());
        data.op_set_opcode_code(op, OpCode::CPUI_COPY);
        let zero = data.new_constant(size, 0);
        data.op_set_input(op, zero, 0)?;
        data.new_varnode_out(size, &addr, op)?;
        data.op_insert_after(op, call);
        data.warning("The callee returns nothing. Its result register is passed on but never used, so 0 is passed", &at);
    }
    data.kuna_kept_void = ledger.void.contains(&own);
    Ok(())
}

/// The 0 that [`drop_unused`] sets is no result: a function that was `void` stays so.
pub(crate) fn keep_void(data: &mut Funcdata, active: &mut crate::fspec::ParamActive) {
    let stated = data.get_func_proto().has_store() && data.get_func_proto().is_output_locked();
    if !data.kuna_kept_void || stated {
        return;
    }
    for i in 0..active.get_num_trials() {
        active.get_trial_mut(i).mark_no_use();
    }
    let arch = std::rc::Rc::clone(data.get_arch());
    if let Some(types) = arch.types().filter(|_| data.get_func_proto().has_store()) {
        let _ = data.get_func_proto_mut().clear_unlocked_output(types);
    }
}

#[cfg(test)]
mod tests;
