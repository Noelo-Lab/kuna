//! (kuna) What Delphi's code does with the stack and ECX around its `register` calls.
//!
//! `x86delphi.cspec` says where the arguments are, but three habits of the compiler hide
//! them. The rules here apply only under that compiler spec.
//!
//! Every callee releases its own arguments, and many calls go through a class's table, whose
//! callee nothing names. One call whose pop is unknown moved the arguments of all the others
//! of its function. The pop of each other call is taken from its callee's returns, and the
//! rest from the function's own balance: at a return the stack pointer has the entry's value
//! again ([`settle_pops`]).
//!
//! A nested routine takes its parent's frame as a stack argument that the caller removes,
//! into ECX: `push ebp; call f; pop ecx`. ECX is an argument register, so the next call
//! seemed to take the frame, and a value two calls seem to take is an argument of neither.
//! What a caller pops from the argument area of a call is not an argument of a later one
//! ([`holds_removed_argument`]). That the callee read the slot and left it there tells
//! this from a register saved across the call.
//!
//! A function with many managed locals clears them in its prologue with a loop of pushes:
//! `mov ecx,15; L: push 0; push 0; dec ecx; jnz L`. The stack pointer has no one value
//! there, and taking its value before the loop for the one after it put the arguments of
//! every later call on top of the locals. The count is a constant, so the last round's
//! value is too ([`last_push_round`]).

use std::collections::BTreeMap;
use std::ops::Range;

use kuna_base::address::Address;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::fspec::{FuncCallSpecs, EXTRAPOP_UNKNOWN};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_calleepurge as purge;

/// Values followed back from a register argument, at most.
const TRACE: usize = 16;

/// Instructions between a call and the pops of its arguments, at most.
const BEFORE_POPS: usize = 3;

/// Passes over the blocks of a function, down and up, that follow the stack pointer.
const PASSES: usize = 16;

/// How far a function can go on after a `finally` part.
const FINALLY_JUMP: uintb = 0x4000;

/// Rounds of a push loop, at most.
const ROUNDS: i64 = 1 << 12;

/// Is the image read under `x86delphi.cspec`?
pub fn applies(arch: &Architecture) -> bool {
    arch.archid.starts_with("x86:LE:32:") && arch.archid.ends_with(":borlanddelphi")
}

/// The addresses of the pops after the direct call of `entry` at `call_at` that remove its
/// arguments: as many as the stack words that the callee touches and its returns leave. An
/// instruction that uses the result may come first (`call f; shl eax,2; pop ecx`).
pub(crate) fn argument_pops(arch: &Architecture, entry: &Address, call_at: &Address) -> Range<uintb> {
    let Some(space) = call_at.get_space().filter(|_| applies(arch)) else { return 0..0 };
    let words = purge::words_left(arch, entry) as usize;
    let mut at = call_at.get_offset();
    let mut start = None;
    for step in 0..=words + BEFORE_POPS {
        let Some(instruction) = purge::decode(arch, space, at).filter(|_| words > 0) else { break };
        let next = at.wrapping_add(instruction.1);
        match purge::stack_use(arch, &instruction) {
            _ if step == 0 => {}
            purge::StackUse::Keeps if start.is_none() => {}
            purge::StackUse::PopsRegister if start.is_none_or(|start| at.wrapping_sub(start) < words as uintb) => {
                start = start.or(Some(at));
            }
            _ => break,
        }
        at = next;
    }
    start.map_or(0..0, |start| start..at)
}

/// The extra pop that the returns of the callee `entry` state.
pub(crate) fn callee_pop(arch: &Architecture, entry: &Address) -> Option<int4> {
    applies(arch).then(|| purge::callee_return_pop(arch, entry)).flatten().map(|pop| pop as int4 + 4)
}

