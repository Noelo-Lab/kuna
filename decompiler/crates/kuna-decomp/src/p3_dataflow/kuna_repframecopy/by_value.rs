//! An x86-64 `rep movs` that builds a structure passed by value on the stack becomes one
//! copy of the structure.
//!
//! `print_record(r)` for a 384-byte record compiles to `sub rsp,0x180; mov rdi,rsp;
//! rep movsq; call print_record`. Heritage cannot see what the loop's walking pointer
//! writes, so the call was handed the slot's old bytes, with an earlier call's return
//! address among them, and the copy went to an undeclared `&Stackfffffffffffffcf8`.
//!
//! The move is rewritten only when the callee's prototype is locked and one of its stack
//! parameters holds every byte the move writes: a locked call has no register trials that
//! could take the count or the source for an argument. One wide load and store equal the
//! loop unless the source starts below the destination and overlaps it. The destination is
//! the stack pointer, so such a source lies in the red zone below it; a move from there is
//! left alone. A source the frame does not place is a pointer to another object.
//!
//! [`rep_move`] already checks that the count is one constant on every way into the loop,
//! and that the destination walks upward by one element, which holds only where the
//! direction flag is a known zero; [`steps`] asks the same of the source. The loop itself
//! reads every byte of the source range, so the one load reads nothing it did not.
//!
//! Two calls can take their structures from the same bytes of the stack. gcc then loads the
//! count and the pointers of the second move before the first call, which it knows to leave
//! them alone; [`cross_calls`] lets them cross where the callee's code proves the same. A
//! `rep movs` or `rep stos` that stays a loop writes through a pointer nothing connects with
//! the structure. A call that takes bytes such a loop may reach gets a warning, unless a
//! rewritten move fills them on every way to it, and no move into the bytes of a call with
//! the warning is rewritten.

use std::collections::BTreeSet;

use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use super::{defining, expand, from_frame, next_call, offset_from, pushed_since, rep_move, walks_frame, Finals, RepMove};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// The stack pointer width of x86-64.
pub(super) const STACK_POINTER_BYTES: i32 = 8;

/// The most bytes one copy may have: heritage splits no wider range where a slot of
/// another size lies in it.
const MAX_BYTES: u64 = 1024;

/// Rewrite each move that fills a by-value parameter; the number rewritten.
pub(super) fn copy_all(fd: &mut Funcdata, sp: VarnodeId) -> i32 {
    let (loops, slots) = (string_loops(fd), structure_slots(fd, sp));
    if loops.is_empty() || slots.is_empty() {
        return 0;
    }
    cross_calls(fd, &loops);
    let found: Vec<RepMove> = (0..fd.bblocks_get_size())
        .filter_map(|i| rep_move(fd, sp, fd.bblocks_get_block(i), MAX_BYTES, MAX_BYTES))
        .collect();
    let mut moves: Vec<RepMove> = Vec::new();
    for rep in found {
        if filled_parameter(fd, &rep, &moves).is_some() && !from_below(fd, sp, &rep) && steps(fd, &rep).is_some() {
            moves.push(rep);
        }
    }
    if walks_frame(fd, sp, &moves) {
        moves.retain(|rep| !rep.reads_frame);
    }
    let unread = loop {
        let left = loops.iter().filter(|l| moves.iter().all(|rep| rep.store != l.0));
        let lowest = left.filter_map(|&(store, _)| fd.obank().get(store)?.get_in(1)).filter_map(|to| lowest_write(fd, sp, to)).min();
        let unread: Vec<&Slot> = slots
            .iter()
            .filter(|slot| lowest.is_some_and(|low| low < slot.end) && !moves.iter().any(|rep| fills(fd, rep, &moves, slot)))
            .collect();
        let kept = moves.len();
        moves.retain(|rep| !unread.iter().any(|slot| lies_in(fd, sp, rep, slot)));
        if moves.len() == kept {
            break unread.iter().map(|slot| slot.call).collect::<Vec<_>>();
        }
    };
    for op in unread.into_iter().map(|call| fd.get_call_specs(call).get_op()).collect::<BTreeSet<_>>() {
        let Some(at) = fd.obank().get(op).map(|op| op.get_addr().clone()) else { continue };
        fd.warning("A loop may write a structure argument of this call", &at);
    }
    let done = moves.iter().take_while(|&rep| expand(fd, rep, copy_once).is_ok()).count();
    if done > 0 {
        fd.structure_reset();
    }
    done as i32
}

