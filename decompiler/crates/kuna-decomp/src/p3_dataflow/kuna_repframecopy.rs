//! Expand a `rep movs` that builds a by-value argument block, with a known
//! count, before the stack is heritaged.
//!
//! SLEIGH lifts a repeated string move as a loop inside the one instruction: a
//! head that leaves when the count register is zero, and a body that steps the
//! count down by one, moves one element and branches back. Heritage cannot see
//! which frame slots the walking pointer reaches. A by-value struct copied into
//! the outgoing area (`sub esp,N; mov edi,esp; rep movsd; call f`) then leaves
//! `f` without the arguments it builds, the slots it overwrites (an earlier
//! call's arguments and pushed return address) keep their old values, and a
//! pointer to the bottom of the frame makes every frame slot look aliased, so
//! earlier calls lose their pushed arguments too.
//!
//! On x86-32 (a 4-byte stack pointer), right after the first heritage pass,
//! which links the registers but not yet the stack, such a loop is replaced by
//! that many copies of its body, in order, so the expansion is exact,
//! overlapping moves included. A move qualifies when its count enters as the
//! same constant on every path, it copies at most [`MAX_ELEMENTS`] elements and
//! [`MAX_BYTES`] bytes upward, its destination is the stack pointer itself, and
//! the block is the outgoing arguments of the first call after it
//! ([`argument_block`]): nothing else takes the block's address, and that
//! callee reads into it or its pop releases it. A callee whose stack effect the
//! walk cannot settle still releases it when its reached returns pop the block
//! (`ret 0x20`), every one alike and none past the callee's own code (see
//! [`crate::p4_calls::kuna_calleepurge::callee_return_pop`]); what the caller
//! removes after the call does not count, since
//! it can be the caller's own locals or a later call's arguments. That pop is
//! then stated on the call, and an earlier call whose pushes the block reuses
//! (MSVC builds it over a deferred `__cdecl` cleanup) is stated to pop only its
//! return address, so the stack pointer solver places the block where the copy
//! put it, and the proven pops of the other calls are stated too. Such a block
//! is expanded only when that leaves every call with a stated or proven pop: a
//! pop the solver guesses for another call moves the block. A record copied into a
//! bottom-of-frame local before a register-argument or virtual call (Delphi's
//! `lea edi,[esp]; rep movsd`) stays a loop; expanded, its slots would read as
//! that call's stack arguments. When such a move reads the frame, the moves
//! that write the frame (the copy that built the struct) are expanded with it,
//! so its reads see their writes; it is left alone while any other store
//! reaches the frame through a pointer the stack pointer plus a constant does
//! not place, whose guards may not cover the slots the copies would read
//! directly. The copies' frame accesses become stack slots in the same pass
//! that turns pushes into them, before the stack's own first heritage.
//!
//! On x86-64 a move into a by-value parameter of a locked prototype becomes one
//! copy of all its bytes ([`by_value`]).

use std::collections::BTreeMap;

use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// The most elements a move may copy and still be expanded.
pub(crate) const MAX_ELEMENTS: u64 = 16;

/// The most bytes a move may copy and still be expanded.
pub(crate) const MAX_BYTES: u64 = 64;

/// The stack pointer width of the target whose moves are expanded, x86-32. On
/// x86-64 the copy leaves `RCX` zero and `RSI` at the source's end, which the
/// System V register trials of a call that follows read as arguments; there only
/// [`by_value`] rewrites a move, for a call whose prototype is locked.
const STACK_POINTER_BYTES: i32 = 4;

mod by_value;

/// One `rep movs` loop: `head` tests the count and leaves when it is zero,
/// `body` moves one element and branches back.
struct RepMove {
    head: BlockId,
    body: BlockId,
    /// Each head phi: its output and the value the body hands back.
    phis: Vec<(VarnodeId, VarnodeId)>,
    count: u64,
    store: OpId,
    reads_frame: bool,
    writes_frame: bool,
    /// An argument block: the destination is the stack pointer itself, and
    /// once [`argument_block`] has run, the next call takes the block.
    to_arguments: bool,
    /// The block leaves the head here.
    exit: BlockId,
    /// The bytes it copies.
    bytes: u64,
    /// The destination's stack pointer value and the copies of it on the way
    /// into the loop, when every entry agrees and the copy walks upward.
    base: Option<(VarnodeId, Vec<VarnodeId>)>,
    /// The values the head's phis take on the way in.
    entering: Vec<VarnodeId>,
    /// The head phis of the source and of the destination.
    pointers: Option<(VarnodeId, VarnodeId)>,
    /// The destination enters as the stack pointer itself.
    at_stack_pointer: bool,
}

fn defining(fd: &Funcdata, vn: VarnodeId) -> Option<&crate::op::PcodeOp> {
    fd.vbank().get(vn)?.get_def().and_then(|d| fd.obank().get(d))
}

/// The constant `vn` holds, folding pure operations on constants.
fn constant(fd: &Funcdata, vn: VarnodeId, depth: u32) -> Option<u64> {
    let v = fd.vbank().get(vn)?;
    if v.is_constant() {
        return Some(v.get_offset());
    }
    if depth == 0 {
        return None;
    }
    let op = defining(fd, vn)?;
    let size = v.get_size();
    if op.code() == OpCode::CPUI_COPY {
        return constant(fd, op.get_in(0)?, depth - 1);
    }
    let behavior = fd.get_arch().op_behavior(op.code())?;
    if behavior.is_special() || size > 8 {
        return None;
    }
    let input = op.get_in(0)?;
    let input_size = fd.vbank().get(input)?.get_size();
    let a = constant(fd, input, depth - 1)?;
    let result = if behavior.is_unary() {
        behavior.evaluate_unary(size, input_size, a).ok()?
    } else {
        let b = constant(fd, op.get_in(1)?, depth - 1)?;
        behavior.evaluate_binary(size, input_size, a, b).ok()?
    };
    Some(result & kuna_base::address::calc_mask(size))
}

