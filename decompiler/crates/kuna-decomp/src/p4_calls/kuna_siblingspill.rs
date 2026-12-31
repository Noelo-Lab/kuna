//! (kuna `spillargtrial sibling`) A call through a pointer keeps the argument
//! its caller also spills, when every other call through that pointer passes it.
//!
//! # The gap
//!
//! zlib's `inflateBack` calls its input callback at fifteen places,
//! `in(in_desc, &next)`. gcc -O2 keeps `&next` in `rsi` through three of the
//! loops, so it saves the register around the call there:
//!
//! ```text
//!   lea  rsi,[rsp+0x90]           ; &next
//! loop:
//!   mov  [rsp+0x88],rsi           ; saved, since the callee may clobber it
//!   mov  rdi,r12
//!   call rax                      ; in(in_desc, &next)
//!   mov  rsi,[rsp+0x88]           ; restored
//!   jmp  loop
//! ```
//!
//! `Funcdata::onlyOpUse` (`funcdata_varnode.cc:1851`) refuses a trial whose
//! value is also stored, so those three print `in(in_desc)`.
//!
//! The store alone cannot settle it. A value the callee does not take, kept in a
//! caller-saved register across the call, is saved and restored by the same
//! instructions, which is why `spillargtrial reload` is not the default. What
//! settles it is that the other calls through the same pointer pass that
//! register: a pointer has one prototype.
//!
//! # The rule
//!
//! [`note`] marks a register trial of a `CALLIND` that upstream refuses and
//! that passes once a store of the value itself into the caller's frame no
//! longer counts. [`capture`] keeps the marked trials of a call whose list came
//! out short. At the end of the pass, when every list is final,
//! [`extend_pending`] adds them when:
//!
//! * the calls through the same pointer agree on one register list. A call that
//!   recovered less than the longest list disagrees with it, unless it has a
//!   marked trial of its own and its list is the leading run. A variadic
//!   callback, or one of these lists being wrong, shows as a disagreement;
//! * this call's own list is the leading run of that list; and
//! * every register it is missing is one of the marked trials.
//!
//! Two calls go through the same pointer when following copies, the guards calls
//! leave on a value, and merges leads both back to one value ([`source`]). Two
//! loads through one address do not qualify: the memory can hold a different
//! function each time. Neither does a pointer in read-only memory: a program
//! built with Control Flow Guard makes all its indirect calls through one, whose
//! function jumps to the real target in `rax`, so the calls share no prototype.

use std::collections::HashSet;

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_spillargtrial::LEVEL_SIBLING;

/// The most values [`source`] follows a call target through.
const MAX_VALUES: usize = 4096;

/// A call through a pointer that finalized without a trial [`note`] marked.
pub struct PendingSpill {
    op: OpId,
    recovered: Vec<(Address, int4)>,
    spilled: Vec<(Address, int4, VarnodeId)>,
}

/// Is `op` a live call through a pointer?
fn through_pointer(data: &Funcdata, op: OpId) -> bool {
    data.obank().get(op).is_some_and(|o| !o.is_dead() && o.code() == OpCode::CPUI_CALLIND)
}

/// Mark the refused register trial `i` of call spec `idx` when only a store of
/// its value into the caller's frame refused it.
pub(crate) fn note(data: &mut Funcdata, idx: int4, i: int4, vn: VarnodeId, maxlevel: int4) {
    let op = data.get_call_specs(idx).get_op();
    if data.get_arch().spill_arg_trial < LEVEL_SIBLING || !through_pointer(data, op) {
        return;
    }
    let mut trial = data.get_call_specs(idx).active_input().get_trial(i).clone();
    data.kuna_set_spill_scoring(true);
    let only = data.ancestor_op_use(maxlevel, vn, op, &mut trial, 0, 0);
    data.kuna_set_spill_scoring(false);
    if only {
        data.get_call_specs_mut(idx).get_active_input().get_trial_mut(i).set_spilled();
    }
}

/// Keep the marked trials of a call about to be written without them.
pub(crate) fn capture(fc: &FuncCallSpecs, data: &Funcdata) -> Option<PendingSpill> {
    let op = fc.get_op();
    if fc.is_input_locked() || !through_pointer(data, op) {
        return None;
    }
    let active = fc.active_input();
    let (mut recovered, mut spilled) = (Vec::new(), Vec::new());
    for i in 0..active.get_num_trials() {
        let t = active.get_trial(i);
        let place = (t.get_address().clone(), t.get_size());
        if t.is_used() {
            recovered.push(place);
        } else if t.is_spilled() && !t.is_definitely_not_used() {
            let vn = data.obank().get(op).and_then(|o| o.get_in(t.get_slot()))?;
            if data.vbank().get(vn).map(|v| v.get_size()) == Some(place.1) {
                spilled.push((place.0, place.1, vn));
            }
        }
    }
    (!spilled.is_empty()).then_some(PendingSpill { op, recovered, spilled })
}