/// Each `rep movs` or `rep stos`: its store and the head of its loop.
fn string_loops(fd: &Funcdata) -> Vec<(OpId, BlockId)> {
    let graph = fd.bblocks_ref();
    let head = |store: OpId| {
        let op = fd.obank().get(store)?;
        let body = graph.block(op.get_parent()?);
        if body.size_in() != 1 || body.size_out() != 1 || body.get_in(0) != body.get_out(0) {
            return None;
        }
        let test = fd.obank().get(fd.bb_op_tail(body.get_in(0))?)?;
        (test.get_addr() == op.get_addr()).then_some((store, body.get_in(0)))
    };
    fd.obank().iter_code(OpCode::CPUI_STORE).filter_map(head).collect()
}

/// Let a register that enters one of `loops` keep its value over each call on the way whose
/// callee provably never writes it.
fn cross_calls(fd: &mut Funcdata, loops: &[(OpId, BlockId)]) {
    let phis = loops.iter().flat_map(|l| fd.bb_ops(l.1)).filter_map(|id| fd.obank().get(id)).filter(|op| op.code() == OpCode::CPUI_MULTIEQUAL);
    let mut work: Vec<VarnodeId> = phis.flat_map(|op| (0..op.num_input()).filter_map(|i| op.get_in(i))).collect();
    while let Some(vn) = work.pop() {
        if let Some((op, before)) = kept_by_call(fd, vn) {
            fd.op_remove_input(op, 1);
            fd.op_set_opcode_code(op, OpCode::CPUI_COPY);
            work.push(before);
        }
    }
}

/// The op that carries `vn` over a call whose callee leaves its register alone, and the value
/// before the call.
fn kept_by_call(fd: &Funcdata, vn: VarnodeId) -> Option<(OpId, VarnodeId)> {
    let value = fd.vbank().get(vn)?;
    let op = defining(fd, vn).filter(|op| op.code() == OpCode::CPUI_INDIRECT && !op.is_indirect_creation())?;
    let cause = fd.vbank().get(op.get_in(1)?).filter(|v| v.get_space().get_type() == spacetype::IPTR_IOP)?;
    let call = fd.get_call_specs_index(crate::funcdata_varnode::op_iop_decode(cause.get_offset()))?;
    crate::p4_calls::kuna_argkeep::leaves_alone(fd, fd.get_call_specs(call), value.get_addr(), value.get_size())
        .then_some((value.get_def()?, op.get_in(0)?))
}

/// The bytes of the frame, seen from the stack pointer on entry, that a call takes as a
/// structure: from the lowest to the highest address where the call is not placed.
struct Slot {
    call: i32,
    param: i32,
    start: i64,
    end: i64,
}

/// The slot of each parameter of a locked prototype that is wider than a push.
fn structure_slots(fd: &Funcdata, sp: VarnodeId) -> Vec<Slot> {
    let mut slots = Vec::new();
    for call in 0..fd.num_calls() {
        let fc = fd.get_call_specs(call);
        let proto = fc.proto();
        if !fc.is_input_locked() {
            continue;
        }
        for (index, param) in (0..proto.num_params()).filter_map(|i| Some((i, proto.get_param(i)?))) {
            let (address, size) = (param.get_address(), i64::from(param.get_size()));
            if size <= i64::from(STACK_POINTER_BYTES) || !address.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE) {
                continue;
            }
            let start = before_call(fd, sp, fc.get_op()).map(|top| top - i64::from(STACK_POINTER_BYTES) + address.get_offset() as i64);
            slots.push(Slot { call, param: index, start: start.unwrap_or(i64::MIN), end: start.map_or(i64::MAX, |at| at + size) });
        }
    }
    slots
}

