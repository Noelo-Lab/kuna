//! The call effects a revisit of a heritaged range keeps.
//!
//! `collect` sets aside every marker narrower than the range, and
//! `removeRevisitedMarkers` turns an INDIRECT into a SUBPIECE of the range read
//! just after its call, leaving the call's effect to a full-size replacement
//! (heritage.cc:245). The guards place one for a range with new addresses
//! only (heritage.cc:1157), so a revisit of old addresses alone relies on a
//! full-size INDIRECT of an earlier pass. `RulePullsubIndirect` narrows that
//! INDIRECT to the bytes read after the call, and dead code then removes the
//! full-size one: the SUBPIECE reads the value from before the call, which
//! killed those bytes or returned its result in them. A PIECE that
//! `guardOutputOverlap` built after the call from its narrow creations reads
//! the same stale value.
//!
//! A call that holds no full-size write of the range keeps its narrower
//! INDIRECT creations instead, and they are joined into one write of the range
//! after it, as `normalizeWriteSize` (heritage.cc:417) joins a narrow call
//! output: the call creates the bytes it kills and passes the rest through, so
//! a byte the call may leave alone keeps the value a store gave it before. An
//! INDIRECT that is not a creation is retired as upstream does.

use kuna_base::address::Address;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// The call that writes `vn`, as its output or through an INDIRECT.
fn writing_call(fd: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    let def = fd.vbank().get(vn)?.get_def()?;
    let op = fd.obank().get(def)?;
    match op.code() {
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => Some(def),
        OpCode::CPUI_INDIRECT => {
            let iop = fd.vbank().get(op.get_in(1)?)?;
            (iop.get_space().get_type() == kuna_base::space::spacetype::IPTR_IOP)
                .then(|| crate::funcdata_varnode::op_iop_decode(iop.get_addr().get_offset()))
        }
        _ => None,
    }
}

/// The varnodes the PIECEs defining `vn` join, pushed onto `out`.
fn piece_leaves(fd: &Funcdata, vn: VarnodeId, out: &mut Vec<VarnodeId>) {
    match fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) {
        Some(op) if op.code() == OpCode::CPUI_PIECE => {
            for slot in 0..2 {
                if let Some(input) = op.get_in(slot) {
                    piece_leaves(fd, input, out);
                }
            }
        }
        _ => out.push(vn),
    }
}

/// Keep out of `remove`, the markers narrower than `[addr, addr+size)`, the
/// INDIRECT creations of each live call that writes none of `write`, and push
/// onto `write` a write of the range after each such call unless a PIECE of
/// `write` already joins them.
pub(crate) fn keep_call_effects(
    fd: &mut Funcdata,
    addr: &Address,
    size: int4,
    remove: &mut Vec<VarnodeId>,
    write: &mut Vec<VarnodeId>,
) {
    let whole: Vec<OpId> = write.iter().filter_map(|&vn| writing_call(fd, vn)).collect();
    let mut kept: Vec<(OpId, VarnodeId)> = Vec::new();
    remove.retain(|&vn| {
        let def = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d));
        if !def.is_some_and(|op| op.code() == OpCode::CPUI_INDIRECT && op.is_indirect_creation()) {
            return true;
        }
        let live = |call: OpId| {
            fd.obank().get(call).is_some_and(|o| {
                matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) && !o.is_dead()
            })
        };
        match writing_call(fd, vn) {
            Some(call) if !whole.contains(&call) && live(call) => {
                kept.push((call, vn));
                false
            }
            _ => true,
        }
    });
    let mut leaves: Vec<VarnodeId> = Vec::new();
    for &vn in write.iter() {
        piece_leaves(fd, vn, &mut leaves);
    }
    let joined: Vec<OpId> = kept.iter().filter(|(_, vn)| leaves.contains(vn)).map(|&(call, _)| call).collect();
    let mut calls: Vec<OpId> = Vec::new();
    for &(call, _) in &kept {
        if !joined.contains(&call) && !calls.contains(&call) {
            calls.push(call);
        }
    }
    for call in calls {
        let mut tiles: Vec<VarnodeId> = kept.iter().filter(|&&(c, _)| c == call).map(|&(_, vn)| vn).collect();
        tiles.sort_by_key(|&vn| fd.vbank().get(vn).map(|v| v.get_addr().get_offset()));
        match join_at_call(fd, call, addr, size, &tiles) {
            Some(vn) => write.push(vn),
            None => remove.extend(tiles),
        }
    }
}

