//! (kuna) A variadic call's stack slot past its named parameters is an
//! argument only when the caller wrote it for this call.
//!
//! GCC writes a call's outgoing arguments at fixed offsets from the stack
//! pointer and leaves them there after the call. A later call to a variadic
//! callee is offered a trial for every slot above its named parameters, and a
//! slot an earlier call's argument still holds passes ancestor realism: lua's
//! `luaO_pushfstring(L,"%s near %s",msg,tok)` after
//! `luaO_pushfstring(L,"%s:%d: %s",buff,line,msg)` reads the earlier call's
//! fifth argument as its own. Whether that slot lines up depends only on the
//! pops of the calls between, so it appears as soon as they are right.
//!
//! The trial is not an argument when, on some path back from the call, its
//! value is an earlier call's own argument: it reaches the call through that
//! call's INDIRECT, and the earlier call owns the slot. A call with a locked
//! prototype owns its named stack parameters, and a variadic one also owns a
//! slot past them that the caller wrote for it (the value entering its INDIRECT
//! is a write, not another call's INDIRECT). A call without a locked prototype
//! owns nothing here. The walk follows a slot through the wider stack ranges
//! heritage joins it into (SUBPIECE and PIECE), so a slot that is half of an
//! earlier call's `double` is read at its own offset.
//!
//! Slots line up only where the stack pointer is known after every call, so
//! the rule applies only in a function whose every call has an exact pop
//! ([`crate::p4_calls::kuna_calleeprotostack::every_pop_exact`]). Elsewhere a
//! guessed pop shifts one path's slots against another's, and a slot the
//! caller wrote would read as an earlier call's.

use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// How many Varnodes the walk visits before keeping the trial.
const MAX_NODES: u32 = 256;

/// `value` as a signed offset in `space`.
pub(crate) fn signed(space: &kuna_base::space::AddrSpace, value: u64) -> i64 {
    let bits = (space.get_addr_size() as u32 * 8).min(64);
    if bits >= 64 {
        return value as i64;
    }
    let mask = (1u64 << bits) - 1;
    let v = value & mask;
    if v & (1u64 << (bits - 1)) != 0 { (v | !mask) as i64 } else { v as i64 }
}

/// The callee-relative end of `fc`'s named stack parameters.
pub(crate) fn named_end(data: &Funcdata, fc: &crate::fspec::FuncCallSpecs) -> Option<i64> {
    let stack = data.get_arch().manage().get_stack_space().cloned()?;
    Some(
        crate::p4_calls::kuna_slotargs::stack_params(&stack, fc.proto())
            .into_iter()
            .map(|(off, size)| off + size as i64)
            .fold(0, i64::max),
    )
}

/// Is the stack trial at callee-relative `start` of call spec `idx` past the
/// named parameters of a locked variadic prototype?
pub fn is_tail_trial(data: &Funcdata, idx: int4, start: i64) -> bool {
    let fc = data.get_call_specs(idx);
    fc.is_dotdotdot() && fc.proto().is_input_locked() && named_end(data, fc).is_some_and(|end| start >= end)
}

/// The stack offset and size of `vn`, when it is a little-endian stack Varnode.
fn stack_offset(data: &Funcdata, vn: VarnodeId) -> Option<(i64, int4)> {
    let v = data.vbank().get(vn)?;
    let space = v.get_space();
    (space.get_type() == spacetype::IPTR_SPACEBASE && !space.is_big_endian())
        .then(|| (signed(space, v.get_offset()), v.get_size()))
}

/// The input of `op` that holds the `size` bytes at stack offset `at`, when
/// `op` only moves stack bytes: a SUBPIECE of a wider range, or a PIECE of the
/// ranges it joins.
fn moved_from(data: &Funcdata, op: &crate::op::PcodeOp, at: i64, size: int4) -> Option<VarnodeId> {
    let holds = |vn: VarnodeId| {
        stack_offset(data, vn).is_some_and(|(off, sz)| off <= at && at + size as i64 <= off + sz as i64)
    };
    match op.code() {
        OpCode::CPUI_SUBPIECE => op.get_in(0).filter(|&w| holds(w)),
        OpCode::CPUI_PIECE => (0..op.num_input()).filter_map(|i| op.get_in(i)).find(|&p| holds(p)),
        _ => None,
    }
}

/// Did the caller write the `size` bytes at stack offset `at`, held by `vn`,
/// after the previous call on every path (through merges and the ranges they
/// were joined into, not through another call's INDIRECT)?
fn written_fresh(data: &Funcdata, vn: VarnodeId, at: i64, size: int4) -> bool {
    let mut work = vec![vn];
    let mut seen = std::collections::HashSet::new();
    let mut budget = MAX_NODES;
    while let Some(cur) = work.pop() {
        if !seen.insert(cur) {
            continue;
        }
        budget = match budget.checked_sub(1) {
            Some(b) => b,
            None => return false,
        };
        let Some(v) = data.vbank().get(cur) else { return false };
        let Some(def) = v.get_def() else { return false };
        let Some(op) = data.obank().get(def) else { return false };
        match op.code() {
            OpCode::CPUI_INDIRECT => return false,
            OpCode::CPUI_MULTIEQUAL => work.extend((0..op.num_input()).filter_map(|i| op.get_in(i))),
            _ => work.extend(moved_from(data, op, at, size)),
        }
    }
    true
}

