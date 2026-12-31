//! (kuna) A pointer result that every path writes for nothing but the return (P4).
//!
//! `Funcdata::ancestor_op_use` spends one of its `trim_recurse_max` levels on each
//! merge above a RETURN. Where a register is written through a pipeline, the
//! instructions after the write each add merges and store guards of their own, so
//! an epilogue of a few pops uses up the levels before the walk reaches
//! `r0 = p`, and the function is recovered `void`.
//!
//! [`score`] looks at the same uses without that bound, and asks for more. The
//! trial has to be the model's DATA pointer result, no other trial may hold a
//! result, and at every live RETURN each value that arrives must be written by
//! an instruction of the function and be used only on its way there. Nothing
//! needs such a write unless the function returns it. That is an inference: a
//! compiler that keeps dead writes can defeat it, so `option passthrough off`
//! turns it off with the other undeclared results.
//!
//! A step of the register's own old value (`*r0++`) and a value loaded from the
//! frame (an epilogue `pop`) do not count, nor does what a call leaves there. A
//! call of the function itself returns whatever its other paths do. A store that
//! may reach the register refuses the trial.

use std::collections::BTreeSet;

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::fspec::{effect_type, ParamActive};
use crate::funcdata::Funcdata;
use crate::varnode::Varnode;

/// How many Varnodes one walk may visit before it gives up.
const MAX_VISIT: usize = 8192;

/// Levels for the walk that looks for another result.
const RIVAL_LEVELS: int4 = 32;

/// Mark the pointer result trial active when it is the only result the function
/// shows and [`written_for_return`] holds. Runs after the ordinary scoring.
pub fn score(data: &mut Funcdata, active: &mut ParamActive, return_ops: &[OpId]) {
    // Without a pipeline the level bound is upstream's business.
    if !data.get_arch().private_registers
        || !data.get_arch().pass_through
        || !data.kuna_forced_return().is_empty()
        || data.kuna_float_return_withdrawn()
        || (0..active.get_num_trials()).any(|i| active.get_trial(i).is_active())
    {
        return;
    }
    let live: Vec<OpId> = return_ops
        .iter()
        .copied()
        .filter(|&r| {
            data.obank().get(r).is_some_and(|o| !o.is_dead() && o.get_halt_type() == 0)
                && !crate::kuna_bejoin::never_reached(data, r)
        })
        .collect();
    let Some(i) = (0..active.get_num_trials()).find(|&i| {
        let t = active.get_trial(i);
        let proto = data.get_func_proto();
        proto.has_model()
            && crate::p4_calls::kuna_pointerslots::is_pointer_result(proto.model(), t.get_address(), t.get_size())
    }) else {
        return;
    };
    if written_for_return(data, active, i, &live) && !rival(data, active, i, &live) {
        active.get_trial_mut(i).mark_active();
    }
}

/// Does every value that reaches trial `i` at a RETURN of `live` come from an
/// independent write used only there, or from a call of the function itself?
fn written_for_return(data: &mut Funcdata, active: &ParamActive, i: int4, live: &[OpId]) -> bool {
    let trial = active.get_trial(i);
    let mut written = BTreeSet::new();
    for &r in live {
        let Some(vn) = data.obank().get(r).and_then(|o| o.get_in(trial.get_slot())) else { return false };
        let Some(writes) = writes(data, vn, trial.get_address(), trial.get_size()) else { return false };
        for w in writes {
            if !independent(data, w, trial.get_address(), trial.get_size()) || !data.only_op_use(w, r, trial, 0) {
                return false;
            }
            written.insert(w);
        }
    }
    !written.is_empty()
}

/// May another trial than `i` hold the result? The ordinary walk, with more levels.
fn rival(data: &mut Funcdata, active: &ParamActive, i: int4, live: &[OpId]) -> bool {
    (0..active.get_num_trials()).filter(|&j| j != i).any(|j| {
        let mut trial = active.get_trial(j).clone();
        live.iter().any(|&r| {
            data.obank()
                .get(r)
                .and_then(|o| o.get_in(trial.get_slot()))
                .is_some_and(|vn| data.ancestor_op_use(RIVAL_LEVELS, vn, r, &mut trial, 0, 0))
        })
    })
}

/// The writes of `[addr, addr+size)` that reach `vn`, or `None` when something
/// else may: the value at entry, a piece, a call, or a store at an unknown address.
fn writes(data: &Funcdata, vn: VarnodeId, addr: &Address, size: int4) -> Option<Vec<VarnodeId>> {
    let here = |v: VarnodeId| data.vbank().get(v).is_some_and(|n| n.get_addr() == addr && n.get_size() == size);
    let (mut work, mut seen, mut found) = (vec![vn], BTreeSet::new(), Vec::new());
    while let Some(v) = work.pop() {
        if !seen.insert(v) {
            continue;
        }
        if seen.len() > MAX_VISIT || !here(v) {
            return None;
        }
        let def = data.vbank().get(v)?.get_def().and_then(|d| data.obank().get(d))?;
        match def.code() {
            OpCode::CPUI_MULTIEQUAL => work.extend((0..def.num_input()).filter_map(|k| def.get_in(k))),
            OpCode::CPUI_INDIRECT => {
                let by = def.get_in(1).and_then(|x| data.vbank().get(x))?;
                let by = crate::funcdata_varnode::op_iop_decode(by.get_offset());
                if def.is_indirect_creation() {
                    if !calls_itself(data, by) {
                        return None;
                    }
                } else if store_misses(data, by, addr, size) {
                    work.push(def.get_in(0)?);
                } else {
                    return None;
                }
            }
            OpCode::CPUI_CALL if calls_itself(data, data.vbank().get(v)?.get_def()?) => {}
            OpCode::CPUI_CALL
            | OpCode::CPUI_CALLIND
            | OpCode::CPUI_CALLOTHER
            | OpCode::CPUI_PIECE
            | OpCode::CPUI_SUBPIECE => return None,
            OpCode::CPUI_COPY if def.get_in(0).is_some_and(here) => work.push(def.get_in(0)?),
            _ => found.push(v),
        }
    }
    Some(found)
}

