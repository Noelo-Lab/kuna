//! (kuna) The guard bytes that a Carmel caller leaves above its arguments.
//!
//! A function that reads bits 39 to 32 of `a0`, `a1` or `a2` at its entry takes
//! them from `entryGuard0`, `entryGuard1` or `entryGuard2`
//! ([`crate::p9_emit::kuna_entryguard`]), because a C argument has 32 bits. Its
//! callers set these variables here: ahead of the call, in the raw p-code, the
//! byte of the register is copied to the variable. Heritage then finds the value
//! that reaches the call. Neither the sign of the argument nor the prototype has
//! a say, and a byte that the caller got from its own caller makes it a reader too.
//!
//! What a function reads is known once it was decompiled, so a caller decompiled
//! before that is decompiled again ([`due`]). The bytes of a function only grow in
//! number, so this ends.
//!
//! The other way round, a caller can read the byte that a call left above its result.
//! No rule gives it: compiled code extends the sign in some functions and leaves the
//! carry of the last operation in others. So a function whose callers read the byte
//! sets `resultGuard0` or `resultGuard1` to it ahead of each return, and the caller
//! reads that behind the call. A function that passes on the result of another call
//! reads the byte of that call in turn.
//!
//! Behind an indirect call, a function that was not decompiled in the same run, or one
//! that returns the result of its own recursive call, the byte is not known. The C asks
//! for it with `v4 = callGuard0();` as the next statement ([`ActionCallGuards`]). Nothing
//! defines that function, so the program does not link unnoticed.
//!
//! Limits:
//! - An indirect call, or a function that was not decompiled in the same run, has
//!   no assignment. The warning at the entry of the function is all there is.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;
use kuna_sleigh::translate::Translate;