/// Where [`frame_offset`] leaves a value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The stack pointer plus this constant.
    At(u64),
    /// The stack pointer plus a constant a call's adjustment of the stack
    /// pointer, not yet solved, makes unknown.
    Shifted,
    /// This phi, which is being resolved, plus this constant.
    Cycle(VarnodeId, u64),
    Unplaced,
}

/// The constant `vn` adds to the stack pointer `sp`, through copies,
/// constant additions and phis whose inputs agree.
fn frame_offset(fd: &Funcdata, sp: VarnodeId, vn: VarnodeId, visiting: &mut Vec<VarnodeId>, budget: &mut u32) -> Place {
    if vn == sp {
        return Place::At(0);
    }
    if *budget == 0 {
        return Place::Unplaced;
    }
    *budget -= 1;
    let Some(op) = defining(fd, vn) else { return Place::Unplaced };
    let size = fd.vbank().get(vn).map_or(0, |v| v.get_size());
    let shift = |place: Place, by: u64| match place {
        Place::At(o) => Place::At(o.wrapping_add(by) & kuna_base::address::calc_mask(size)),
        Place::Cycle(phi, o) => Place::Cycle(phi, o.wrapping_add(by) & kuna_base::address::calc_mask(size)),
        other => other,
    };
    match (op.code(), op.get_in(0), op.get_in(1)) {
        (OpCode::CPUI_COPY, Some(a), _) => frame_offset(fd, sp, a, visiting, budget),
        (OpCode::CPUI_INT_ADD, Some(a), Some(b)) => match (constant(fd, a, 8), constant(fd, b, 8)) {
            (_, Some(c)) => shift(frame_offset(fd, sp, a, visiting, budget), c),
            (Some(c), _) => shift(frame_offset(fd, sp, b, visiting, budget), c),
            _ => Place::Unplaced,
        },
        (OpCode::CPUI_INT_SUB, Some(a), Some(b)) => match constant(fd, b, 8) {
            Some(c) => shift(frame_offset(fd, sp, a, visiting, budget), c.wrapping_neg()),
            None => Place::Unplaced,
        },
        (OpCode::CPUI_INDIRECT, Some(a), _)
            if fd.vbank().get(vn).is_some_and(|v| fd.vbank().get(sp).is_some_and(|s| v.get_addr() == s.get_addr() && v.get_size() == s.get_size())) =>
        {
            match frame_offset(fd, sp, a, visiting, budget) {
                Place::At(_) | Place::Shifted => Place::Shifted,
                Place::Cycle(phi, 0) => Place::Cycle(phi, 0),
                _ => Place::Unplaced,
            }
        }
        (OpCode::CPUI_MULTIEQUAL, _, _) => {
            if visiting.contains(&vn) {
                return Place::Cycle(vn, 0);
            }
            visiting.push(vn);
            let mut found = Place::Cycle(vn, 0);
            for i in 0..op.num_input() {
                let Some(input) = op.get_in(i) else {
                    found = Place::Unplaced;
                    break;
                };
                match (frame_offset(fd, sp, input, visiting, budget), found) {
                    // Back at this phi, or at an outer one, unchanged.
                    (Place::Cycle(_, 0), _) => {}
                    (Place::At(o), Place::Cycle(..)) => found = Place::At(o),
                    (Place::At(o), Place::At(p)) if o == p => {}
                    (Place::Shifted, Place::Cycle(..)) => found = Place::Shifted,
                    _ => {
                        found = Place::Unplaced;
                        break;
                    }
                }
            }
            visiting.pop();
            found
        }
        _ => Place::Unplaced,
    }
}

/// Is `vn` the stack pointer `sp` plus a constant?
fn on_frame(fd: &Funcdata, sp: VarnodeId, vn: VarnodeId) -> bool {
    matches!(frame_offset(fd, sp, vn, &mut Vec::new(), &mut 256), Place::At(_) | Place::Shifted)
}

/// The value of the stack pointer register `vn` copies, and the copies on the
/// way, `vn` included.
fn stack_pointer_value(fd: &Funcdata, sp: VarnodeId, mut vn: VarnodeId) -> Option<(VarnodeId, Vec<VarnodeId>)> {
    let reg = fd.vbank().get(sp).map(|v| (v.get_addr().clone(), v.get_size()))?;
    let mut chain = Vec::new();
    for _ in 0..16 {
        let v = fd.vbank().get(vn)?;
        if *v.get_addr() == reg.0 && v.get_size() == reg.1 {
            return Some((vn, chain));
        }
        chain.push(vn);
        match defining(fd, vn) {
            Some(op) if op.code() == OpCode::CPUI_COPY => vn = op.get_in(0)?,
            _ => return None,
        }
    }
    None
}

/// The signed constant `vn` adds to `base`, through copies and constant
/// additions.
fn offset_from(fd: &Funcdata, base: VarnodeId, vn: VarnodeId) -> Option<i64> {
    let size = fd.vbank().get(vn)?.get_size();
    match frame_offset(fd, base, vn, &mut Vec::new(), &mut 256) {
        Place::At(o) => {
            let shift = 64 - 8 * size.clamp(1, 8) as u32;
            Some(((o << shift) as i64) >> shift)
        }
        _ => None,
    }
}