/// Join `tiles`, the call's INDIRECT creations in `[addr, addr+size)`, with
/// the bytes they leave out into one write of the range after `call`: the call
/// creates the bytes it kills, and the rest pass through. A gap is split where
/// the killed bytes start or stop, so the 64-byte `zmm0` of a VEX caller keeps
/// bytes 16..64 and loses the rest of `XMM0`, which the cspec kills. Returns
/// `None`, building nothing, when two tiles overlap.
fn join_at_call(fd: &mut Funcdata, call: OpId, addr: &Address, size: int4, tiles: &[VarnodeId]) -> Option<VarnodeId> {
    let span = |fd: &Funcdata, vn: VarnodeId| {
        let v = fd.vbank().get(vn).expect("join_at_call: tile");
        let lo = v.get_addr().get_offset().wrapping_sub(addr.get_offset()) as int4;
        (lo, lo + v.get_size())
    };
    let mut parts: Vec<(int4, int4, Option<VarnodeId>)> = Vec::new();
    let mut end = 0;
    for &vn in tiles {
        let (lo, hi) = span(fd, vn);
        if lo < end {
            return None;
        }
        gap(fd, call, addr, end, lo, &mut parts);
        parts.push((lo, hi, Some(vn)));
        end = hi;
    }
    gap(fd, call, addr, end, size, &mut parts);
    // The output-trial walk back from the call (`collectOutputTrialVarnodes`)
    // must meet the kept INDIRECTs before the new creations.
    let mut first = call;
    while let Some(prev) =
        fd.op_previous_op(first).filter(|&o| fd.obank().get(o).is_some_and(|o| o.code() == OpCode::CPUI_INDIRECT))
    {
        first = prev;
    }
    let call_addr = fd.obank().get(call)?.get_addr().clone();
    let mut pieces: Vec<VarnodeId> = Vec::new();
    for (lo, hi, tile) in parts {
        let at = addr + lo as i64;
        let piece = match tile {
            Some(vn) => vn,
            None if killed(fd, call, &at, hi - lo) => {
                let op = fd.new_indirect_creation(call, &at, hi - lo, false);
                fd.op_uninsert(op);
                fd.op_insert_before(op, first);
                fd.obank().get(op)?.get_out()?
            }
            None => {
                let op = fd.new_op(2, call_addr.clone());
                let out = fd.new_varnode_out(hi - lo, &at, op).ok()?;
                let big = fd.new_varnode(size, addr, None);
                fd.vbank_mut().get_mut(big)?.set_active_heritage();
                let shift = if addr.is_big_endian() { size - hi } else { lo };
                let shift = fd.new_constant(addr.get_space()?.get_addr_size() as int4, shift as uintb);
                fd.op_set_opcode_code(op, OpCode::CPUI_SUBPIECE);
                fd.op_set_input(op, big, 0).ok()?;
                fd.op_set_input(op, shift, 1).ok()?;
                fd.op_insert_before(op, call);
                out
            }
        };
        pieces.push(piece);
    }
    let (mut whole, mut after) = (pieces[0], call);
    for &piece in &pieces[1..] {
        let op = fd.new_op(2, call_addr.clone());
        fd.op_set_opcode_code(op, OpCode::CPUI_PIECE);
        let (hi, lo) = if addr.is_big_endian() { (whole, piece) } else { (piece, whole) };
        fd.op_set_input(op, hi, 0).ok()?;
        fd.op_set_input(op, lo, 1).ok()?;
        let joined = fd.vbank().get(whole)?.get_size() + fd.vbank().get(piece)?.get_size();
        whole = fd.new_varnode_out(joined, addr, op).ok()?;
        fd.op_insert_after(op, after);
        after = op;
    }
    Some(whole)
}

/// Push the bytes `[lo, hi)` of the range at `addr` that no tile covers, in
/// runs that `call` either kills or not.
fn gap(fd: &Funcdata, call: OpId, addr: &Address, lo: int4, hi: int4, parts: &mut Vec<(int4, int4, Option<VarnodeId>)>) {
    let mut start = lo;
    while start < hi {
        let kills = killed(fd, call, &(addr + start as i64), 1);
        let mut stop = start + 1;
        while stop < hi && killed(fd, call, &(addr + stop as i64), 1) == kills {
            stop += 1;
        }
        parts.push((start, stop, None));
        start = stop;
    }
}

/// Does `call` kill `[at, at+size)`?
fn killed(fd: &Funcdata, call: OpId, at: &Address, size: int4) -> bool {
    fd.get_call_specs_index(call).is_some_and(|i| {
        fd.get_call_specs(i).has_effect_translate(at, size) == crate::fspec::effect_type::KILLEDBYCALL
    })
}