use crate::action::{ruleflags, Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p9_emit::kuna_entryguard::{needed, INCOMPLETE, STATE};

type Key = (int4, uintb);
/// Which of the three bytes a function reads.
pub(crate) type Guards = [bool; 3];

/// The registers with the guard bytes, in the order of [`STATE`].
pub(crate) const BYTES: [&str; 3] = ["gb0", "gb1", "gb2"];

/// A helper can return flags rather than a C value. Keep the whole EST word:
/// different callers can branch on different combinations of its bits.
pub(crate) const EST: usize = 2;
const OUTPUT: [&str; 3] = ["gb0", "gb1", "est"];
pub(crate) type Results = [bool; OUTPUT.len()];
const RESULT: [&str; OUTPUT.len()] = ["resultGuard0", "resultGuard1", "resultEst"];
pub(crate) const BEHIND_CALL: [&str; OUTPUT.len()] = ["callGuard0", "callGuard1", "callEst"];

fn result_size(n: usize) -> int4 {
    if n == EST { 2 } else { 1 }
}

/// Operations looked at to tell whether a byte is known.
const MAX_VALUES: usize = 256;

/// What the functions of a run read, and what their callers set.
#[derive(Default)]
pub struct Ledger {
    needs: BTreeMap<Key, Guards>,
    /// Per function, what its last decompile set for each function it calls.
    set: BTreeMap<Key, BTreeMap<Key, Guards>>,
    callers: BTreeMap<Key, BTreeSet<Key>>,
    /// The functions to look at again in [`due`].
    changed: BTreeSet<Key>,
    /// Per function, the bytes above its result that a caller reads.
    wanted: BTreeMap<Key, Results>,
    /// Per function, those that its last decompile was asked to set and those it sets.
    given: BTreeMap<Key, (Results, Results)>,
    /// The bytes that a function set once and no longer does. It is not asked again.
    lost: BTreeMap<Key, Results>,
    /// Per function, the bytes that its last decompile reads behind its calls.
    taken: BTreeMap<Key, BTreeMap<Key, Results>>,
}

impl Ledger {
    fn gives(&self, callee: Key) -> Results {
        let given = self.given.get(&callee).map(|(_, given)| *given).unwrap_or_default();
        let lost = self.lost.get(&callee).copied().unwrap_or_default();
        std::array::from_fn(|n| given[n] && !lost[n])
    }
}

/// What the C of a function has for the bytes above results.
#[derive(Clone, Default)]
pub(crate) struct ResultGuards {
    /// To set ahead of each return.
    asked: Results,
    /// Of these, those with no known value on some path.
    unknown: Results,
    /// Read behind the calls of each function.
    taken: BTreeMap<Key, Results>,
    /// The functions whose byte [`BEHIND_CALL`] stands for.
    missed: BTreeMap<Key, Results>,
}

/// Start with what the raw code of the functions says
/// ([`crate::p4_calls::kuna_guarddemand`]).
pub(crate) fn expect(arch: &mut Architecture, needs: BTreeMap<Key, Guards>, wanted: BTreeMap<Key, Results>) {
    let ledger = &mut arch.kuna_callguards;
    // A function sets what it is asked for until its body shows that it cannot.
    ledger.given = wanted.iter().filter(|(key, _)| needs.contains_key(key)).map(|(key, all)| (*key, (*all, *all))).collect();
    ledger.needs = needs;
    ledger.wanted = wanted;
}

fn key(entry: &Address) -> Option<Key> {
    Some((entry.get_space()?.get_index(), entry.get_offset()))
}

/// Is `vn` a variable that holds the guard byte above an argument or a result?
pub(crate) fn is_guard(data: &Funcdata, vn: VarnodeId) -> bool {
    use crate::database::DatabaseArch as _;
    data.get_arch().carmel_entry_word
        && data.vbank().get(vn).is_some_and(|v| {
            let name = data.get_arch().translate().get_register_name(v.get_space(), v.get_offset(), v.get_size());
            STATE.contains(&name.as_str()) || RESULT.contains(&name.as_str())
        })
}

/// Copy the bytes that the callees of `data` read to their variables, ahead of
/// each call. `data` is raw p-code.
pub(crate) fn insert(data: &mut Funcdata, arch: &Architecture) -> KunaResult<()> {
    let calls: Vec<(OpId, Key)> =
        data.call_specs().iter().filter_map(|fc| Some((fc.get_op(), key(fc.get_entry_address())?))).collect();
    let mut set = BTreeMap::new();
    for (call, callee) in calls {
        let needs = arch.kuna_callguards.needs.get(&callee).copied().unwrap_or_default();
        set.insert(callee, needs);
        for n in (0..STATE.len()).filter(|n| needs[*n]) {
            let (byte, state) =
                (arch.translate().get_register_data(BYTES[n])?, arch.translate().get_register_data(STATE[n])?);
            let (Some(from), Some(to)) = (byte.space, state.space) else { continue };
            let at = data.obank().get(call).expect("a call of the function").get_addr().clone();
            let op = data.new_op(1, at);
            data.op_set_opcode_code(op, OpCode::CPUI_INT_ZEXT);
            let input = data.new_varnode(byte.size as int4, &Address::new(from, byte.offset), None);
            data.op_set_input(op, input, 0)?;
            data.new_varnode_out(state.size as int4, &Address::new(to, state.offset), op)?;
            data.op_insert_before(op, call);
        }
    }
    data.kuna_call_guards = set;
    insert_results(data, arch)
}

/// Copy the byte `from` to `to`, extended or cut to its size, next to `op`.
fn copy(data: &mut Funcdata, arch: &Architecture, from: &str, to: &str, next: OpId, after: bool) -> KunaResult<()> {
    let (from, to) = (arch.translate().get_register_data(from)?, arch.translate().get_register_data(to)?);
    let (Some(source), Some(target)) = (from.space, to.space) else { return Ok(()) };
    let at = data.obank().get(next).expect("an operation of the function").get_addr().clone();
    let narrows = from.size > to.size;
    let op = data.new_op(if narrows { 2 } else { 1 }, at);
    data.op_set_opcode_code(op, match from.size.cmp(&to.size) {
        std::cmp::Ordering::Less => OpCode::CPUI_INT_ZEXT,
        std::cmp::Ordering::Equal => OpCode::CPUI_COPY,
        std::cmp::Ordering::Greater => OpCode::CPUI_SUBPIECE,
    });
    let input = data.new_varnode(from.size as int4, &Address::new(source, from.offset), None);
    data.op_set_input(op, input, 0)?;
    if narrows {
        let low = data.new_constant(4, 0);
        data.op_set_input(op, low, 1)?;
    }
    data.new_varnode_out(to.size as int4, &Address::new(target, to.offset), op)?;
    if after {
        data.op_insert_after(op, next);
    } else {
        data.op_insert_before(op, next);
    }
    Ok(())
}

const UNKNOWN_EST: &str = "EST is read after this call and not known";

/// A previous drive can have asked for EST before the helper published it.
pub(crate) fn clear_resolved_status(arch: &mut Architecture, data: &Funcdata) {
    let taken = &data.kuna_result_guards.taken;
    if !taken.values().any(|outputs| outputs[EST]) {
        return;
    }
    arch.commentdb.retain_comments(|c| {
        c.func_addr != *data.get_address()
            || c.tp != crate::architecture::comment_type::warning
            || c.text.strip_prefix("WARNING: ") != Some(UNKNOWN_EST)
            || !data.call_specs().iter().any(|fc| {
                key(fc.get_entry_address()).and_then(|k| taken.get(&k)).is_some_and(|outputs| outputs[EST])
                    && data.obank().get(fc.get_op()).is_some_and(|op| op.get_addr() == &c.addr)
            })
    });
}

/// Set the bytes above the result ahead of each return, and read those that the
/// functions called here set.
fn insert_results(data: &mut Funcdata, arch: &Architecture) -> KunaResult<()> {
    let ledger = &arch.kuna_callguards;
    let Some(own) = key(data.get_address()) else { return Ok(()) };
    let lost = ledger.lost.get(&own).copied().unwrap_or_default();
    let wanted = ledger.wanted.get(&own).copied().unwrap_or_default();
    let asked: Results = std::array::from_fn(|n| wanted[n] && !lost[n]);
    let returns: Vec<OpId> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter(|&op| data.obank().get(op).is_some_and(|op| !op.is_dead() && op.get_halt_type() == 0))
        .collect();
    let calls: Vec<(OpId, Key)> =
        data.call_specs().iter().filter_map(|fc| Some((fc.get_op(), key(fc.get_entry_address())?))).collect();
    let mut taken = BTreeMap::new();
    for n in 0..RESULT.len() {
        for &op in returns.iter().filter(|_| asked[n]) {
            copy(data, arch, OUTPUT[n], RESULT[n], op, false)?;
        }
        for &(call, callee) in &calls {
            let gives = ledger.gives(callee);
            taken.insert(callee, gives);
            if gives[n] {
                copy(data, arch, RESULT[n], OUTPUT[n], call, true)?;
            }
        }
    }
    data.kuna_result_guards = ResultGuards { asked, taken, ..Default::default() };
    Ok(())
}

/// The call that `indirect` belongs to, and the byte above its result that ends the
/// value it leaves.
fn result_byte(data: &Funcdata, indirect: OpId) -> Option<(OpId, usize)> {
    use crate::database::DatabaseArch as _;
    use kuna_base::space::spacetype;
    let op = data.obank().get(indirect).filter(|op| op.is_indirect_creation())?;
    let v = data.vbank().get(op.get_out()?)?;
    let translate = data.get_arch().translate();
    let n = if v.get_size() == 2 && translate.get_register_name(v.get_space(), v.get_offset(), 2) == OUTPUT[EST] {
        EST
    } else {
        let last = v.get_offset() + v.get_size() as u64 - 1;
        let name = translate.get_register_name(v.get_space(), last, 1);
        OUTPUT[..EST].iter().position(|byte| *byte == name)?
    };
    let call = data.vbank().get(op.get_in(1)?).filter(|call| call.get_space().get_type() == spacetype::IPTR_IOP)?;
    Some((OpId::from(slotmap::KeyData::from_ffi(call.get_offset())), n))
}

/// The accumulator whose guard byte, and nothing else, `indirect` says a call left. What
/// reads that byte gets a value: from the callee, or from [`BEHIND_CALL`].
pub(crate) fn unknown_result_guard(data: &Funcdata, indirect: OpId) -> Option<usize> {
    let (call, n) = result_byte(data, indirect).filter(|_| data.get_arch().carmel_entry_word)?;
    let size = data.vbank().get(data.obank().get(indirect)?.get_out()?)?.get_size();
    let calls = matches!(data.obank().get(call)?.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND);
    (calls && size == result_size(n)).then_some(n)
}

/// Whether `op` stands for the byte above a result ([`BEHIND_CALL`]). It has to print as
/// the statement behind its call, and never inside a later expression.
pub(crate) fn is_behind_call(data: &Funcdata, op: OpId) -> bool {
    let userop = || {
        let o = data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_CALLOTHER)?;
        Some(data.vbank().get(o.get_in(0)?)?.get_offset())
    };
    userop().is_some_and(|id| data.get_arch().carmel_call_guards.iter().flatten().any(|guard| u64::from(*guard) == id))
}