fn is_register(fd: &Funcdata, vn: VarnodeId, reg: &(kuna_base::address::Address, i32)) -> bool {
    fd.vbank().get(vn).is_some_and(|v| *v.get_addr() == reg.0 && v.get_size() == reg.1)
}

/// Does the address of a byte of the block `bytes` long at the stack pointer
/// value `base` reach anything but frame loads and stores, the stack pointer
/// and the values `allowed` that hand it to the move as its pointers? The
/// copies `chain` of the destination may only reach the move.
fn block_escapes(fd: &Funcdata, base: VarnodeId, bytes: i64, chain: &[VarnodeId], allowed: &[VarnodeId]) -> bool {
    let Some(reg) = fd.vbank().get(base).map(|v| (v.get_addr().clone(), v.get_size())) else { return true };
    let inside = |r: i64| (0..bytes).contains(&r);
    let only_addresses = |vn: VarnodeId| {
        allowed.contains(&vn)
            || fd.vbank().get(vn).is_some_and(|v| {
                v.descend_iter().all(|d| {
                    fd.obank().get(d).is_some_and(|o| {
                        let address = matches!(o.code(), OpCode::CPUI_LOAD | OpCode::CPUI_STORE)
                            && o.get_in(1) == Some(vn)
                            && o.get_in(2) != Some(vn);
                        address || (o.code() == OpCode::CPUI_COPY && o.get_out().is_some_and(|out| allowed.contains(&out)))
                    })
                })
            })
    };
    for &c in chain {
        let Some(v) = fd.vbank().get(c) else { return true };
        for d in v.descend_iter() {
            let Some(o) = fd.obank().get(d) else { return true };
            let into_chain = matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_INT_ADD)
                && o.get_out().is_some_and(|out| chain.contains(&out));
            if !into_chain && o.code() != OpCode::CPUI_MULTIEQUAL {
                return true;
            }
        }
    }
    let mut work = vec![(base, 0i64)];
    let mut seen: Vec<VarnodeId> = Vec::new();
    while let Some((v, r)) = work.pop() {
        if seen.contains(&v) {
            continue;
        }
        if seen.len() >= 512 {
            return true;
        }
        seen.push(v);
        let Some(node) = fd.vbank().get(v) else { return true };
        for d in node.descend_iter() {
            let Some(o) = fd.obank().get(d) else { return true };
            let out = o.get_out();
            match o.code() {
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE if o.get_in(1) == Some(v) && o.get_in(2) != Some(v) => {}
                OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL => {}
                OpCode::CPUI_COPY => match out {
                    Some(out) if is_register(fd, out, &reg) => work.push((out, r)),
                    Some(out) if allowed.contains(&out) => {}
                    _ if inside(r) => return true,
                    _ => {}
                },
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
                    let other = if o.get_in(0) == Some(v) { o.get_in(1) } else { o.get_in(0) };
                    let Some(c) = other.and_then(|x| constant(fd, x, 8)) else {
                        if inside(r) {
                            return true;
                        }
                        continue;
                    };
                    let c = c as u32 as i32 as i64;
                    let to = match o.code() {
                        OpCode::CPUI_INT_ADD => r + c,
                        _ if o.get_in(0) == Some(v) => r - c,
                        _ => {
                            if inside(r) {
                                return true;
                            }
                            continue;
                        }
                    };
                    match out {
                        Some(out) if is_register(fd, out, &reg) => work.push((out, to)),
                        Some(out) if only_addresses(out) => {}
                        _ if inside(to) => return true,
                        _ => {}
                    }
                }
                _ if inside(r) && !narrow(fd, o, reg.1) => return true,
                _ => {}
            }
        }
    }
    false
}

/// Can the result of `op` not hold an address `width` bytes wide (a flag, or
/// the low bits a parity test masks off)?
fn narrow(fd: &Funcdata, op: &crate::op::PcodeOp, width: i32) -> bool {
    if op.get_out().and_then(|o| fd.vbank().get(o)).is_some_and(|o| o.get_size() < width) {
        return true;
    }
    op.code() == OpCode::CPUI_INT_AND
        && (0..op.num_input()).filter_map(|i| op.get_in(i)).any(|x| constant(fd, x, 8).is_some_and(|c| c <= 0xffff))
}

