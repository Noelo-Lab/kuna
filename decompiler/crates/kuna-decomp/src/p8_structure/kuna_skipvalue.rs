//! (kuna `threadguard`) Read a loop's result from memory on both ways past the loop.
//!
//! In `head = 0; tail = &head; for (; p; p = p->next) { ...; *tail = q; tail =
//! &q->next; } use(head)` the loop writes `head` through a pointer, so gcc loads it
//! after the loop, but on the edge that skips the loop it knows `head` and passes 0:
//! `if (p) { do ... while (p); r = head; } else r = 0; use(r)`. The copy on the
//! loop's exit edge then keeps the guard and the bottom test.
//!
//! [`find`] takes a MULTIEQUAL of the block where a loop's own guard and its tests
//! meet, whose inputs from the loop are one value `w` in memory, and whose input from
//! the guard equals what that memory held before the loop, still the last write of it
//! at the end of the guard. The MULTIEQUAL becomes a COPY of the memory's own
//! MULTIEQUAL. Each edge gives it the value it did before, no op moves past another,
//! and a guard that passes any other value, or an op between the loop and the
//! block, is left alone. So is a value still read after the memory is written again
//! ([`held_over_write`]): it needs a variable of its own, and merging that with the
//! memory's MULTIEQUAL would print a store the program does not make.

use std::collections::{HashMap, HashSet};

use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_exitjoin::Loops;
use crate::p8_structure::kuna_threadguard::{code, equal, multiequals, outside_ex, storage_at, Skipped};

/// `phi` of `block` takes `before` from in-edge `slot` and `after` from the others.
struct Join {
    phi: OpId,
    block: BlockId,
    slot: i32,
    before: VarnodeId,
    after: VarnodeId,
}

/// The value every input of `phi` but the one at `slot` has.
fn other_input(data: &Funcdata, phi: OpId, slot: i32) -> Option<VarnodeId> {
    let op = data.obank().get(phi)?;
    let mut others = (0..op.num_input()).filter(|&i| i != slot).map(|i| op.get_in(i));
    let first = others.next()??;
    others.all(|v| v == Some(first)).then_some(first)
}

/// The loop whose exit reaches `to` from the block `from`, itself or through empty
/// blocks, and the first block outside it on that way.
fn loop_exit(data: &Funcdata, loops: &Loops, from: BlockId, to: BlockId) -> Option<(usize, BlockId)> {
    // The empty blocks passed.
    const MAX_EMPTY: usize = 4;
    let g = data.bblocks_ref();
    let (mut from, mut exit) = (from, to);
    for _ in 0..=MAX_EMPTY {
        if let Some(comp) = loops.cycle_of(data, from) {
            return Some((comp, exit));
        }
        let block = g.block(from);
        if block.size_in() != 1
            || block.size_out() != 1
            || data.bb_ops(from).into_iter().any(|op| code(data, op) != OpCode::CPUI_BRANCH)
        {
            return None;
        }
        (from, exit) = (block.get_in(0), from);
    }
    None
}

/// Is `out`, or a copy of it, read after a write of `memory` that `from` reaches?
fn held_over_write(data: &Funcdata, from: BlockId, out: VarnodeId, memory: VarnodeId) -> bool {
    let g = data.bblocks_ref();
    // The blocks reached over an edge out of `start`.
    let reached = |start: BlockId| {
        let mut seen: HashSet<BlockId> = HashSet::new();
        let mut work = vec![start];
        while let Some(b) = work.pop() {
            work.extend((0..g.block(b).size_out()).map(|i| g.block(b).get_out(i)).filter(|&next| seen.insert(next)));
        }
        seen
    };
    // The place of an op; an INDIRECT writes at the op behind it that has the effect.
    let place = |op: OpId| {
        let block = data.obank().get(op)?.get_parent()?;
        let ops = data.bb_ops(block);
        let at = ops.iter().position(|&o| o == op)?;
        Some((block, at + ops[at..].iter().take_while(|&&o| code(data, o) == OpCode::CPUI_INDIRECT).count()))
    };
    let mut reads: Vec<(BlockId, usize)> = Vec::new();
    let mut values = vec![out];
    let mut next = 0;
    while let Some(&value) = values.get(next) {
        next += 1;
        let Some(value) = data.vbank().get(value) else { continue };
        for id in value.descend_iter() {
            let (Some(op), Some((block, at))) = (data.obank().get(id), place(id)) else { continue };
            if op.code() == OpCode::CPUI_MULTIEQUAL {
                // Read at the end of the block the value comes from.
                reads.extend(
                    (0..op.num_input())
                        .filter(|&i| op.get_in(i).is_some_and(|v| values.contains(&v)))
                        .map(|i| (g.block(block).get_in(i), usize::MAX)),
                );
                continue;
            }
            reads.push((block, at));
            if let Some(copy) = op.get_out().filter(|c| op.code() == OpCode::CPUI_COPY && !values.contains(c)) {
                values.push(copy);
            }
        }
    }
    let Some(memory) = data.vbank().get(memory) else { return true };
    let after = reached(from);
    data.vbank().iter_loc_space(memory.get_space()).any(|w| {
        let Some(write) = data.vbank().get(w).filter(|w| w.intersects(memory)) else { return false };
        let Some((block, at)) = write.get_def().filter(|&d| code(data, d) != OpCode::CPUI_MULTIEQUAL).and_then(&place) else {
            return false;
        };
        if block != from && !after.contains(&block) {
            return false;
        }
        let later = reached(block);
        reads.iter().any(|&(b, r)| later.contains(&b) || b == block && r > at)
    })
}