/// Read the byte that `indirect` leaves unknown from [`BEHIND_CALL`], directly behind `call`.
fn ask(data: &mut Funcdata, indirect: OpId, call: OpId, n: usize) -> KunaResult<()> {
    let id = data.get_arch().carmel_call_guards[n];
    let old = data.obank().get(indirect).and_then(|op| op.get_out());
    let (Some(id), Some(old)) = (id, old) else { return Ok(()) };
    let Some(place) = data.vbank().get(old).map(|v| v.get_addr().clone()) else { return Ok(()) };
    let Some(at) = data.obank().get(call).map(|op| op.get_addr().clone()) else { return Ok(()) };
    let op = data.new_op(1, at);
    data.op_set_opcode_code(op, OpCode::CPUI_CALLOTHER);
    let id = data.new_constant(4, u64::from(id));
    data.op_set_input(op, id, 0)?;
    let new = data.new_varnode_out(result_size(n), &place, op)?;
    data.op_insert_after(op, call);
    data.total_replace(old, new)?;
    data.op_destroy(indirect);
    Ok(())
}

/// The bytes above a result that the code behind a call reads as the call left them,
/// each with the INDIRECT and the call. `skip` are operations that do not count.
fn left_by_calls(data: &Funcdata, skip: &BTreeSet<OpId>) -> Vec<(OpId, OpId, usize)> {
    let mut out = Vec::new();
    for indirect in data.obank().iter_alive() {
        let Some((call, n)) = result_byte(data, indirect) else { continue };
        let Some(vn) = data.obank().get(indirect).and_then(|op| op.get_out()) else { continue };
        // Joins alone read nothing.
        let mut seen = BTreeSet::from([vn]);
        let mut work = vec![vn];
        let mut read = false;
        while let Some(vn) = work.pop().filter(|_| !read) {
            for id in data.vbank().get(vn).into_iter().flat_map(|v| v.descend_iter()).filter(|id| !skip.contains(id)) {
                let Some(op) = data.obank().get(id).filter(|op| !op.is_dead()) else { continue };
                if !op.is_marker() || seen.len() > MAX_VALUES {
                    read = true;
                } else if let Some(next) = op.get_out().filter(|next| seen.insert(*next)) {
                    work.push(next);
                }
            }
        }
        if read {
            out.push((indirect, call, n));
        }
    }
    out
}