/// Where the `ret` at `at` goes, if it ends the `finally` part of a `try`. The handler
/// that the `try` registered follows that `ret`, and the last code address pushed before
/// it is the one where the function goes on. `pushed` has the address of each push of a
/// constant, with the constant.
pub(crate) fn after_finally(pushed: &[(uintb, uintb)], at: uintb) -> Option<uintb> {
    let after = |to: uintb| to.wrapping_sub(at);
    if !pushed.iter().any(|&(_, to)| after(to) == 1) {
        return None;
    }
    let ahead = pushed.iter().filter(|&&(from, to)| from < at && (2..FINALLY_JUMP).contains(&after(to)));
    ahead.max_by_key(|&&(from, _)| from).map(|&(_, to)| to)
}

/// What an operation does to the stack pointer.
enum Move {
    By(i64),
    /// `add esp,n`, which removes words and keeps none.
    Frees(i64),
    /// The call of this index, by what its callee pops.
    Call(int4),
    /// It is copied into the frame pointer.
    SetsFrame,
    /// It is loaded from the frame pointer.
    FromFrame,
    Unknown,
}

/// The stack pointer at the start of each block, at its end and at its frame copy, from the
/// entry's value.
#[derive(Default)]
struct Depths {
    start: BTreeMap<BlockId, i64>,
    end: BTreeMap<BlockId, i64>,
    frame: Option<i64>,
    /// The `ret` of each `finally` part, with the block it goes to.
    jumps: Vec<(BlockId, BlockId)>,
    /// The block and the place in its moves of each `try`'s first push, with the block of the
    /// `ret` that ends its `finally` part. That `ret` leaves the stack as it was there.
    tries: Vec<(BlockId, usize, BlockId)>,
    /// Two paths disagree, as at a loop of pushes: nothing here can be trusted.
    conflict: bool,
}

/// Give each call of a function whose model leaves its extra pop unknown the one its
/// callee's returns state, else the one the function's own balance leaves for it.
///
/// Elsewhere what the returns state counts only where it is known for every call of the
/// function; here every callee releases its own arguments. A call whose caller removes more
/// after it keeps an unknown pop in its prototype, which bounds its arguments.
pub(crate) fn settle_pops(data: &mut Funcdata, stack_pointer: &Address) {
    if !data.get_arch().delphi_register {
        return;
    }
    let stated = |call: int4| {
        let call = data.get_call_specs(call);
        match call.get_extra_pop() {
            EXTRAPOP_UNKNOWN => purge::PopEvidence::of_call(call).extra_pop(),
            pop => Some(pop),
        }
    };
    let balanced = balanced_pops(data, stack_pointer, stated);
    let pops: Vec<_> = (0..data.num_calls()).map(|call| stated(call).or_else(|| balanced.get(&call).copied())).collect();
    for (call, pop) in pops.into_iter().enumerate() {
        let call = data.get_call_specs_mut(call as int4);
        if call.get_extra_pop() != EXTRAPOP_UNKNOWN {
            continue;
        }
        call.set_effective_extra_pop(pop.unwrap_or(EXTRAPOP_UNKNOWN));
        if let Some(pop) = pop.filter(|_| call.caller_cleanup() == 0) {
            call.proto_mut().set_extra_pop(pop);
        }
    }
}