/// The first call after `rep` along straight-line code, through the moves in
/// `moves`, its block and the blocks before it on the way.
fn next_call(fd: &Funcdata, rep: &RepMove, moves: &[RepMove]) -> Option<(BlockId, OpId, Vec<BlockId>)> {
    let graph = fd.bblocks_ref();
    let mut block = rep.exit;
    let mut path = Vec::new();
    for _ in 0..16 {
        let ops = fd.bb_ops(block);
        if let Some(&c) = ops.iter().find(|&&o| {
            fd.obank().get(o).is_some_and(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
        }) {
            return Some((block, c, path));
        }
        path.push(block);
        if let Some(m) = moves.iter().find(|m| m.head == block) {
            block = m.exit;
            continue;
        }
        let b = graph.block(block);
        if b.size_out() != 1 {
            return None;
        }
        block = b.get_out(0);
    }
    None
}

/// The bytes pushed between the stack pointer value `base` and the call at `at`, whose
/// push of the return address is among the ops `before` it.
fn pushed_since(fd: &Funcdata, base: VarnodeId, at: &kuna_base::address::Address, before: &[OpId]) -> Option<i64> {
    let reg = fd.vbank().get(base).map(|v| (v.get_addr().clone(), v.get_size()))?;
    let top = before.iter().rev().find_map(|&o| {
        let op = fd.obank().get(o)?;
        (op.get_addr() == at
            && matches!(op.code(), OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_ADD)
            && op.get_out().is_some_and(|out| is_register(fd, out, &reg)))
        .then(|| op.get_in(0))
        .flatten()
    })?;
    offset_from(fd, base, top).filter(|&offset| offset <= 0).map(|offset| -offset)
}

/// Is the block `rep` writes at the stack pointer the outgoing arguments of the
/// first call that follows it? The callee must read into the block, or pop
/// all of it (by its reached returns too, when `returned`); under a model
/// whose pop is stated, so may the caller's cleanup right after the call.
/// Every move in `moves` is passed through on the way.
fn argument_block(fd: &Funcdata, sp: VarnodeId, rep: &RepMove, moves: &[RepMove], returned: bool) -> bool {
    let Some((base, chain)) = rep.base.as_ref() else { return false };
    let bytes = rep.bytes as i64;
    let allowed: Vec<VarnodeId> = chain.iter().chain(rep.entering.iter()).copied().collect();
    if block_escapes(fd, *base, bytes, chain, &allowed) {
        return false;
    }
    let Some((block, call, path)) = next_call(fd, rep, moves) else { return false };
    let Some(call_op) = fd.obank().get(call) else { return false };
    let Some(reg) = fd.vbank().get(*base).map(|v| (v.get_addr().clone(), v.get_size())) else { return false };
    let ops = fd.bb_ops(block);
    let Some(position) = ops.iter().position(|&o| o == call) else { return false };
    let Some(pushed) = pushed_since(fd, *base, call_op.get_addr(), &ops[..position]) else { return false };
    let Some(fc) = (0..fd.num_calls()).map(|i| fd.get_call_specs(i)).find(|fc| fc.get_op() == call) else { return false };
    // A locked prototype that reads none of the block (Ghidra's `(void)` for a
    // by-value struct) makes every expanded store dead: the copy would vanish.
    if fc.is_input_locked() && !fc.is_dotdotdot() && !locked_inputs_read(fc, pushed, bytes) {
        return false;
    }
    if fc.callee_stack_arg_bytes().is_some_and(|s| i64::from(s.read) > pushed) {
        return true;
    }
    let stated = fc.get_extra_pop();
    let pop = if stated != crate::fspec::EXTRAPOP_UNKNOWN { Some(stated) } else { fc.callee_purge() };
    let returned = (returned && pop.is_none()).then(|| fc.callee_return_pop()).flatten();
    let Some(pop) = pop.map(|p| i64::from(p) - 4).or_else(|| returned.map(i64::from)) else { return false };
    if pop >= pushed + bytes {
        return true;
    }
    let unstated_model = fd.get_arch().default_fp().map(|m| m.get_extra_pop()) == Some(crate::fspec::EXTRAPOP_UNKNOWN);
    if stated == crate::fspec::EXTRAPOP_UNKNOWN || unstated_model {
        return false;
    }
    let Some(start) = offset_from(fd, sp, *base) else { return false };
    let mut until = None;
    for (i, &o) in ops.iter().enumerate().skip(position + 1) {
        let Some(op) = fd.obank().get(o) else { break };
        if op.is_call() || op.is_branch() {
            break;
        }
        if op.get_out().is_some_and(|out| is_register(fd, out, &reg) && offset_from(fd, sp, out).is_some_and(|at| at >= start + bytes)) {
            until = Some(i);
            break;
        }
    }
    let Some(until) = until else { return false };
    let window = path.iter().flat_map(|&b| fd.bb_ops(b)).chain(ops[..until].iter().copied());
    !window.into_iter().any(|id| reads_block(fd, sp, id, start, bytes))
}

/// Does a locked input of `fc` lie in the block, `pushed` bytes above the
/// return address and `bytes` long?
fn locked_inputs_read(fc: &crate::fspec::FuncCallSpecs, pushed: i64, bytes: i64) -> bool {
    let proto = fc.proto();
    (0..proto.num_params()).filter_map(|i| proto.get_param(i)).any(|param| {
        let addr = param.get_address();
        if !addr.get_space().is_some_and(|s| s.get_type() == kuna_base::space::spacetype::IPTR_SPACEBASE) {
            return false;
        }
        let at = i64::from(addr.get_offset() as u32 as i32) - i64::from(STACK_POINTER_BYTES);
        at < pushed + bytes && at + i64::from(param.get_size()) > pushed
    })
}

/// The pop to state on the call an argument block feeds, when only its
/// callee's reached returns release the block: the solver would otherwise
/// guess it, and an earlier call whose pushes the block reuses with it.
fn returns_pop(fd: &Funcdata, rep: &RepMove, moves: &[RepMove]) -> Option<(kuna_base::types::int4, i32)> {
    let (_, call, _) = next_call(fd, rep, moves)?;
    let i = (0..fd.num_calls()).find(|&i| fd.get_call_specs(i).get_op() == call)?;
    let fc = fd.get_call_specs(i);
    if fc.get_extra_pop() != crate::fspec::EXTRAPOP_UNKNOWN || fc.callee_purge().is_some() {
        return None;
    }
    if fc.callee_stack_arg_bytes().is_some() {
        return None;
    }
    let pop = fc.callee_return_pop()?;
    (u64::from(pop) >= rep.bytes).then(|| (i, pop as i32 + 4))
}

/// Does every call have a pop its prototype states, its returns prove or
/// state, or `stated` gives it?
fn settles(fd: &Funcdata, stated: &[(kuna_base::types::int4, i32)]) -> bool {
    let shared = crate::p4_calls::kuna_calleepurge::shares_cleanup(fd);
    (0..fd.num_calls()).all(|i| {
        let fc = fd.get_call_specs(i);
        stated.iter().any(|&(j, _)| j == i)
            || fc.get_extra_pop() != crate::fspec::EXTRAPOP_UNKNOWN
            || fc.callee_purge().is_some()
            || (!shared && fc.callee_return_immediate().is_some())
    })
}

/// Once the pops stated for argument blocks leave every call with a pop its
/// prototype states or its returns prove or state, state those too: they were
/// held back only while some call's pop was a guess, and the solver's guess
/// for an internal callee (it pops nothing) would move every slot after it.
fn settle_proven_pops(fd: &mut Funcdata) {
    let shared = crate::p4_calls::kuna_calleepurge::shares_cleanup(fd);
    for i in 0..fd.num_calls() {
        let fc = fd.get_call_specs(i);
        if fc.get_extra_pop() != crate::fspec::EXTRAPOP_UNKNOWN {
            continue;
        }
        if let Some(ep) = if shared { fc.callee_purge() } else { crate::p4_calls::kuna_calleepurge::PopEvidence::of_call(fc).extra_pop() } {
            fd.get_call_specs_mut(i).proto_mut().set_extra_pop(ep);
        }
    }
}

/// The earlier call whose pushes the argument block of `rep` reuses (MSVC
/// defers a `__cdecl` cleanup and builds the block over it: `call memcpy;
/// sub esp,0x14; rep movsd` for 32 bytes), when its prototype states no pop:
/// it pops only its return address. A purge its returns prove is applied only
/// once every call in the function has one, so it is stated here too, when
/// it agrees.
fn reused_call(fd: &Funcdata, rep: &RepMove) -> Option<kuna_base::types::int4> {
    let (base, _) = rep.base.as_ref()?;
    let (i, offset) = after_call(fd, *base)?;
    let fc = fd.get_call_specs(i);
    let unstated = fc.get_extra_pop() == crate::fspec::EXTRAPOP_UNKNOWN && crate::p4_calls::kuna_calleepurge::PopEvidence::of_call(fc).extra_pop().is_none_or(|p| p == 4);
    (unstated && offset < 0 && -offset < rep.bytes as i64).then_some(i)
}

/// The call whose unsettled pop the stack pointer `vn` was last adjusted by,
/// and how far below that call's stack pointer `vn` lies.
fn after_call(fd: &Funcdata, mut vn: VarnodeId) -> Option<(kuna_base::types::int4, i64)> {
    let mut offset = 0i64;
    for _ in 0..16 {
        let op = defining(fd, vn)?;
        let constant = |k| op.get_in(k).and_then(|c| fd.vbank().get(c)).filter(|c| c.is_constant()).map(|c| c.get_offset() as u32 as i32 as i64);
        match op.code() {
            OpCode::CPUI_COPY => vn = op.get_in(0)?,
            OpCode::CPUI_INT_ADD => {
                offset += constant(1)?;
                vn = op.get_in(0)?;
            }
            OpCode::CPUI_INT_SUB => {
                offset -= constant(1)?;
                vn = op.get_in(0)?;
            }
            OpCode::CPUI_INDIRECT => {
                let iop = fd.vbank().get(op.get_in(1)?)?;
                if iop.get_space().get_type() != kuna_base::space::spacetype::IPTR_IOP {
                    return None;
                }
                let call = crate::funcdata_varnode::op_iop_decode(iop.get_offset());
                let i = (0..fd.num_calls()).find(|&i| fd.get_call_specs(i).get_op() == call)?;
                return Some((i, offset));
            }
            _ => return None,
        }
    }
    None
}

/// Is `id` a LOAD the frame places at a byte of the `bytes` at frame offset
/// `start`? The caller reads a local back; it never reads an argument block.
fn reads_block(fd: &Funcdata, sp: VarnodeId, id: OpId, start: i64, bytes: i64) -> bool {
    let Some(op) = fd.obank().get(id).filter(|op| op.code() == OpCode::CPUI_LOAD) else { return false };
    let width = op.get_out().and_then(|o| fd.vbank().get(o)).map_or(1, |o| i64::from(o.get_size()));
    op.get_in(1).and_then(|p| offset_from(fd, sp, p)).is_some_and(|at| at < start + bytes && at + width > start)
}

/// Can `vn` be derived from the stack pointer `sp` at all?
fn from_frame(fd: &Funcdata, sp: VarnodeId, vn: VarnodeId) -> bool {
    let mut work = vec![vn];
    let mut seen: Vec<VarnodeId> = Vec::new();
    while let Some(v) = work.pop() {
        if v == sp {
            return true;
        }
        if seen.contains(&v) || seen.len() >= 256 {
            continue;
        }
        seen.push(v);
        let Some(op) = defining(fd, v) else { continue };
        if matches!(
            op.code(),
            OpCode::CPUI_COPY
                | OpCode::CPUI_INT_ADD
                | OpCode::CPUI_INT_SUB
                | OpCode::CPUI_PTRADD
                | OpCode::CPUI_PTRSUB
                | OpCode::CPUI_MULTIEQUAL
                | OpCode::CPUI_INDIRECT
                | OpCode::CPUI_INT_AND
                | OpCode::CPUI_INT_OR
                | OpCode::CPUI_INT_XOR
        ) {
            work.extend((0..op.num_input()).filter_map(|i| op.get_in(i)));
        }
    }
    false
}

/// The head phi whose output `vn` copies inside the loop body `body`.
fn entering_phi(fd: &Funcdata, entry: &BTreeMap<VarnodeId, Vec<VarnodeId>>, body: BlockId, mut vn: VarnodeId) -> Option<VarnodeId> {
    for _ in 0..8 {
        if entry.contains_key(&vn) {
            return Some(vn);
        }
        match defining(fd, vn) {
            Some(op) if op.code() == OpCode::CPUI_COPY && op.get_parent() == Some(body) => vn = op.get_in(0)?,
            _ => return None,
        }
    }
    None
}

/// The `rep movs` loop headed by `head`, if it is one with a constant count that
/// copies at most `max_elements` elements and `max_bytes` bytes and reads or writes
/// the frame.
fn rep_move(fd: &Funcdata, sp: VarnodeId, head: BlockId, max_elements: u64, max_bytes: u64) -> Option<RepMove> {
    let graph = fd.bblocks_ref();
    let h = graph.block(head);
    if h.size_in() < 2 || h.size_out() != 2 {
        return None;
    }
    let body = h.get_false_out();
    let exit = h.get_true_out();
    if body == head || exit == head || exit == body {
        return None;
    }
    let b = graph.block(body);
    if b.size_in() != 1 || b.size_out() != 1 || b.get_out(0) != head {
        return None;
    }
    let back = h.get_in_index(body);
    if back < 0 || (0..h.size_in()).filter(|&i| h.get_in(i) == body).count() != 1 {
        return None;
    }
    let head_ops = fd.bb_ops(head);
    let (&branch, rest) = head_ops.split_last()?;
    let (&test, phi_ops) = rest.split_last()?;
    let branch_op = fd.obank().get(branch)?;
    let test_op = fd.obank().get(test)?;
    if branch_op.code() != OpCode::CPUI_CBRANCH
        || branch_op.is_boolean_flip()
        || test_op.code() != OpCode::CPUI_INT_EQUAL
        || branch_op.get_in(1) != test_op.get_out()
    {
        return None;
    }
    let address = test_op.get_addr().clone();
    let mut phis = Vec::new();
    let mut entry: BTreeMap<VarnodeId, Vec<VarnodeId>> = BTreeMap::new();
    for &id in phi_ops {
        let op = fd.obank().get(id)?;
        if op.code() != OpCode::CPUI_MULTIEQUAL || op.num_input() != h.size_in() {
            return None;
        }
        let out = op.get_out()?;
        phis.push((out, op.get_in(back)?));
        let inputs = (0..op.num_input()).filter(|&i| i != back).map(|i| op.get_in(i)).collect::<Option<Vec<_>>>()?;
        entry.insert(out, inputs);
    }
    let zero = test_op.get_in(1).and_then(|v| fd.vbank().get(v))?;
    if !zero.is_constant() || zero.get_offset() != 0 {
        return None;
    }
    let counter = test_op.get_in(0)?;
    let &(_, stepped) = phis.iter().find(|p| p.0 == counter)?;
    let step = defining(fd, stepped)?;
    let size = fd.vbank().get(stepped)?.get_size();
    let decrement = match step.code() {
        OpCode::CPUI_INT_SUB => 1,
        OpCode::CPUI_INT_ADD => kuna_base::address::calc_mask(size),
        _ => return None,
    };
    if step.get_parent() != Some(body)
        || step.get_in(0) != Some(counter)
        || step.get_in(1).and_then(|v| constant(fd, v, 0)) != Some(decrement)
    {
        return None;
    }
    let counts: Vec<Option<u64>> = entry[&counter].iter().map(|&v| constant(fd, v, 8)).collect();
    let count = counts[0]?;
    if counts.iter().any(|&c| c != Some(count)) {
        return None;
    }
    let body_ops = fd.bb_ops(body);
    let (&last, ops) = body_ops.split_last()?;
    if fd.obank().get(last)?.code() != OpCode::CPUI_BRANCH || ops.len() > 64 {
        return None;
    }
    let sp_addr = fd.vbank().get(sp)?.get_addr().clone();
    let sp_size = fd.vbank().get(sp)?.get_size();
    let (mut loads, mut stores) = (Vec::new(), Vec::new());
    for &id in body_ops.iter() {
        let op = fd.obank().get(id)?;
        if *op.get_addr() != address {
            return None;
        }
        if id == last {
            continue;
        }
        match op.code() {
            OpCode::CPUI_LOAD => loads.push(id),
            OpCode::CPUI_STORE => stores.push(id),
            OpCode::CPUI_COPY => {}
            code if !op.is_call() && fd.get_arch().op_behavior(code).is_some_and(|b| !b.is_special()) => {}
            _ => return None,
        }
        if let Some(out) = op.get_out().and_then(|v| fd.vbank().get(v)) {
            if out.get_addr().overlap(0, &sp_addr, sp_size) >= 0 || sp_addr.overlap(0, out.get_addr(), out.get_size()) >= 0 {
                return None;
            }
        }
    }
    let (&[load], &[store]) = (loads.as_slice(), stores.as_slice()) else { return None };
    let element = fd.vbank().get(fd.obank().get(load)?.get_out()?)?.get_size() as u64;
    if fd.vbank().get(fd.obank().get(store)?.get_in(2)?)?.get_size() as u64 != element {
        return None;
    }
    if !(1..=max_elements).contains(&count) || count * element > max_bytes {
        return None;
    }
    let entering = |vn: VarnodeId| -> Option<&Vec<VarnodeId>> {
        let mut v = vn;
        for _ in 0..8 {
            if let Some(inputs) = entry.get(&v) {
                return Some(inputs);
            }
            match defining(fd, v) {
                Some(op) if op.code() == OpCode::CPUI_COPY && op.get_parent() == Some(body) => v = op.get_in(0)?,
                _ => return None,
            }
        }
        None
    };
    let sources = entering(fd.obank().get(load)?.get_in(1)?)?;
    let destinations = entering(fd.obank().get(store)?.get_in(1)?)?;
    let reads_frame = sources.iter().all(|&v| on_frame(fd, sp, v));
    let writes_frame = destinations.iter().all(|&v| on_frame(fd, sp, v));
    let bases: Vec<Option<(VarnodeId, Vec<VarnodeId>)>> =
        destinations.iter().map(|&v| stack_pointer_value(fd, sp, v)).collect();
    let to_arguments = bases.iter().all(Option::is_some);
    if !reads_frame && !writes_frame {
        return None;
    }
    let walker = entering_phi(fd, &entry, body, fd.obank().get(store)?.get_in(1)?);
    let reader = entering_phi(fd, &entry, body, fd.obank().get(load)?.get_in(1)?);
    let forward = phis.iter().any(|&(out, back)| {
        walker == Some(out) && offset_from(fd, out, back) == Some(element as i64)
    });
    let base = match bases.as_slice() {
        [Some(first), rest @ ..] if forward && rest.iter().all(|b| b.as_ref().map(|b| b.0) == Some(first.0)) => {
            let mut chain = first.1.clone();
            for b in rest.iter().flatten() {
                chain.extend(b.1.iter().copied());
            }
            Some((first.0, chain))
        }
        _ => None,
    };
    Some(RepMove {
        head,
        body,
        phis,
        count,
        store,
        reads_frame,
        writes_frame,
        to_arguments,
        exit,
        bytes: count * element,
        base,
        entering: entry.values().flatten().copied().collect(),
        pointers: reader.zip(walker),
        at_stack_pointer: to_arguments,
    })
}

/// Does a STORE outside `moves` reach the frame through a pointer the stack
/// pointer plus a constant does not place?
fn walks_frame(fd: &Funcdata, sp: VarnodeId, moves: &[RepMove]) -> bool {
    fd.obank().iter_code(OpCode::CPUI_STORE).any(|id| {
        if moves.iter().any(|m| m.store == id) {
            return false;
        }
        let Some(ptr) = fd.obank().get(id).and_then(|op| op.get_in(1)) else { return false };
        !on_frame(fd, sp, ptr) && from_frame(fd, sp, ptr)
    })
}

/// What each head phi holds after the move.
type Finals = BTreeMap<VarnodeId, VarnodeId>;

/// Append the body's ops to the head, once for each element.
fn repeat_body(fd: &mut Funcdata, rep: &RepMove, body: &[OpId]) -> kuna_base::error::KunaResult<Finals> {
    let mut current: BTreeMap<VarnodeId, VarnodeId> = rep.phis.iter().map(|p| (p.0, p.0)).collect();
    for _ in 0..rep.count {
        let mut produced: BTreeMap<VarnodeId, VarnodeId> = BTreeMap::new();
        for &id in body {
            let op = fd.obank().get(id).unwrap();
            let code = op.code();
            let address = op.get_addr().clone();
            let inputs: Vec<VarnodeId> = (0..op.num_input()).filter_map(|slot| op.get_in(slot)).collect();
            let output = op.get_out();
            let copy = fd.new_op(inputs.len() as i32, address);
            fd.op_set_opcode_code(copy, code);
            for (slot, input) in inputs.into_iter().enumerate() {
                let value = if let Some(&v) = produced.get(&input).or_else(|| current.get(&input)) {
                    v
                } else if let Some((size, value)) =
                    fd.vbank().get(input).filter(|v| v.is_constant()).map(|v| (v.get_size(), v.get_offset()))
                {
                    fd.new_constant(size, value)
                } else {
                    input
                };
                fd.op_set_input(copy, value, slot as i32)?;
            }
            if let Some(output) = output {
                let (size, addr, unique) = {
                    let v = fd.vbank().get(output).unwrap();
                    (v.get_size(), v.get_addr().clone(), v.get_space().get_type() == kuna_base::space::spacetype::IPTR_INTERNAL)
                };
                let value = if unique { fd.new_unique_out(size, copy)? } else { fd.new_varnode_out(size, &addr, copy)? };
                produced.insert(output, value);
            }
            fd.op_insert_end(copy, rep.head);
        }
        current = rep
            .phis
            .iter()
            .map(|&(out, back)| (out, produced.get(&back).or_else(|| current.get(&back)).copied().unwrap_or(back)))
            .collect();
    }
    Ok(current)
}

/// Replace the loop of `rep` by what `copy` appends to its head: the ops that move all
/// the bytes, given the loop's body.
fn expand(
    fd: &mut Funcdata,
    rep: &RepMove,
    copy: impl FnOnce(&mut Funcdata, &RepMove, &[OpId]) -> kuna_base::error::KunaResult<Finals>,
) -> kuna_base::error::KunaResult<()> {
    let body_ops = fd.bb_ops(rep.body);
    let body = &body_ops[..body_ops.len() - 1];
    let mut after: Vec<(VarnodeId, Vec<(OpId, i32)>)> = Vec::new();
    for &(out, _) in &rep.phis {
        let mut uses = Vec::new();
        for op in fd.vbank().get(out).map(|v| v.descend_iter().collect::<Vec<_>>()).unwrap_or_default() {
            let Some(o) = fd.obank().get(op) else { continue };
            if o.get_parent() == Some(rep.body) || o.get_parent() == Some(rep.head) {
                continue;
            }
            for slot in 0..o.num_input() {
                if o.get_in(slot) == Some(out) {
                    uses.push((op, slot));
                }
            }
        }
        after.push((out, uses));
    }
    let head = fd.bblocks_ref().block(rep.head);
    let to_body = (0..head.size_out()).find(|&i| head.get_out(i) == rep.body).unwrap();
    let test = fd
        .bb_op_tail(rep.head)
        .and_then(|b| fd.obank().get(b))
        .and_then(|b| b.get_in(1))
        .and_then(|t| fd.vbank().get(t))
        .and_then(|t| t.get_def());
    fd.branch_remove_internal(rep.head, to_body)?;
    if let Some(test) = test {
        fd.op_destroy(test);
    }
    fd.bblocks_mut().block_mut(rep.body).set_dead();
    fd.branch_remove_internal(rep.body, 0)?;
    let current = copy(fd, rep, body)?;
    for (out, uses) in after {
        let last = current[&out];
        for (op, slot) in uses {
            fd.op_set_input(op, last, slot)?;
        }
    }
    fd.block_remove_internal(rep.body, true)?;
    Ok(())
}

/// Expand every frame `rep movs` with a small known count, right after the
/// first heritage pass; the number expanded.
pub(crate) fn expand_all(fd: &mut Funcdata) -> i32 {
    expand_with(fd, true)
}

/// [`expand_all`], taking a block its callee's reached returns pop as that
/// call's arguments when `returned`, unless the pops that states leave another
/// call's pop a guess.
fn expand_with(fd: &mut Funcdata, returned: bool) -> i32 {
    if fd.get_heritage_pass() != 1
        || !fd.stack_store_guard()
        || fd.get_arch().index_alias_guard == super::kuna_indexaliasguard::LEVEL_OFF
    {
        return 0;
    }
    let Some(stack) = fd.get_arch().manage().get_stack_space().cloned() else { return 0 };
    let Some(sp) = fd.find_spacebase_input(&stack) else { return 0 };
    match fd.vbank().get(sp).map(|v| v.get_size()) {
        Some(STACK_POINTER_BYTES) => {}
        Some(by_value::STACK_POINTER_BYTES) => return by_value::copy_all(fd, sp),
        _ => return 0,
    }
    let mut found: Vec<RepMove> =
        (0..fd.bblocks_get_size()).filter_map(|i| rep_move(fd, sp, fd.bblocks_get_block(i), MAX_ELEMENTS, MAX_BYTES)).collect();
    if !found.iter().any(|m| m.to_arguments) {
        return 0;
    }
    let blocks: Vec<bool> =
        found.iter().map(|m| m.to_arguments && argument_block(fd, sp, m, &found, returned)).collect();
    for (m, keep) in found.iter_mut().zip(blocks) {
        m.to_arguments = keep;
    }
    if !found.iter().any(|m| m.to_arguments) {
        return 0;
    }
    let fed: Vec<OpId> = found
        .iter()
        .filter(|m| m.to_arguments && m.reads_frame)
        .filter_map(|m| next_call(fd, m, &found).map(|c| c.1))
        .collect();
    let feeds: Vec<bool> = found
        .iter()
        .map(|m| {
            !fed.is_empty()
                && m.writes_frame
                && (!m.at_stack_pointer || next_call(fd, m, &found).is_some_and(|c| fed.contains(&c.1)))
        })
        .collect();
    let mut moves: Vec<RepMove> =
        found.into_iter().zip(feeds).filter(|(m, feed)| m.to_arguments || *feed).map(|(m, _)| m).collect();
    while let Some(i) = moves.iter().position(|m| m.reads_frame && walks_frame(fd, sp, &moves)) {
        moves.remove(i);
        if !moves.iter().any(|m| m.to_arguments && m.reads_frame) {
            moves.retain(|m| m.to_arguments);
        }
    }
    let stated: Vec<(kuna_base::types::int4, i32)> = moves
        .iter()
        .filter(|m| m.to_arguments)
        .filter_map(|m| returns_pop(fd, m, &moves).map(|pop| (m, pop)))
        .flat_map(|(m, pop)| std::iter::once(pop).chain(reused_call(fd, m).map(|i| (i, 4))))
        .collect();
    if returned && !stated.is_empty() && !settles(fd, &stated) {
        return expand_with(fd, false);
    }
    let mut expanded = 0;
    for rep in &moves {
        if expand(fd, rep, repeat_body).is_err() {
            break;
        }
        expanded += 1;
    }
    if expanded as usize == moves.len() && !stated.is_empty() {
        for (i, pop) in stated {
            fd.get_call_specs_mut(i).proto_mut().set_extra_pop(pop);
        }
        settle_proven_pops(fd);
    }
    if expanded > 0 {
        fd.structure_reset();
    }
    expanded
}