/// Record what the function at `entry` reads, and what it set for its callees.
pub fn record(arch: &mut Architecture, entry: &Address, fd: &Funcdata) {
    if !arch.archid.starts_with("Carmel:") {
        return;
    }
    let Some(own) = key(entry) else { return };
    let found = needed(fd, arch);
    let ledger = &mut arch.kuna_callguards;
    let needs = ledger.needs.entry(own).or_default();
    let before = *needs;
    for (all, new) in needs.iter_mut().zip(found) {
        *all |= new;
    }
    if *needs != before {
        ledger.changed.insert(own);
    }
    for (callee, set) in &fd.kuna_call_guards {
        ledger.callers.entry(*callee).or_default().insert(own);
        if ledger.needs.get(callee).copied().unwrap_or_default() != *set {
            ledger.changed.insert(*callee);
        }
    }
    ledger.set.insert(own, fd.kuna_call_guards.clone());
    record_results(ledger, own, fd);
}

fn callee(fd: &Funcdata, call: OpId) -> Option<Key> {
    fd.get_call_specs_index(call).and_then(|i| key(fd.get_call_specs(i).get_entry_address()))
}

fn record_results(ledger: &mut Ledger, own: Key, fd: &Funcdata) {
    let guards = &fd.kuna_result_guards;
    let given: Results = std::array::from_fn(|n| guards.asked[n] && !guards.unknown[n]);
    let before = ledger.gives(own);
    ledger.given.insert(own, (guards.asked, given));
    for n in (0..RESULT.len()).filter(|n| before[*n] && !given[*n]) {
        ledger.lost.entry(own).or_default()[n] = true;
    }
    if ledger.gives(own) != before {
        ledger.changed.insert(own);
    }
    for (callee, taken) in &guards.taken {
        if ledger.gives(*callee) != *taken {
            ledger.changed.insert(*callee);
        }
    }
    let mut missed = guards.missed.clone();
    for (_, call, n) in left_by_calls(fd, &BTreeSet::new()) {
        if let Some(callee) = callee(fd, call) {
            missed.entry(callee).or_default()[n] = true;
        }
    }
    for (callee, missed) in missed {
        let wanted = ledger.wanted.entry(callee).or_default();
        for n in (0..RESULT.len()).filter(|n| missed[*n]) {
            if !std::mem::replace(&mut wanted[n], true) {
                ledger.changed.insert(callee);
            }
        }
    }
    ledger.taken.insert(own, guards.taken.clone());
}