/// The extra pop of each call that states none, by its index, where the rest of the function
/// tells it. A callee releases its arguments, one called through a class's table too, so at
/// a return the stack pointer has the entry's value again; read back from there, it is known
/// after the last such call, and read from the entry, before the first.
///
/// `stated` gives what is known of a call's pop. The p-code is the lifter's.
fn balanced_pops(
    data: &Funcdata,
    stack_pointer: &Address,
    stated: impl Fn(int4) -> Option<int4>,
) -> BTreeMap<int4, int4> {
    let mut pops: BTreeMap<int4, i64> = BTreeMap::new();
    if !data.get_arch().delphi_register || (0..data.num_calls()).all(|call| stated(call).is_some()) {
        return BTreeMap::new();
    }
    let blocks: Vec<BlockId> = (0..data.bblocks_get_size()).map(|i| data.bblocks_get_block(i)).collect();
    let at = |op: OpId| data.obank().get(op).map(|op| op.get_addr().get_offset());
    let is_load = |op: &OpId| data.obank().get(*op).is_some_and(|op| op.code() == OpCode::CPUI_LOAD);
    let moves_of = |block| -> (Vec<Option<uintb>>, Vec<Move>) {
        let ops: Vec<OpId> = data.bb_ops(block);
        let loads: Vec<_> = ops.iter().copied().filter(is_load).map(at).collect();
        let step = |&op: &OpId| match stack_move(data, stack_pointer, op)? {
            Move::By(amount) if amount > 0 && !loads.contains(&at(op)) => Some(Move::Frees(amount)),
            step => Some(step),
        };
        ops.iter().filter_map(|op| Some((at(*op), step(op)?))).unzip()
    };
    let (places, moves): (Vec<_>, Vec<_>) = blocks.iter().map(|&block| moves_of(block)).collect();
    // `push imm` may copy the constant first.
    let constant = |op: OpId| {
        let op = data.obank().get(op)?;
        let slot = match op.code() {
            OpCode::CPUI_COPY => 0,
            OpCode::CPUI_STORE => 2,
            _ => return None,
        };
        literal(data, op.get_in(slot)?).map(|value| (op.get_addr().get_offset(), uintb::from(value as u32)))
    };
    let pushed: Vec<_> = blocks.iter().flat_map(|&block| data.bb_ops(block)).filter_map(constant).collect();
    let mut depths = Depths::default();
    for &block in &blocks {
        if data.bblocks_ref().block(block).is_entry_point() {
            depths.start.insert(block, 0);
        }
        let Some(at) = data.bb_op_tail(block).and_then(|op| data.obank().get(op)).map(|op| op.get_addr()) else { continue };
        let ops: Vec<OpId> = data.bb_ops(block);
        let is = |op: OpId, code| data.obank().get(op).is_some_and(|op| op.code() == code && op.get_addr() == at);
        let Some(load) = ops.iter().position(|&op| is(op, OpCode::CPUI_LOAD)) else { continue };
        // The `ret` of a `finally` part may be a branch by now (`kuna_pushedjump`).
        if let Some(next) = after_finally(&pushed, at.get_offset()) {
            let starts = |&&block: &&BlockId| data.bblocks_block_start(block).get_offset() == next;
            depths.jumps.extend(blocks.iter().find(starts).map(|&next| (block, next)));
            // `push ebp; push handler; push fs:[eax]`, where the handler follows the `ret`.
            let handler = pushed.iter().find(|&&(_, to)| to == at.get_offset().wrapping_add(1)).map(|push| push.0);
            for (i, places) in places.iter().enumerate() {
                let Some(push) = places.iter().position(|&place| place == handler).filter(|&push| push > 0) else { continue };
                if moves[i][push - 1..].iter().take_while(|step| matches!(step, Move::By(-4))).count() >= 3 {
                    depths.tries.push((blocks[i], push - 1, block));
                }
            }
        } else if is(ops[ops.len() - 1], OpCode::CPUI_RETURN) {
            // A `ret`, not a jump to another function or the end of a path that cannot return.
            let released = ops[load..].iter().filter_map(|&op| match stack_move(data, stack_pointer, op)? {
                Move::By(amount) => Some(amount),
                _ => None,
            });
            depths.end.insert(block, released.sum());
        }
    }
    let count = |depths: &Depths, pops: &BTreeMap<int4, i64>| (depths.start.len(), depths.end.len(), pops.len());
    for _ in 0..PASSES {
        let known = count(&depths, &pops);
        for i in (0..blocks.len()).chain((0..blocks.len()).rev()) {
            solve_block(data, blocks[i], &moves[i], &stated, &mut depths, &mut pops);
        }
        if depths.conflict || known == count(&depths, &pops) {
            break;
        }
    }
    if depths.conflict {
        return BTreeMap::new();
    }
    let valid = |pop: i64| (4..=purge::MAX_EXTRAPOP as i64).contains(&pop) && pop % 4 == 0;
    if !pops.values().all(|&pop| valid(pop)) {
        return BTreeMap::new();
    }
    pops.into_iter().map(|(call, pop)| (call, pop as int4)).collect()
}