/// Where the stack pointer stands before `call` pushes its return address, seen from `sp`.
fn before_call(fd: &Funcdata, sp: VarnodeId, call: OpId) -> Option<i64> {
    let op = fd.obank().get(call)?;
    let ops = fd.bb_ops(op.get_parent()?);
    let before = &ops[..ops.iter().position(|&o| o == call)?];
    pushed_since(fd, sp, op.get_addr(), before).map(|pushed| -pushed)
}

/// Does `rep` write every byte of `slot` on each way to its call, with no other loop between?
fn fills(fd: &Funcdata, rep: &RepMove, moves: &[RepMove], slot: &Slot) -> bool {
    let single = |block: BlockId| {
        let back = usize::from(moves.iter().any(|m| m.head == block));
        fd.bblocks_ref().block(block).size_in() as usize == 1 + back
    };
    slot_size(fd, slot) == Some(rep.bytes)
        && filled_parameter(fd, rep, moves) == Some((slot.call, slot.param))
        && next_call(fd, rep, moves).is_some_and(|(block, _, path)| single(block) && path.into_iter().all(single))
}

/// The bytes of the parameter that `slot` holds.
fn slot_size(fd: &Funcdata, slot: &Slot) -> Option<u64> {
    fd.get_call_specs(slot.call).proto().get_param(slot.param).map(|param| param.get_size() as u64)
}

/// Does `rep` write a byte of `slot`, as far as the frame says?
fn lies_in(fd: &Funcdata, sp: VarnodeId, rep: &RepMove, slot: &Slot) -> bool {
    let at = rep.base.as_ref().and_then(|(base, _)| offset_from(fd, sp, *base));
    at.is_none_or(|at| at < slot.end && slot.start < at + rep.bytes as i64)
}

/// The lowest frame offset, seen from `sp`, where the object that `to` walks or indexes can
/// begin; the lowest number where the frame does not say, and `None` off the frame.
fn lowest_write(fd: &Funcdata, sp: VarnodeId, to: VarnodeId) -> Option<i64> {
    let mut lowest: Option<i64> = None;
    let (mut work, mut seen) = (vec![(to, 0i64)], Vec::new());
    while let Some((vn, added)) = work.pop() {
        if seen.contains(&vn) || !from_frame(fd, sp, vn) {
            continue;
        }
        seen.push(vn);
        if let Some(at) = offset_from(fd, sp, vn) {
            lowest = Some(lowest.unwrap_or(i64::MAX).min(at.wrapping_add(added)));
            continue;
        }
        let op = defining(fd, vn)?;
        let (first, second) = (op.get_in(0), op.get_in(1));
        let number = second.and_then(|v| super::constant(fd, v, 8)).map(|c| c as i64);
        match (op.code(), number) {
            (OpCode::CPUI_INT_ADD, Some(c)) => work.extend(first.map(|v| (v, added.wrapping_add(c)))),
            (OpCode::CPUI_INT_SUB, Some(c)) => work.extend(first.map(|v| (v, added.wrapping_sub(c)))),
            (OpCode::CPUI_INT_ADD | OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL, _) => {
                work.extend((0..op.num_input()).filter_map(|i| op.get_in(i)).map(|v| (v, added)));
            }
            (OpCode::CPUI_INDIRECT, _) => work.extend(first.map(|v| (v, added))),
            _ => return Some(i64::MIN),
        }
    }
    lowest
}

