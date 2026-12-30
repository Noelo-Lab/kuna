//! (kuna) A direct access at a known stack offset aliases only the bytes it
//! touches.
//!
//! `checkInputTrialUse` drops a stack trial when the frame's alias boundary
//! (`AliasChecker::hasLocalAlias`) reaches it: some pointer formed from the
//! stack pointer sits at or below the slot, so anything above it may be
//! reached. A `LOAD`/`STORE` through such a pointer counts until heritage turns
//! it into a stack variable, and a pointer whose offset only becomes known late
//! — a stack pointer restored from the frame slot it was saved in, after an
//! `alloca` — is still one when call inputs are scored. The call after the
//! restore stores its own argument through it, below the earlier calls'
//! arguments, and those were dropped (`reg(1)` printed for `reg(1, n)`).
//!
//! A pointer that is the stack-pointer input plus constants, through copies
//! and frame slots only, and that is used solely as the address of `LOAD`s and
//! `STORE`s, touches exactly `[offset, offset + size)`. Such a pointer aliases a
//! trial only when those bytes overlap it; every other pointer keeps the
//! upstream boundary. Always on.
//!
//! A gathered value that is no frame address touches no byte: the stack
//! pointer where the function only subtracts it, and a sum in which the stack
//! pointer cancels out ([`frame_address`]). Term collection writes an inline
//! `strlen`'s `end - (start + 1)` as `end + sp * -1 - c`, and the gather takes
//! `sp` for a pointer at its own offset because of the `INT_MULT`, and the
//! character read at `sp' + (end + sp * -1 - c)` for one at `sp'`'s offset
//! minus `c`. Where `sp` is the stack pointer at a push before a call whose
//! declared pop was folded in as an `INT_ADD`
//! ([`crate::p4_calls::kuna_declaredpop`]), both land on the outgoing argument
//! slots, and the arguments pushed there for earlier calls were refused.

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::varmap::{AddBase, AliasChecker};
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

/// How many definitions [`fixed_offset`] follows back to the stack pointer.
const MAX_STEPS: usize = 16;

/// How many definitions [`stack_terms`] reads below a gathered value.
const MAX_DEPTH: usize = 8;

/// Does a gathered pointer reach the trial at `[offset, offset + size)`?
/// Call after `has_local_alias` answered `true` for it.
pub fn aliases(data: &Funcdata, aliascheck: &mut AliasChecker, offset: uintb, size: int4) -> bool {
    let (boundary, direct) = aliascheck.split_direct(|base: &AddBase| reached_bytes(data, base.base));
    let end = offset as u128 + size.max(1) as u128;
    offset >= *boundary
        || direct.iter().any(|&(start, bytes)| {
            bytes > 0 && (start as u128) < end && (offset as u128) < start as u128 + bytes as u128
        })
}

/// `vn` stopped or started being a call input: redraw the cached split if
/// that changed whether it is direct.
pub fn refresh(data: &Funcdata, aliascheck: &mut AliasChecker, vn: VarnodeId) {
    aliascheck.refresh_split_for(vn, || reached_bytes(data, vn));
}

/// The bytes a gathered value reaches from its offset when that is known:
/// none when it is no frame address ([`frame_address`]), else
/// [`direct_bytes`].
fn reached_bytes(data: &Funcdata, vn: VarnodeId) -> Option<uintb> {
    if !frame_address(data, vn) {
        return Some(0);
    }
    direct_bytes(data, vn)
}

/// Can `vn` be an address in the frame? Not when the stack-pointer input
/// cancels out of the sum it is ([`stack_terms`] is 0), nor when it is the
/// stack pointer once and every use either adds to it, which the gather
/// follows, or subtracts it. A value the sum reads through any other
/// operation counts as no stack pointer, because the gather already took a
/// stack pointer that reached it as a pointer where it entered that
/// operation.
fn frame_address(data: &Funcdata, vn: VarnodeId) -> bool {
    match stack_terms(data, vn, MAX_DEPTH) {
        Some(0) => false,
        Some(1) => !only_subtracted(data, vn),
        _ => true,
    }
}

/// How many times `vn` adds the stack-pointer input, through copies, sums,
/// differences and products by a constant; `None` past [`MAX_DEPTH`].
fn stack_terms(data: &Funcdata, vn: VarnodeId, depth: usize) -> Option<i64> {
    let node = data.vbank().get(vn)?;
    if node.is_constant() {
        return Some(0);
    }
    if node.is_input() {
        return Some(i64::from(stack_pointer_input(data, vn)));
    }
    let Some(op) = node.get_def().and_then(|id| data.obank().get(id)) else { return Some(0) };
    let linear = matches!(
        op.code(),
        OpCode::CPUI_COPY
            | OpCode::CPUI_INT_ADD
            | OpCode::CPUI_PTRSUB
            | OpCode::CPUI_INT_SUB
            | OpCode::CPUI_INT_2COMP
            | OpCode::CPUI_INT_MULT
            | OpCode::CPUI_PTRADD
    );
    if !linear {
        return Some(0);
    }
    let depth = depth.checked_sub(1)?;
    let term = |slot: int4| op.get_in(slot).map_or(Some(0), |v| stack_terms(data, v, depth));
    let factor = |slot: int4| op.get_in(slot).and_then(|v| signed_constant(data, v));
    match op.code() {
        OpCode::CPUI_COPY => term(0),
        OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => term(0)?.checked_add(term(1)?),
        OpCode::CPUI_INT_SUB => term(0)?.checked_sub(term(1)?),
        OpCode::CPUI_INT_2COMP => term(0)?.checked_neg(),
        OpCode::CPUI_PTRADD => term(0)?.checked_add(term(1)?.checked_mul(factor(2)?)?),
        _ => match (factor(0), factor(1)) {
            (_, Some(c)) => term(0)?.checked_mul(c),
            (Some(c), None) => term(1)?.checked_mul(c),
            (None, None) => (term(0)? == 0 && term(1)? == 0).then_some(0),
        },
    }
}