/// Follow the stack pointer through `block` from both ends, and settle the call where the
/// two meet.
fn solve_block(
    data: &Funcdata,
    block: BlockId,
    moves: &[Move],
    stated: &impl Fn(int4) -> Option<int4>,
    depths: &mut Depths,
    pops: &mut BTreeMap<int4, i64>,
) {
    let mut before = Vec::with_capacity(moves.len() + 1);
    let mut depth = depths.start.get(&block).copied();
    before.push(depth);
    for step in moves {
        depth = match *step {
            Move::By(amount) | Move::Frees(amount) => depth.map(|depth| depth + amount),
            Move::Call(call) => {
                let pop = stated(call).map(i64::from).or_else(|| pops.get(&call).copied());
                depth.zip(pop).map(|(depth, pop)| depth + pop)
            }
            Move::SetsFrame => {
                depths.conflict |= depths.frame.zip(depth).is_some_and(|(old, new)| old != new);
                depths.frame = depths.frame.or(depth);
                depth
            }
            Move::FromFrame => depths.frame,
            Move::Unknown => None,
        };
        before.push(depth);
    }
    for &(_, at, last) in depths.tries.iter().filter(|a_try| a_try.0 == block) {
        if let Some(outside) = before[at] {
            let old = *depths.end.entry(last).or_insert(outside);
            depths.conflict |= old != outside;
        }
    }
    let graph = data.bblocks_ref().block(block);
    if let Some(end) = depth {
        let old = *depths.end.entry(block).or_insert(end);
        depths.conflict |= old != end;
    }
    let mut depth = depths.end.get(&block).copied();
    if let Some(end) = depth {
        let jumps = depths.jumps.iter().filter(|jump| jump.0 == block).map(|jump| jump.1);
        for next in (0..graph.size_out()).map(|i| graph.get_out(i)).chain(jumps) {
            let old = *depths.start.entry(next).or_insert(end);
            depths.conflict |= old != end;
        }
    }
    for (i, step) in moves.iter().enumerate().rev() {
        depth = match *step {
            Move::By(amount) | Move::Frees(amount) => depth.map(|depth| depth - amount),
            Move::Call(call) => match stated(call).map(i64::from).or_else(|| pops.get(&call).copied()) {
                Some(pop) => depth.map(|depth| depth - pop),
                None => {
                    let solved = before[i].zip(depth).map(|(from, to)| to - from);
                    if let Some(pop) = solved.filter(|&pop| !splits_pushes(moves, i, pop)) {
                        pops.insert(call, pop);
                    }
                    before[i]
                }
            },
            Move::SetsFrame => depth,
            Move::FromFrame | Move::Unknown => before[i],
        };
    }
    if let Some(start) = depth {
        let old = *depths.start.entry(block).or_insert(start);
        depths.conflict |= old != start;
        let jumps = depths.jumps.iter().filter(|jump| jump.1 == block).map(|jump| jump.0);
        for last in (0..graph.size_in()).map(|i| graph.get_in(i)).chain(jumps) {
            let old = *depths.end.entry(last).or_insert(start);
            depths.conflict |= old != start;
        }
    }
}

/// Would a pop of `pop` at the call `moves[i]` leave some of the words pushed for it to an
/// `add esp,n` right behind it? A callee takes all its arguments or none, so such a function
/// is not entered with a balanced stack (the runtime's raise notifiers, which drop their own
/// return address). The call's push of its return address counts on both sides.
fn splits_pushes(moves: &[Move], i: usize, pop: i64) -> bool {
    let pushed = 4 * moves[..i].iter().rev().take_while(|step| matches!(step, Move::By(-4))).count() as i64;
    matches!(moves.get(i + 1), Some(Move::Frees(_))) && (5..pushed).contains(&pop)
}