/// The functions to decompile again, because a function they call reads a byte
/// that they do not set, or because the byte above a result is read and not set, or set
/// and not read. Each is named once for each change of these. A byte that a function
/// sets can be lost once and then stays so.
pub fn due(arch: &mut Architecture) -> BTreeSet<Key> {
    let ledger = &mut arch.kuna_callguards;
    let mut out = BTreeSet::new();
    let changed = std::mem::take(&mut ledger.changed);
    for callee in &changed {
        let gives = ledger.gives(*callee);
        let lost = ledger.lost.get(callee).copied().unwrap_or_default();
        let wanted = ledger.wanted.get(callee).copied().unwrap_or_default();
        if let Some((asked, _)) = ledger.given.get_mut(callee) {
            if (0..RESULT.len()).any(|n| wanted[n] && !lost[n] && !asked[n]) {
                *asked = wanted;
                out.insert(*callee);
            }
        }
        for caller in ledger.callers.get(callee).into_iter().flatten() {
            let taken = ledger.taken.get_mut(caller).and_then(|callees| callees.get_mut(callee));
            if let Some(taken) = taken.filter(|taken| **taken != gives) {
                *taken = gives;
                out.insert(*caller);
            }
        }
    }
    let Ledger { needs, set, callers, .. } = ledger;
    for callee in changed {
        let now = needs.get(&callee).copied().unwrap_or_default();
        for caller in callers.get(&callee).into_iter().flatten() {
            if let Some(set) = set.get_mut(caller).and_then(|callees| callees.get_mut(&callee)).filter(|s| **s != now) {
                *set = now;
                out.insert(*caller);
            }
        }
    }
    out
}

/// Is the guard byte `vn` read only to set the variable of a callee? What stands beside
/// it in a wider value does not count.
pub(crate) fn only_passed_on(data: &Funcdata, vn: VarnodeId) -> bool {
    only_moved(data, vn, None)
}

fn only_moved(data: &Funcdata, vn: VarnodeId, skipped: Option<&BTreeSet<OpId>>) -> bool {
    use crate::p4_calls::kuna_valueparts::{moved, Moved, Part};
    let Some(size) = data.vbank().get(vn).map(|v| v.get_size()) else { return false };
    let start = Part { vn, at: 0, size };
    let mut seen = BTreeSet::from([start]);
    let mut work = vec![start];
    while let Some(part) = work.pop() {
        let Some(v) = data.vbank().get(part.vn) else { return false };
        for op in v.descend_iter() {
            if skipped.is_some_and(|skip| skip.contains(&op)) {
                continue;
            }
            let Some(op) = data.obank().get(op) else { return false };
            let Some((id, out)) = op.get_out().and_then(|id| Some((id, data.vbank().get(id)?))) else { return false };
            if op.code() == OpCode::CPUI_CAST && v.get_size() != out.get_size() {
                return false;
            }
            for slot in (0..op.num_input()).filter(|slot| op.get_in(*slot) == Some(part.vn)) {
                let next = match moved(data, op, slot, part, id, out.get_size()) {
                    Moved::To(next) => next,
                    Moved::Gone => continue,
                    Moved::Computed => return false,
                };
                if is_guard(data, id) {
                    if skipped.is_some() {
                        return false;
                    }
                    continue;
                }
                if skipped.is_some() && (out.is_persist() || out.is_addr_tied()) {
                    return false;
                }
                if !seen.insert(next) {
                    continue;
                }
                if seen.len() > MAX_VALUES {
                    return false;
                }
                work.push(next);
            }
        }
    }
    true
}

