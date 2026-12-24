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

use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use super::{expand, next_call, offset_from, pushed_since, rep_move, walks_frame, Finals, RepMove};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// The stack pointer width of x86-64.
pub(super) const STACK_POINTER_BYTES: i32 = 8;

/// The most bytes one copy may have: heritage splits no wider range where a slot of
/// another size lies in it.
const MAX_BYTES: u64 = 1024;

/// Rewrite each move that fills a by-value parameter; the number rewritten.
pub(super) fn copy_all(fd: &mut Funcdata, sp: VarnodeId) -> i32 {
    let found: Vec<RepMove> = (0..fd.bblocks_get_size())
        .filter_map(|i| rep_move(fd, sp, fd.bblocks_get_block(i), MAX_BYTES, MAX_BYTES))
        .collect();
    let mut moves: Vec<RepMove> = Vec::new();
    for rep in found {
        if fills_parameter(fd, &rep, &moves) && !from_below(fd, sp, &rep) && steps(fd, &rep).is_some() {
            moves.push(rep);
        }
    }
    if walks_frame(fd, sp, &moves) {
        moves.retain(|rep| !rep.reads_frame);
    }
    let done = moves.iter().take_while(|&rep| expand(fd, rep, copy_once).is_ok()).count();
    if done > 0 {
        fd.structure_reset();
    }
    done as i32
}

/// Does one stack parameter of the next call's locked prototype hold every byte `rep`
/// writes, from the stack pointer up?
fn fills_parameter(fd: &Funcdata, rep: &RepMove, moves: &[RepMove]) -> bool {
    let holds = || {
        let (base, _) = rep.base.as_ref()?;
        let (block, call, _) = next_call(fd, rep, moves)?;
        let ops = fd.bb_ops(block);
        let before = &ops[..ops.iter().position(|&o| o == call)?];
        let start = pushed_since(fd, *base, fd.obank().get(call)?.get_addr(), before)? + i64::from(STACK_POINTER_BYTES);
        let fc = (0..fd.num_calls()).map(|i| fd.get_call_specs(i)).find(|fc| fc.get_op() == call)?;
        let proto = fc.proto();
        let holds = (0..proto.num_params()).filter_map(|i| proto.get_param(i)).any(|param| {
            let address = param.get_address();
            let at = address.get_offset() as i64;
            address.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE)
                && at <= start
                && start + rep.bytes as i64 <= at + i64::from(param.get_size())
        });
        Some(fc.is_input_locked() && holds)
    };
    holds().unwrap_or(false)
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