fn stack_move(data: &Funcdata, stack_pointer: &Address, op: OpId) -> Option<Move> {
    // EBP follows ESP in the register space.
    let frame_pointer = stack_pointer + 4;
    let holds = |vn: Option<VarnodeId>, register: &Address| {
        vn.and_then(|vn| data.vbank().get(vn)).is_some_and(|vn| vn.get_addr() == register && vn.get_size() == 4)
    };
    if let Some(call) = data.get_call_specs_index(op) {
        return Some(Move::Call(call));
    }
    let op = data.obank().get(op)?;
    let from_stack = holds(op.get_in(0), stack_pointer);
    if holds(op.get_out(), &frame_pointer) {
        return (op.code() == OpCode::CPUI_COPY && from_stack).then_some(Move::SetsFrame);
    }
    if !holds(op.get_out(), stack_pointer) {
        return None;
    }
    let amount = op.get_in(1).and_then(|vn| literal(data, vn));
    Some(match (op.code(), amount) {
        (OpCode::CPUI_INT_ADD, Some(amount)) if from_stack => Move::By(amount),
        (OpCode::CPUI_INT_SUB, Some(amount)) if from_stack => Move::By(-amount),
        (OpCode::CPUI_COPY, _) if holds(op.get_in(0), &frame_pointer) => Move::FromFrame,
        _ => Move::Unknown,
    })
}

/// The end of the stack words of `call`, from its callee's entry, that its caller removes
/// after it. The callee reads every one of them.
pub(crate) fn removed_end(call: &FuncCallSpecs) -> Option<i64> {
    let pops = call.argument_pops();
    let pop = Some(call.get_effective_extra_pop()).filter(|&pop| pop != EXTRAPOP_UNKNOWN && !pops.is_empty())?;
    // `pop ecx` is one byte.
    Some(i64::from(pop) + 4 * (pops.end - pops.start) as i64)
}

/// The addresses of the pops that remove the arguments of the calls of a function, in order.
pub(crate) fn argument_removals(data: &Funcdata) -> Vec<Range<uintb>> {
    if !data.get_arch().delphi_register {
        return Vec::new();
    }
    let pops = data.call_specs().iter().map(|call| call.argument_pops().clone());
    let mut removals: Vec<_> = pops.filter(|pops| !pops.is_empty()).collect();
    removals.sort_by_key(|pops| pops.start);
    removals
}

/// Can `vn`, a register at a call, hold an argument that its caller has just removed from
/// the stack after an earlier call? `removals` is [`argument_removals`].
pub(crate) fn holds_removed_argument(data: &Funcdata, removals: &[Range<uintb>], vn: VarnodeId) -> bool {
    if removals.is_empty() {
        return false;
    }
    let removes = |at: uintb| {
        let after = removals.partition_point(|pops| pops.start <= at);
        after > 0 && removals[after - 1].contains(&at)
    };
    let mut trace = vec![vn];
    let mut next = 0;
    while let Some(&vn) = trace.get(next).filter(|_| next < TRACE) {
        next += 1;
        let Some(op) = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|op| data.obank().get(op)) else { continue };
        let at = op.get_addr().get_offset();
        match op.code() {
            OpCode::CPUI_LOAD | OpCode::CPUI_COPY if removes(at) => return true,
            OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL => {
                trace.extend((0..op.num_input()).filter_map(|i| op.get_in(i)));
            }
            _ => {}
        }
    }
    false
}

/// For the merge `merge` of the stack pointer at the head of a one-block loop of pushes
/// that a constant counts down: the slot of the value from before the loop, and what the
/// last round's value adds to it.
pub(crate) fn last_push_round(data: &Funcdata, merge: OpId) -> Option<(int4, int4)> {
    if !data.get_arch().delphi_register {
        return None;
    }
    let (before, pushed) = loop_step(data, merge)?;
    let head = data.obank().get(merge)?.get_parent()?;
    let exit = data.obank().get(data.bb_op_tail(head)?).filter(|op| op.code() == OpCode::CPUI_CBRANCH)?;
    let test = defined_by(data, exit.get_in(1)?)?;
    let leaves_when_equal = match test.code() {
        OpCode::CPUI_INT_EQUAL => true,
        OpCode::CPUI_INT_NOTEQUAL => false,
        _ => return None,
    } ^ exit.is_boolean_flip()
        ^ (data.bblocks_ref().block(head).get_true_out() == head);
    let (counter, ahead) = base_of(data, test.get_in(0)?)?;
    let last = literal(data, test.get_in(1)?)? - ahead;
    let (start, step) = loop_step(data, counter)?;
    let counter = data.obank().get(counter)?;
    let rounds = literal(data, counter.get_in(start)?)? - last;
    let counted = leaves_when_equal && step == -1 && counter.get_parent() == Some(head);
    (counted && pushed < 0 && (0..ROUNDS).contains(&rounds)).then_some((before, (pushed * rounds) as int4))
}