/// Does the call behind INDIRECT `indop` own the `size` stack bytes at `at`?
fn owned_by_call(data: &Funcdata, indop: OpId, at: i64, size: int4) -> bool {
    let Some(o) = data.obank().get(indop) else { return false };
    let Some(iop) = o.get_in(1).and_then(|v| data.vbank().get(v)) else { return false };
    if iop.get_space().get_type() != spacetype::IPTR_IOP {
        return false;
    }
    let callop = OpId::from(slotmap::KeyData::from_ffi(iop.get_offset()));
    if !data.obank().get(callop).is_some_and(|c| matches!(c.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)) {
        return false;
    }
    let Some(i) = data.get_call_specs_index(callop) else { return false };
    let fc = data.get_call_specs(i);
    if !fc.proto().is_input_locked() || fc.get_spacebase_offset() == crate::fspec::OFFSET_UNKNOWN {
        return false;
    }
    let Some(stack) = data.get_arch().manage().get_stack_space().cloned() else { return false };
    let off = at.wrapping_sub(signed(&stack, fc.get_spacebase_offset()));
    let Some(end) = named_end(data, fc) else { return false };
    if off + size as i64 <= 0 {
        return false;
    }
    if off < end {
        return true;
    }
    fc.is_dotdotdot() && o.get_in(0).is_some_and(|input| written_fresh(data, input, at, size))
}

/// Does the value `vn` reaching a variadic call's tail trial come, on some
/// path, from an earlier call's own argument? Only asked in a function whose
/// every pop is exact.
pub fn stale(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some((at, size)) = stack_offset(data, vn) else { return false };
    if !crate::p4_calls::kuna_calleeprotostack::every_pop_exact(data) {
        return false;
    }
    let mut work = vec![vn];
    let mut seen = std::collections::HashSet::new();
    let mut budget = MAX_NODES;
    while let Some(cur) = work.pop() {
        if !seen.insert(cur) {
            continue;
        }
        budget = match budget.checked_sub(1) {
            Some(b) => b,
            None => return false,
        };
        let Some(v) = data.vbank().get(cur) else { continue };
        let Some(def) = v.get_def() else { continue };
        let Some(op) = data.obank().get(def) else { continue };
        match op.code() {
            OpCode::CPUI_INDIRECT if !op.is_indirect_creation() => {
                if owned_by_call(data, def, at, size) {
                    return true;
                }
                work.extend(op.get_in(0));
            }
            OpCode::CPUI_MULTIEQUAL => work.extend((0..op.num_input()).filter_map(|i| op.get_in(i))),
            _ => work.extend(moved_from(data, op, at, size)),
        }
    }
    false
}

/// Split each variadic tail trial that heritage joined across slots back into
/// the slot-sized pieces the caller wrote, the first arm of upstream
/// `ActionParamDouble` (`coreaction.cc:1641`) for the tail of a locked
/// variadic call: a trial wider than a slot, past the named parameters, whose
/// value is a PIECE splits at the low piece. Another call's `double` written
/// over two slots joins them into one range, and without the split the two
/// pointers wine's `TRACE("%p, %p\n",iface,stream)` passes print as one
/// `CONCAT44`. A value written whole (a `double` stored with `fstp`) is no
/// PIECE and stays one argument. Only in a function whose every pop is exact.
pub fn split_tail_pieces(data: &mut Funcdata) -> int4 {
    let mut count = 0;
    let mut exact: Option<bool> = None;
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        if !fc.is_input_active() || !fc.is_dotdotdot() || !fc.proto().is_input_locked() {
            continue;
        }
        let Some(end) = named_end(data, fc) else { continue };
        let op = fc.get_op();
        let mut j = 0;
        while j < data.get_call_specs(i).active_input().get_num_trials() {
            let t = data.get_call_specs(i).active_input().get_trial(j);
            let (addr, size, slot) = (t.get_address().clone(), t.get_size(), t.get_slot());
            let skip = t.is_checked() || t.is_unref();
            j += 1;
            let Some(spc) = addr.get_space() else { continue };
            let width = spc.get_addr_size() as int4;
            let start = signed(spc, addr.get_offset());
            if skip
                || spc.get_type() != spacetype::IPTR_SPACEBASE
                || spc.is_big_endian()
                || width <= 0
                || size <= width
                || start < end
                || start.rem_euclid(width as i64) != 0
            {
                continue;
            }
            let Some(vn) = data.obank().get(op).and_then(|o| o.get_in(slot)) else { continue };
            let Some(def) = data.vbank().get(vn).and_then(|v| v.get_def()) else { continue };
            let Some(piece) = data.obank().get(def).filter(|o| o.code() == OpCode::CPUI_PIECE) else { continue };
            let (Some(most), Some(least)) = (piece.get_in(0), piece.get_in(1)) else { continue };
            let Some(split) = data.vbank().get(least).map(|v| v.get_size()) else { continue };
            if split % width != 0 || !data.get_call_specs(i).proto().check_input_split(&addr, size, split) {
                continue;
            }
            if !*exact.get_or_insert_with(|| crate::p4_calls::kuna_calleeprotostack::every_pop_exact(data)) {
                return count;
            }
            if data.get_call_specs_mut(i).get_active_input().split_trial(j - 1, split).is_err() {
                continue;
            }
            let _ = data.op_insert_input(op, least, slot);
            let _ = data.op_set_input(op, most, slot + 1);
            count += 1;
            // Look at the low piece again: it may join pieces of its own.
            j -= 1;
        }
    }
    count
}