/// The next call and the stack parameter of its locked prototype that holds every byte
/// `rep` writes, from the stack pointer up.
fn filled_parameter(fd: &Funcdata, rep: &RepMove, moves: &[RepMove]) -> Option<(i32, i32)> {
    let (base, _) = rep.base.as_ref()?;
    let (block, call, _) = next_call(fd, rep, moves)?;
    let ops = fd.bb_ops(block);
    let before = &ops[..ops.iter().position(|&o| o == call)?];
    let start = pushed_since(fd, *base, fd.obank().get(call)?.get_addr(), before)? + i64::from(STACK_POINTER_BYTES);
    let index = fd.get_call_specs_index(call)?;
    let proto = Some(fd.get_call_specs(index)).filter(|fc| fc.is_input_locked())?.proto();
    let holds = |param: i32| {
        let Some(param) = proto.get_param(param) else { return false };
        let address = param.get_address();
        let at = address.get_offset() as i64;
        address.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE)
            && at <= start
            && start + rep.bytes as i64 <= at + i64::from(param.get_size())
    };
    (0..proto.num_params()).find(|&param| holds(param)).map(|param| (index, param))
}

/// Does the move start from a frame address below its destination?
fn from_below(fd: &Funcdata, sp: VarnodeId, rep: &RepMove) -> bool {
    let Some((base, _)) = &rep.base else { return true };
    rep.entering.iter().any(|&vn| match (offset_from(fd, sp, *base), offset_from(fd, sp, vn)) {
        (Some(to), Some(from)) => from < to,
        _ => offset_from(fd, *base, vn).is_some_and(|from| from < 0),
    })
}

/// What one round of the loop adds to each head phi, when that is a constant for all and
/// one element for the source and the destination.
fn steps(fd: &Funcdata, rep: &RepMove) -> Option<Vec<(VarnodeId, i64)>> {
    let (source, destination) = rep.pointers?;
    let element = (rep.bytes / rep.count) as i64;
    let steps: Vec<_> = rep.phis.iter().map(|&(out, back)| Some((out, offset_from(fd, out, back)?))).collect::<Option<_>>()?;
    steps.iter().all(|&(out, step)| step == element || (out != source && out != destination)).then_some(steps)
}

/// Append one load and one store of all the bytes, and what the loop leaves in its phis.
fn copy_once(fd: &mut Funcdata, rep: &RepMove, body: &[OpId]) -> kuna_base::error::KunaResult<Finals> {
    let steps = steps(fd, rep).unwrap_or_default();
    let mut copied = None;
    for &id in body {
        let op = fd.obank().get(id).unwrap();
        let (code, address) = (op.code(), op.get_addr().clone());
        let Some((source, destination)) = rep.pointers.filter(|_| matches!(code, OpCode::CPUI_LOAD | OpCode::CPUI_STORE)) else {
            continue;
        };
        let space = op.get_in(0).and_then(|v| fd.vbank().get(v)).map(|v| (v.get_size(), v.get_offset())).unwrap();
        let space = fd.new_constant(space.0, space.1);
        let wide = fd.new_op(if code == OpCode::CPUI_LOAD { 2 } else { 3 }, address);
        fd.op_set_opcode_code(wide, code);
        fd.op_set_input(wide, space, 0)?;
        fd.op_set_input(wide, if code == OpCode::CPUI_LOAD { source } else { destination }, 1)?;
        match copied {
            Some(value) if code == OpCode::CPUI_STORE => fd.op_set_input(wide, value, 2)?,
            _ => copied = Some(fd.new_unique_out(rep.bytes as i32, wide)?),
        }
        fd.op_insert_end(wide, rep.head);
    }
    let address = fd.obank().get(rep.store).unwrap().get_addr().clone();
    let mut finals = Finals::new();
    for (out, step) in steps {
        let size = fd.vbank().get(out).unwrap().get_size();
        let total = step.wrapping_mul(rep.count as i64) as u64 & kuna_base::address::calc_mask(size);
        let sum = fd.new_op(2, address.clone());
        fd.op_set_opcode_code(sum, OpCode::CPUI_INT_ADD);
        fd.op_set_input(sum, out, 0)?;
        let total = fd.new_constant(size, total);
        fd.op_set_input(sum, total, 1)?;
        let sum_out = fd.new_unique_out(size, sum)?;
        fd.op_insert_end(sum, rep.head);
        finals.insert(out, sum_out);
    }
    Ok(finals)
}