/// Whether the C has a value for `vn`: nothing it is computed from is what a call
/// left in a register that calls overwrite.
fn known(data: &Funcdata, vn: VarnodeId, status: Option<&mut BTreeSet<VarnodeId>>) -> bool {
    // The two dynamic condition tables alone can exceed the guard-byte
    // budget. Walk their shared graph only once across all EST outputs.
    let bounded = status.is_none();
    let mut local = BTreeSet::new();
    let seen = status.unwrap_or(&mut local);
    if !seen.insert(vn) {
        return true;
    }
    let mut work = vec![vn];
    while let Some(vn) = work.pop() {
        let Some(v) = data.vbank().get(vn) else { return false };
        if v.is_constant() || v.is_input() {
            continue;
        }
        let Some(id) = v.get_def() else { return false };
        let Some(op) = data.obank().get(id) else { return false };
        if bounded && seen.len() > MAX_VALUES {
            return false;
        }
        if op.is_indirect_creation() {
            // An indirect call has no body to revisit. Keep the consumer so
            // ask() materializes the byte immediately after the call.
            let Some((call, n)) = result_byte(data, id) else { return false };
            if v.get_size() != result_size(n) || data.get_arch().carmel_call_guards[n].is_none()
                || !data.obank().get(call).is_some_and(|op| op.code() == OpCode::CPUI_CALLIND)
            {
                return false;
            }
            continue;
        }
        if op.is_call() || op.code() == OpCode::CPUI_LOAD {
            continue;
        }
        let inputs = if op.code() == OpCode::CPUI_INDIRECT { 1 } else { op.num_input() };
        work.extend((0..inputs).filter_map(|slot| op.get_in(slot)).filter(|input| seen.insert(*input)));
    }
    true
}

/// Replace the assignment of a byte that is not known by a warning. The variable
/// would get the value of a local that has none. Where the code reads such a byte
/// behind a call, ask for it there and warn as well.
pub struct ActionCallGuards {
    base: ActionBase,
}

impl ActionCallGuards {
    pub fn boxed(group: impl Into<String>) -> Box<dyn Action> {
        Box::new(Self { base: ActionBase::new(ruleflags::rule_onceperfunc, "callguards", group) })
    }
}