/// The one value `vn` holds once copies, call guards and merges are followed
/// back, or `None` when it can hold two or is in read-only memory.
fn source(data: &Funcdata, vn: VarnodeId) -> Option<VarnodeId> {
    let mut found = None;
    let mut seen = HashSet::from([vn]);
    let mut open = vec![vn];
    while let Some(vn) = open.pop() {
        let def = data.vbank().get(vn)?.get_def().and_then(|d| data.obank().get(d));
        let inputs = match def.map(|o| (o, o.code())) {
            Some((_, OpCode::CPUI_COPY)) => 1,
            Some((o, OpCode::CPUI_INDIRECT)) if !o.is_indirect_creation() => 1,
            Some((o, OpCode::CPUI_MULTIEQUAL)) => o.num_input(),
            _ => {
                if found.is_some_and(|f| f != vn) || data.vbank().get(vn)?.is_read_only() {
                    return None;
                }
                found = Some(vn);
                continue;
            }
        };
        for k in 0..inputs {
            let input = def?.get_in(k)?;
            if seen.insert(input) {
                open.push(input);
            }
        }
        if seen.len() > MAX_VALUES {
            return None;
        }
    }
    found
}

/// The register list the calls `through` one pointer agree on: the longest one,
/// when every other call recovered the same list or is one of `pending` and
/// recovered its leading run.
fn agreed_list(data: &Funcdata, through: &[OpId], pending: &[PendingSpill]) -> Option<Vec<(Address, int4)>> {
    let mut lists = Vec::new();
    for &op in through {
        let fc = data.get_call_specs(data.get_call_specs_index(op)?);
        if fc.is_input_active() {
            return None;
        }
        lists.push((op, fc.final_input_storage()));
    }
    let longest = lists.iter().map(|(_, l)| *l).max_by_key(|l| l.len())?;
    let in_register = |a: &Address| a.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR);
    let agree = lists
        .iter()
        .all(|(op, l)| *l == longest || (longest.starts_with(l) && pending.iter().any(|p| p.op == *op)));
    (agree && longest.iter().all(|(a, _)| in_register(a))).then(|| longest.to_vec())
}

/// Add the marked trials the other calls through the same pointer pass.
pub(crate) fn extend_pending(data: &mut Funcdata, pending: &[PendingSpill]) {
    if pending.is_empty() {
        return;
    }
    let targets: Vec<(OpId, Option<VarnodeId>)> = (0..data.num_calls())
        .map(|j| data.get_call_specs(j).get_op())
        .filter(|&op| through_pointer(data, op))
        .map(|op| (op, data.obank().get(op).and_then(|o| o.get_in(0)).and_then(|t| source(data, t))))
        .collect();
    for p in pending {
        extend_one(data, p, pending, &targets);
    }
}

fn extend_one(
    data: &mut Funcdata,
    p: &PendingSpill,
    pending: &[PendingSpill],
    targets: &[(OpId, Option<VarnodeId>)],
) -> Option<()> {
    let target = targets.iter().find(|(op, _)| *op == p.op)?.1?;
    let through: Vec<OpId> = targets.iter().filter(|(_, t)| *t == Some(target)).map(|(op, _)| *op).collect();
    let list = agreed_list(data, &through, pending)?;
    let keep = p.recovered.len();
    let o = data.obank().get(p.op)?;
    if o.num_input() as usize != keep + 1 || list.len() <= keep || list[..keep] != p.recovered[..] {
        return None;
    }
    let mut inputs = (0..o.num_input()).map(|k| o.get_in(k)).collect::<Option<Vec<_>>>()?;
    for (addr, size) in &list[keep..] {
        let &(_, _, vn) = p.spilled.iter().find(|(a, s, _)| a == addr && s == size)?;
        data.vbank().get(vn)?;
        inputs.push(vn);
    }
    let idx = data.get_call_specs_index(p.op)?;
    data.op_set_all_input(p.op, &inputs).ok()?;
    data.get_call_specs_mut(idx).set_final_input_storage(list);
    Some(())
}