/// Is every use of `vn` one the gather follows as a sum, or a subtraction of
/// it (`INT_SUB` as the subtrahend, `INT_2COMP`, a product by -1), with at
/// least one subtraction?
fn only_subtracted(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(node) = data.vbank().get(vn) else { return false };
    let mut subtracted = false;
    for id in node.descend_iter() {
        let Some(op) = data.obank().get(id) else { return false };
        let negates = match op.code() {
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => false,
            OpCode::CPUI_PTRADD if op.get_in(0) == Some(vn) && op.get_in(1) != Some(vn) => false,
            OpCode::CPUI_INT_SUB if op.get_in(0) == Some(vn) && op.get_in(1) != Some(vn) => false,
            OpCode::CPUI_INT_SUB if op.get_in(1) == Some(vn) && op.get_in(0) != Some(vn) => true,
            OpCode::CPUI_INT_2COMP => true,
            OpCode::CPUI_INT_MULT => {
                let other = if op.get_in(0) == Some(vn) { op.get_in(1) } else { op.get_in(0) };
                if other == Some(vn) || other.and_then(|v| signed_constant(data, v)) != Some(-1) {
                    return false;
                }
                true
            }
            _ => return false,
        };
        subtracted |= negates;
    }
    subtracted
}

/// The value of constant `vn`, sign-extended from its size.
fn signed_constant(data: &Funcdata, vn: VarnodeId) -> Option<i64> {
    let node = data.vbank().get(vn).filter(|v| v.is_constant())?;
    let bits = 8 * node.get_size().clamp(1, 8) as u32;
    let shift = 64 - bits;
    Some(((node.get_offset() << shift) as i64) >> shift)
}

/// Is input `vn` the stack pointer the frame is addressed from?
fn stack_pointer_input(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(node) = data.vbank().get(vn).filter(|v| v.is_input()) else { return false };
    node.get_space().get_type() == kuna_base::space::spacetype::IPTR_PROCESSOR
        && data.get_arch().manage().get_stack_space().is_some_and(|stack| {
            stack.get_spacebase(0).is_ok_and(|sp| sp.offset == node.get_offset() && sp.size as int4 == node.get_size())
        })
}

/// The inputs of call `op`, taken before its argument list is rewritten and
/// handed to [`refresh_rewritten`] after.
pub fn call_inputs(data: &Funcdata, op: OpId) -> Vec<VarnodeId> {
    data.obank().get(op).map(|o| (0..o.num_input()).filter_map(|i| o.get_in(i)).collect()).unwrap_or_default()
}

/// [`refresh`] every input the rewrite of call `op` from `before` dropped or added.
pub fn refresh_rewritten(data: &Funcdata, aliascheck: &mut AliasChecker, op: OpId, before: &[VarnodeId]) {
    let after = call_inputs(data, op);
    for &vn in before.iter().filter(|v| !after.contains(v)).chain(after.iter().filter(|v| !before.contains(v))) {
        refresh(data, aliascheck, vn);
    }
}

/// The widest access through `vn` when it is only ever the address of a
/// `LOAD`/`STORE` and a fixed offset from the stack pointer.
fn direct_bytes(data: &Funcdata, vn: VarnodeId) -> Option<uintb> {
    let mut widest = 0;
    for id in data.vbank().get(vn)?.descend_iter() {
        let op = data.obank().get(id)?;
        let accessed = match op.code() {
            OpCode::CPUI_LOAD if op.get_in(1) == Some(vn) => op.get_out()?,
            OpCode::CPUI_STORE if op.get_in(1) == Some(vn) && op.get_in(2) != Some(vn) => op.get_in(2)?,
            _ => return None,
        };
        widest = widest.max(data.vbank().get(accessed)?.get_size().max(0) as uintb);
    }
    (widest > 0 && fixed_offset(data, vn)).then_some(widest)
}

/// Is `vn` the stack-pointer input plus constants, through copies only?
fn fixed_offset(data: &Funcdata, mut vn: VarnodeId) -> bool {
    for _ in 0..MAX_STEPS {
        let Some(node) = data.vbank().get(vn) else { return false };
        if node.is_input() {
            return stack_pointer_input(data, vn);
        }
        let Some(op) = node.get_def().and_then(|id| data.obank().get(id)) else { return false };
        let constant = |slot| op.get_in(slot).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_constant());
        let next = match op.code() {
            OpCode::CPUI_COPY => op.get_in(0),
            OpCode::CPUI_INT_ADD if constant(1) => op.get_in(0),
            OpCode::CPUI_INT_ADD if constant(0) => op.get_in(1),
            OpCode::CPUI_INT_SUB if constant(1) => op.get_in(0),
            _ => None,
        };
        let Some(next) = next else { return false };
        vn = next;
    }
    false
}

#[cfg(test)]
#[path = "kuna_directalias/tests.rs"]
mod tests;
