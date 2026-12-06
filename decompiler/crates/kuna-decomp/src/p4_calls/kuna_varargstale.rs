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
//! Lined-up slots also change how heritage cuts a call's tail: an earlier
//! call's `double` across two slots joins two arguments into one range
//! ([`split_tail_pieces`] takes it apart) or refines one 8-byte argument into
//! two slot writes ([`join_tail_halves`] puts it back), as the call's format
//! reads it ([`format_layout`]).
//!
//! Slots line up only where the stack pointer is known after every call, so
//! the rules apply only in a function whose every call has an exact pop
//! ([`crate::p4_calls::kuna_calleeprotostack::every_pop_exact`]). Elsewhere a
//! guessed pop shifts one path's slots against another's, and a slot the
//! caller wrote would read as an earlier call's. They also apply only to
//! x86-32 ([`lined_up`]), where callee pops make the slots line up only once
//! the pops are right; on x86-64 every pop is known already, and a
//! stack-passed long double's 8- and 2-byte pieces are not this case.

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

/// Do the rules apply in `data`: an x86-32 function whose every call has an
/// exact pop?
pub fn lined_up(data: &Funcdata) -> bool {
    x86_32(data) && crate::p4_calls::kuna_calleeprotostack::every_pop_exact(data)
}

/// Is `data` x86-32 code, the only target the rules run on?
fn x86_32(data: &Funcdata) -> bool {
    data.get_arch().x86_32_slots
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
/// path, from an earlier call's own argument? Only asked where the slots line
/// up ([`lined_up`]).
pub fn stale(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some((at, size)) = stack_offset(data, vn) else { return false };
    if !lined_up(data) {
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

/// The callee-relative extent of each argument the format of the locked
/// variadic call `fc` consumes past its named parameters, in `width`-byte
/// slots, or `None` when the format is not a constant, immutable printf string
/// this reading covers ([`super::kuna_vfpstackvararg::conversions`]). A
/// `double` and a 64-bit integer take 8 bytes. A long double's size depends on
/// the C library, so a format that may name one is not read.
///
/// The last named parameter is a format only on evidence: the callee is a
/// `printf` (the name test of Ghidra's `FormatStringAnalyzer`), or its
/// declaration names the parameter `fmt` or `format`. An `execl`-style
/// `vjoin("%lld",s,NULL)` walks a list of strings, and reading its first
/// string as a format would join `s` and `NULL` into one 64-bit argument.
fn format_layout(data: &Funcdata, fc: &crate::fspec::FuncCallSpecs, width: int4) -> Option<Vec<(i64, int4)>> {
    use super::kuna_vfpstackvararg::Arg;
    let format = fc.proto().get_param(fc.proto().num_params().checked_sub(1)?)?;
    let named = format.get_name().to_ascii_lowercase();
    if fc.get_name().contains("scanf")
        || !(fc.get_name().contains("printf") || named.contains("fmt") || named.contains("format"))
        || !format.get_type()?.get_ptr_to().is_some_and(|t| t.get_size() == 1 && t.is_char_print())
    {
        return None;
    }
    let active = fc.active_input();
    let index = active.which_trial(&format.get_address(), format.get_size());
    if index < 0 {
        return None;
    }
    let call = data.obank().get(fc.get_op())?;
    let vn = call.get_in(active.get_trial(index).get_slot())?;
    let (value, size) = super::kuna_varargforward::constant_value(data, vn, 0)?;
    let bytes = super::kuna_formatwitness::pointed_readonly_format(data, value, size, call.get_addr())?;
    if bytes.windows(2).any(|w| w[0] == b'L' && b"fFeEgGaA".contains(&w[1])) {
        return None;
    }
    let mut at = named_end(data, fc)?;
    let mut layout = Vec::new();
    for arg in super::kuna_vfpstackvararg::conversions(&bytes)? {
        let bytes = if arg == Arg::Word { width } else { 8 };
        let bytes = (bytes + width - 1) / width * width;
        layout.push((at, bytes));
        at += bytes as i64;
    }
    Some(layout)
}

/// The value `lo` and `hi` are consecutive pieces of, `lo` being `width`
/// bytes, and the offset of `lo` in it: each is a SUBPIECE of the same Varnode.
fn pieces_of(data: &Funcdata, lo: VarnodeId, hi: VarnodeId, width: int4) -> Option<(VarnodeId, u64)> {
    let piece = |vn: VarnodeId| {
        let op = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
        let at = data.vbank().get(op.get_in(1)?)?;
        (op.code() == OpCode::CPUI_SUBPIECE && at.is_constant()).then(|| (op.get_in(0), at.get_offset()))
    };
    let ((Some(whole), at), (Some(other), next)) = (piece(lo)?, piece(hi)?) else { return None };
    (whole == other && next == at + width as u64).then_some((whole, at))
}

/// Is `vn` a value rather than a stack range heritage joined: not stack storage?
fn is_value(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).is_some_and(|v| v.get_space().get_type() != spacetype::IPTR_SPACEBASE)
}

/// Split each variadic tail trial that heritage joined across slots back into
/// the slot-sized pieces the caller wrote, the first arm of upstream
/// `ActionParamDouble` (`coreaction.cc:1641`) for the tail of a locked
/// variadic call: a trial wider than a slot, past the named parameters, whose
/// value is a PIECE splits at the low piece. Another call's `double` written
/// over two slots joins them into one range, and without the split the two
/// pointers wine's `TRACE("%p, %p\n",iface,stream)` passes print as one
/// `CONCAT44`. The split stays out of an argument the call's format reads as
/// 8 bytes ([`format_layout`]), and, without a format to read, out of the two
/// halves of one value. Only where the slots line up ([`lined_up`]).
pub fn split_tail_pieces(data: &mut Funcdata) -> int4 {
    let mut count = 0;
    let mut exact: Option<bool> = None;
    if !x86_32(data) {
        return 0;
    }
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        if !fc.is_input_active() || !fc.is_dotdotdot() || !fc.proto().is_input_locked() {
            continue;
        }
        let Some(end) = named_end(data, fc) else { continue };
        let op = fc.get_op();
        let mut layout: Option<Option<Vec<(i64, int4)>>> = None;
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
            let at = start + split as i64;
            let whole = match layout.get_or_insert_with(|| format_layout(data, data.get_call_specs(i), width)) {
                Some(layout) => layout.iter().any(|&(arg, bytes)| arg < at && at < arg + bytes as i64),
                None => pieces_of(data, least, most, split).is_some_and(|(value, _)| is_value(data, value)),
            };
            if whole {
                continue;
            }
            if !*exact.get_or_insert_with(|| lined_up(data)) {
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

/// Two adjacent trials of call spec `i` past `end` that hold one argument:
/// two slots the call's format reads as one 8-byte argument
/// ([`format_layout`]), or, without a format to read, two consecutive pieces
/// of one value, whatever their sizes (a long double arrives as 4 and 6
/// bytes). Gives the lower input slot, the lower trial's address, the joined
/// size, the value they are pieces of with the offset of the lower one, and
/// the low and high inputs.
#[allow(clippy::type_complexity)]
fn halves_pair(
    data: &Funcdata,
    i: int4,
    end: i64,
    width: int4,
    layout: Option<&[(i64, int4)]>,
) -> Option<(int4, kuna_base::address::Address, int4, Option<(VarnodeId, u64)>, VarnodeId, VarnodeId)> {
    let fc = data.get_call_specs(i);
    let active = fc.active_input();
    let call = data.obank().get(fc.get_op())?;
    // The unchecked trial at `at`, of `width` bytes when the format decides.
    let trial_at = |at: i64| {
        (0..active.get_num_trials()).map(|j| active.get_trial(j)).find(|t| {
            let addr = t.get_address();
            !t.is_checked()
                && !t.is_unref()
                && (layout.is_none() || t.get_size() == width)
                && addr.get_space().is_some_and(|s| {
                    s.get_type() == spacetype::IPTR_SPACEBASE && !s.is_big_endian() && signed(s, addr.get_offset()) == at
                })
        })
    };
    for j in 0..active.get_num_trials() {
        let t = active.get_trial(j);
        let Some(spc) = t.get_address().get_space() else { continue };
        let start = signed(spc, t.get_address().get_offset());
        if start < end || start.rem_euclid(width as i64) != 0 {
            continue;
        }
        let Some(lo) = trial_at(start) else { continue };
        let Some(hi) = trial_at(start + lo.get_size() as i64) else { continue };
        if (lo.get_slot() - hi.get_slot()).abs() != 1 {
            continue;
        }
        let (Some(lo_vn), Some(hi_vn)) = (call.get_in(lo.get_slot()), call.get_in(hi.get_slot())) else { continue };
        let pieces = pieces_of(data, lo_vn, hi_vn, lo.get_size());
        let joined = match layout {
            Some(layout) => layout.contains(&(start, 2 * width)),
            None => pieces.is_some_and(|(value, _)| is_value(data, value)),
        };
        if joined {
            let size = lo.get_size() + hi.get_size();
            return Some((lo.get_slot().min(hi.get_slot()), lo.get_address().clone(), size, pieces, lo_vn, hi_vn));
        }
    }
    None
}

/// Join two adjacent trials of a locked variadic call's tail that carry one
/// argument back into one, the join arm of upstream `ActionParamDouble`
/// (`coreaction.cc:1641`) for that tail. Exact pops line a `double` or a
/// 64-bit integer up with the slots an earlier call's `double` covered, and
/// heritage then refines it into two writes: `mylog(0,"%f %d\n",s[k].d,k)`
/// after `takes_d(k,s->d)` would print the `double` as two 32-bit halves. The
/// format decides where it can be read ([`format_layout`]); otherwise only
/// consecutive pieces of one value join, which also rejoins a `%Lf` long
/// double. Only where the slots line up ([`lined_up`]).
pub fn join_tail_halves(data: &mut Funcdata) -> int4 {
    let mut count = 0;
    let mut exact: Option<bool> = None;
    if !x86_32(data) {
        return 0;
    }
    let Some(width) = data.get_arch().manage().get_stack_space().map(|s| s.get_addr_size() as int4) else {
        return 0;
    };
    if width <= 0 {
        return 0;
    }
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        if !fc.is_input_active() || !fc.is_dotdotdot() || !fc.proto().is_input_locked() {
            continue;
        }
        let Some(end) = named_end(data, fc) else { continue };
        let op = fc.get_op();
        let layout = format_layout(data, fc, width);
        while let Some((slot, addr, size, pieces, lo, hi)) = halves_pair(data, i, end, width, layout.as_deref()) {
            if !*exact.get_or_insert_with(|| lined_up(data)) {
                return count;
            }
            if data.get_call_specs_mut(i).get_active_input().join_trial(slot, &addr, size).is_err() {
                break;
            }
            let at = data.obank().get(op).expect("varargstale: stale call").get_addr().clone();
            let joined = match pieces {
                Some((value, 0)) if data.vbank().get(value).is_some_and(|v| v.get_size() == size) => value,
                Some((value, offset)) => {
                    let sub = data.new_op(2, at);
                    data.op_set_opcode(sub, crate::typeop::type_op_for(OpCode::CPUI_SUBPIECE));
                    let _ = data.op_set_input(sub, value, 0);
                    let c = data.new_constant(4, offset);
                    let _ = data.op_set_input(sub, c, 1);
                    let out = data.new_unique_out(size, sub).expect("varargstale: joined output");
                    data.op_insert_before(sub, op);
                    out
                }
                None => {
                    let piece = data.new_op(2, at);
                    data.op_set_opcode(piece, crate::typeop::type_op_for(OpCode::CPUI_PIECE));
                    let _ = data.op_set_input(piece, hi, 0);
                    let _ = data.op_set_input(piece, lo, 1);
                    let out = data.new_unique_out(size, piece).expect("varargstale: joined output");
                    data.op_insert_before(piece, op);
                    out
                }
            };
            let _ = data.op_set_input(op, joined, slot);
            data.op_remove_input(op, slot + 1);
            count += 1;
        }
    }
    count
}