impl Action for ActionCallGuards {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        grouplist
            .contains(self.get_group())
            .then(|| Box::new(ActionCallGuards { base: self.base.clone() }) as Box<dyn Action>)
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        use crate::database::DatabaseArch as _;
        let arch = std::rc::Rc::clone(data.get_arch());
        if !arch.carmel_entry_word {
            return 0;
        }
        let mut unknown: Vec<(OpId, Address, usize)> = Vec::new();
        let mut results: Vec<(OpId, Address, usize)> = Vec::new();
        let mut status = BTreeSet::new();
        for i in 0..data.bblocks_get_size() {
            for id in data.bb_ops(data.bblocks_get_block(i)) {
                let Some(op) = data.obank().get(id) else { continue };
                if op.is_marker() || op.is_call() {
                    continue;
                }
                let Some(out) = op.get_out().and_then(|vn| data.vbank().get(vn)) else { continue };
                let name = arch.translate().get_register_name(out.get_space(), out.get_offset(), out.get_size());
                let entry = STATE.iter().position(|state| *state == name);
                let result = RESULT.iter().position(|state| *state == name);
                let Some(n) = entry.or(result) else { continue };
                if result.is_some() {
                    results.push((id, op.get_addr().clone(), n));
                }
                if !(0..op.num_input()).filter_map(|slot| op.get_in(slot)).all(|vn| {
                    known(data, vn, (result == Some(EST)).then_some(&mut status))
                }) {
                    if entry.is_some() {
                        unknown.push((id, op.get_addr().clone(), n));
                    } else {
                        data.kuna_result_guards.unknown[n] = true;
                    }
                }
            }
        }
        let mut skip: BTreeSet<OpId> = unknown.iter().map(|(op, ..)| *op).collect();
        let lost = data.kuna_result_guards.unknown;
        for (op, at, n) in results.into_iter().filter(|(.., n)| lost[*n]) {
            data.op_mark_non_printing_pub(op);
            skip.insert(op);
            if n == EST {
                data.warning("resultEst is not set here: EST is not known", &at);
            } else {
                data.warning(&format!("{} is not set here: bits 39 to 32 of a{n} are not known", RESULT[n]), &at);
            }
            self.base.count += 1;
        }
        for (indirect, call, n) in left_by_calls(data, &skip) {
            // A loop phi may carry all 40 bits while every use extracts only the low long.
            // Give the discarded padding a defined value, not a read from the environment.
            if n != EST && unknown_result_guard(data, indirect).is_some() {
                if let Some(byte) = data.obank().get(indirect).and_then(|op| op.get_out()) {
                    if only_moved(data, byte, Some(&skip)) {
                        let zero = data.new_constant(1, 0);
                        if data.total_replace(byte, zero).is_ok() {
                            data.op_destroy(indirect);
                            self.base.count += 1;
                            continue;
                        }
                    }
                }
            }
            let Some(at) = data.obank().get(call).map(|op| op.get_addr().clone()) else { continue };
            if n == EST {
                data.warning(UNKNOWN_EST, &at);
            } else {
                data.warning(&format!("Bits 39 to 32 of a{n} are read after this call and not known"), &at);
            }
            if unknown_result_guard(data, indirect).is_some() {
                if let Some(callee) = callee(data, call) {
                    data.kuna_result_guards.missed.entry(callee).or_default()[n] = true;
                }
                if ask(data, indirect, call, n).is_ok() {
                    self.base.count += 1;
                }
            }
        }
        for (op, at, n) in unknown {
            // What the call may read still refers to the assignment.
            data.op_mark_non_printing_pub(op);
            data.warning(
                &format!("{INCOMPLETE}. {} is not set for this call: bits 39 to 32 of a{n} are not known.", STATE[n]),
                &at,
            );
            self.base.count += 1;
        }
        0
    }
}

/// Merging puts copies of what a call changed, `v3 = lc;`, directly behind the call. Move
/// [`BEHIND_CALL`] ahead of them again.
pub struct ActionPlaceCallGuards {
    base: ActionBase,
}

impl ActionPlaceCallGuards {
    pub fn boxed(group: impl Into<String>) -> Box<dyn Action> {
        Box::new(Self { base: ActionBase::new(ruleflags::rule_onceperfunc, "placecallguards", group) })
    }
}

impl Action for ActionPlaceCallGuards {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        grouplist
            .contains(self.get_group())
            .then(|| Box::new(ActionPlaceCallGuards { base: self.base.clone() }) as Box<dyn Action>)
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().carmel_entry_word {
            return 0;
        }
        let high = |data: &Funcdata, vn: Option<VarnodeId>| vn.and_then(|vn| data.vbank().get(vn)?.get_high());
        let mut moves = Vec::new();
        for i in 0..data.bblocks_get_size() {
            let mut behind = None;
            let mut copies: Vec<OpId> = Vec::new();
            for id in data.bb_ops(data.bblocks_get_block(i)) {
                let Some(op) = data.obank().get(id) else { continue };
                if is_behind_call(data, id) {
                    let own = high(data, op.get_out());
                    let apart = |copy: &OpId| {
                        data.obank().get(*copy).is_some_and(|op| own.is_some() && high(data, op.get_out()) != own && high(data, op.get_in(0)) != own)
                    };
                    if let Some(after) = behind.filter(|_| !copies.is_empty() && copies.iter().all(apart)) {
                        moves.push((id, after));
                    }
                    if copies.is_empty() || moves.last().is_some_and(|(moved, _)| *moved == id) {
                        behind = Some(id);
                    }
                } else if matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
                    behind = Some(id);
                    copies.clear();
                } else if op.code() == OpCode::CPUI_COPY {
                    copies.push(id);
                } else if !op.is_marker() {
                    behind = None;
                }
            }
        }
        for (op, after) in moves {
            data.op_uninsert(op);
            data.op_insert_after(op, after);
            self.base.count += 1;
        }
        0
    }
}

#[cfg(test)]
mod tests;