fn calls_itself(data: &Funcdata, call: OpId) -> bool {
    data.obank().get(call).is_some_and(|o| o.code() == OpCode::CPUI_CALL)
        && data
            .get_call_specs_index(call)
            .is_some_and(|k| data.get_call_specs(k).get_entry_address() == data.get_address())
}

/// Is `op` a STORE that cannot write `[addr, addr+size)`: one into another space,
/// or at a known address beside it?
pub(crate) fn store_misses(data: &Funcdata, op: OpId, addr: &Address, size: int4) -> bool {
    let Some(o) = data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_STORE) else { return false };
    let node = |k: int4| o.get_in(k).and_then(|v| data.vbank().get(v));
    let (Some(space), Some(value), Some(own)) = (node(0), node(2), addr.get_space()) else { return false };
    if !space.is_constant() {
        return false;
    }
    if space.get_offset() != own.get_index() as u64 {
        return true;
    }
    let at = o.get_in(1).and_then(|p| constant(data, p));
    let clear = |lo: u64, n: int4, other: u64| other.checked_sub(lo).is_some_and(|d| d >= n as u64);
    at.is_some_and(|at| clear(at, value.get_size(), addr.get_offset()) || clear(addr.get_offset(), size, at))
}

/// The address `vn` holds: a constant, or the sum of two.
fn constant(data: &Funcdata, vn: VarnodeId) -> Option<u64> {
    let known = |v: VarnodeId| data.vbank().get(v).filter(|n| n.is_constant()).map(|n| n.get_offset());
    known(vn).or_else(|| {
        let node = data.vbank().get(vn)?;
        let def = data.obank().get(node.get_def()?).filter(|o| o.code() == OpCode::CPUI_INT_ADD)?;
        let sum = known(def.get_in(0)?)?.wrapping_add(known(def.get_in(1)?)?);
        Some(sum & kuna_base::address::calc_mask(node.get_size()))
    })
}

/// Is the value `write` puts in `[addr, addr+size)` neither made from what the
/// register held before, nor loaded from the frame, nor left by a call?
///
/// The walk ends at each register the calling convention names. `r0 = a5` is a
/// write of its own even where `a5` holds the argument that arrived in `r0`.
/// The pipeline's own registers are not named, so it looks through them.
fn independent(data: &Funcdata, write: VarnodeId, addr: &Address, size: int4) -> bool {
    let inputs = |v: VarnodeId| {
        let def = data.vbank().get(v).and_then(|n| n.get_def()).and_then(|d| data.obank().get(d));
        def.map(|o| (0..o.num_input()).filter_map(|k| o.get_in(k)).collect::<Vec<_>>()).unwrap_or_default()
    };
    let mut seen = BTreeSet::new();
    let mut work = vec![write];
    while let Some(v) = work.pop() {
        if !seen.insert(v) {
            continue;
        }
        let Some(node) = data.vbank().get(v).filter(|_| seen.len() <= MAX_VISIT) else { return false };
        if node.is_constant() {
            continue;
        }
        if v != write {
            if node.get_space().get_type() == spacetype::IPTR_SPACEBASE
                || node.overlap_range(addr, size) >= 0
                || addr.overlap(0, node.get_addr(), node.get_size()) >= 0
            {
                return false;
            }
            if node.is_persist() || named(data, node) {
                continue;
            }
        }
        let Some(def) = node.get_def().and_then(|d| data.obank().get(d)) else { return false };
        match def.code() {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER => return false,
            OpCode::CPUI_INDIRECT if def.is_indirect_creation() => return false,
            OpCode::CPUI_INDIRECT => work.extend(def.get_in(0)),
            OpCode::CPUI_LOAD => {
                let Some(pointer) = def.get_in(1) else { return false };
                let own = def.get_in(0).and_then(|s| data.vbank().get(s)).map(|s| s.get_offset())
                    == addr.get_space().map(|s| s.get_index() as u64);
                if (own && constant(data, pointer).is_none()) || in_frame(data, pointer, &inputs) {
                    return false;
                }
            }
            _ => work.extend(inputs(v)),
        }
    }
    true
}

/// Is `pointer` computed from the stack pointer?
fn in_frame(data: &Funcdata, pointer: VarnodeId, inputs: &impl Fn(VarnodeId) -> Vec<VarnodeId>) -> bool {
    let (mut work, mut seen) = (vec![pointer], BTreeSet::new());
    while let Some(v) = work.pop() {
        if !seen.insert(v) {
            continue;
        }
        if seen.len() > MAX_VISIT || crate::p4_calls::kuna_epiloguepop::is_stack_pointer(data, v) {
            return true;
        }
        let Some(node) = data.vbank().get(v) else { return true };
        if !node.is_constant() && !named(data, node) {
            work.extend(inputs(v));
        }
    }
    false
}

/// Is `node` in a register whose fate across a call the convention states? A
/// temporary, which `has_effect` calls unaffected, is not.
fn named(data: &Funcdata, node: &Varnode) -> bool {
    node.get_space().get_type() != spacetype::IPTR_INTERNAL
        && matches!(
            data.get_func_proto().has_effect(node.get_addr(), node.get_size()),
            effect_type::UNAFFECTED | effect_type::KILLEDBYCALL
        )
}