fn find(data: &Funcdata, loops: &Loops) -> Option<Join> {
    let g = data.bblocks_ref();
    let root = g.root?;
    let mut heads: HashMap<usize, Option<BlockId>> = HashMap::new();
    let blocks: Vec<BlockId> = (0..g.block(root).get_size()).map(|i| g.block(root).get_block(i)).collect();
    for &b in &blocks {
        let Some(comp) = loops.cycle_of(data, b) else { continue };
        let block = g.block(b);
        if (0..block.size_in()).any(|j| loops.cycle_of(data, block.get_in(j)) != Some(comp)) {
            heads.entry(comp).and_modify(|head| *head = None).or_insert(Some(b));
        }
    }
    for &t in &blocks {
        let block = g.block(t);
        if block.size_in() < 2 || loops.cycle_of(data, t).is_some() {
            continue;
        }
        // One way in from outside, all others from one loop.
        let exits: Vec<(usize, BlockId)> =
            (0..block.size_in()).filter_map(|j| loop_exit(data, loops, block.get_in(j), t)).collect();
        let Some(&(comp, _)) = exits.first() else { continue };
        if exits.len() + 1 != block.size_in() as usize || exits.iter().any(|&(c, _)| c != comp) {
            continue;
        }
        let exits: Vec<BlockId> = exits.into_iter().map(|(_, exit)| exit).collect();
        let phis: Vec<OpId> = multiequals(data, t);
        let Some(head) = heads.get(&comp).copied().flatten().filter(|_| !phis.is_empty()) else { continue };
        let Some(skipped) = Skipped::new(data, loops, comp, head, t, &exits) else { continue };
        let slot = block.get_in_index(skipped.x);
        for phi in phis {
            let Some(after) = other_input(data, phi, slot) else { continue };
            let op = data.obank().get(phi)?;
            let (Some(passed), Some(out)) = (op.get_in(slot), op.get_out()) else { continue };
            let result = out;
            let (memory, out) = (data.vbank().get(after)?, data.vbank().get(out)?);
            if !memory.is_addr_tied() || memory.is_volatile() || out.is_addr_tied() || out.get_size() != memory.get_size() {
                continue;
            }
            let Some(before) = skipped.value_before(data, after) else { continue };
            if before != passed
                && data.vbank().get(before).is_some_and(|b| b.get_addr() == memory.get_addr() && b.get_size() == memory.get_size())
                && storage_at(data, after, skipped.x) == Some(before)
                && equal(&outside_ex(data, passed), &outside_ex(data, before))
                && !held_over_write(data, t, result, after)
            {
                return Some(Join { phi, block: t, slot, before, after });
            }
        }
    }
    None
}

/// The MULTIEQUAL in `join.block` of the memory's values, made if there is none.
fn memory_phi(data: &mut Funcdata, join: &Join) -> Option<VarnodeId> {
    let present = multiequals(data, join.block).into_iter().find(|&phi| {
        data.obank().get(phi).is_some_and(|op| op.get_in(join.slot) == Some(join.before))
            && other_input(data, phi, join.slot) == Some(join.after)
    });
    if let Some(phi) = present {
        return data.obank().get(phi)?.get_out();
    }
    let (addr, size) = {
        let memory = data.vbank().get(join.after)?;
        (memory.get_addr().clone(), memory.get_size())
    };
    let old = data.obank().get(join.phi)?;
    let (count, at) = (old.num_input(), old.get_addr().clone());
    let phi = data.new_op(count, at);
    data.op_set_opcode(phi, crate::typeop::type_op_for(OpCode::CPUI_MULTIEQUAL));
    let out = data.new_varnode_out(size, &addr, phi).ok()?;
    let inputs: Vec<VarnodeId> = (0..count).map(|i| if i == join.slot { join.before } else { join.after }).collect();
    data.op_set_all_input(phi, &inputs).ok()?;
    data.op_insert_begin(phi, join.block);
    Some(out)
}

/// Give the joins of the function's loops one source. Returns how many changed.
pub(super) fn apply(data: &mut Funcdata) -> i32 {
    let Some(loops) = Loops::new(data) else { return 0 };
    let mut count = 0;
    while let Some(join) = find(data, &loops) {
        let Some(memory) = memory_phi(data, &join) else { break };
        data.op_uninsert(join.phi);
        data.op_set_opcode(join.phi, crate::typeop::type_op_for(OpCode::CPUI_COPY));
        if data.op_set_all_input(join.phi, &[memory]).is_err() {
            break;
        }
        // Behind the MULTIEQUALs of the block.
        let last = data.bb_ops(join.block).into_iter().take_while(|&op| code(data, op) == OpCode::CPUI_MULTIEQUAL).last();
        let Some(last) = last else { break };
        data.op_insert_after(join.phi, last);
        count += 1;
    }
    count
}