fn defined_by(data: &Funcdata, vn: VarnodeId) -> Option<&crate::op::PcodeOp> {
    data.obank().get(data.vbank().get(vn)?.get_def()?)
}

fn literal(data: &Funcdata, vn: VarnodeId) -> Option<i64> {
    crate::kuna_bejoin::literal_value(data, vn, 8).map(|value| i64::from(value as u32 as i32))
}

/// The merge that `vn` is a constant above, and the constant.
fn base_of(data: &Funcdata, mut vn: VarnodeId) -> Option<(OpId, i64)> {
    let mut above = 0;
    for _ in 0..TRACE {
        let op = defined_by(data, vn)?;
        above += match op.code() {
            OpCode::CPUI_MULTIEQUAL => return Some((data.vbank().get(vn)?.get_def()?, above)),
            OpCode::CPUI_COPY => 0,
            OpCode::CPUI_INT_ADD => literal(data, op.get_in(1)?)?,
            OpCode::CPUI_INT_SUB => -literal(data, op.get_in(1)?)?,
            _ => return None,
        };
        vn = op.get_in(0)?;
    }
    None
}

/// For a merge of a value from before a loop with the one each round leaves: the slot of
/// the first, and what a round adds.
fn loop_step(data: &Funcdata, merge: OpId) -> Option<(int4, i64)> {
    let op = data.obank().get(merge).filter(|op| op.code() == OpCode::CPUI_MULTIEQUAL && op.num_input() == 2)?;
    (0..2).find_map(|slot| {
        let (base, step) = base_of(data, op.get_in(slot)?)?;
        (base == merge).then_some((1 - slot, step))
    })
}

#[cfg(test)]
mod tests {
    use super::{after_finally, splits_pushes, Move};

    /// The `ret` of a `finally` part has its handler behind it, and goes to the last code
    /// address pushed before it, near or far.
    #[test]
    fn a_finally_part_returns_to_the_address_pushed_for_it() {
        let handler = (0x1010, 0x1051);
        assert_eq!(after_finally(&[handler, (0x1040, 0x1058)], 0x1050), Some(0x1058));
        assert_eq!(after_finally(&[handler, (0x1030, 0x1200), (0x1038, 0xffff_ffff)], 0x1050), Some(0x1200));
        assert_eq!(after_finally(&[(0x1040, 0x1058)], 0x1050), None);
        assert_eq!(after_finally(&[handler], 0x1050), None);
        assert_eq!(after_finally(&[], 0x1050), None);
    }

    /// `push 1; push 2; call [p]; add esp,4` does not tell what the callee took; a frame
    /// freed behind the call, or a register restored, does. The last push is the call's.
    #[test]
    fn a_callee_takes_all_the_words_pushed_for_it() {
        let call = |before: &[i64], after: Move| {
            let mut moves: Vec<Move> = before.iter().map(|&amount| Move::By(amount)).collect();
            moves.extend([Move::Call(0), after]);
            moves
        };
        assert!(splits_pushes(&call(&[-4, -4, -4], Move::Frees(4)), 3, 8));
        assert!(!splits_pushes(&call(&[-4, -4, -4], Move::Frees(8)), 3, 4));
        assert!(!splits_pushes(&call(&[-4, -8, -4, -4], Move::Frees(8)), 4, 8));
        assert!(!splits_pushes(&call(&[-4, -4, -4], Move::By(4)), 3, 8));
    }
}
