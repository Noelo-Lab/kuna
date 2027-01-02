//! A loop the function never leaves reads global memory, as a RETURN does.
//!
//! Heritage reads every persistent range at each RETURN, halts included, with
//! an `addrforce` COPY (`Heritage::guard_returns`), and that read is what keeps
//! a store to a global alive through `ActionDeadCode`.
//! A function that ends in a loop with no exit edge (`b .`, `for (;;) __WFI();`,
//! a firmware super-loop) has no RETURN, so a global it stores before or inside
//! that loop has no reader and the store is deleted: the AIRCR write of
//! `NVIC_SystemReset` vanishes in front of its `while (true) {}`. Memory written
//! there stays observable to interrupt handlers, DMA and other cores for as
//! long as the loop runs.
//!
//! [`exitless_loops`] finds each cycle of the basic-block graph that has no edge
//! out of it and the block through which it is entered. For each persistent
//! range the function writes, [`guard`] records that block, and renaming records
//! the range's value at the block's entry. Once renaming is done, [`mark`] makes
//! the writes behind that value `addrforce`, as the RETURN guard's COPY output
//! is: the store before the loop and the loop's own stores that the MULTIEQUALs
//! there join. No operation is added, so nothing prints and no block changes.
//! A read inside the loop is no substitute: it may only feed the loop's own
//! stores (`for (;;) *odr ^= 0x2000;`), a cycle with no other reader, or fold
//! into a constant once the store reaches it.

use std::collections::BTreeMap;

use kuna_base::address::Address;
use kuna_base::types::{int4, uint4};
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::FxHashSet;
use crate::varnode::varnode_flags;

/// The entry block of each strongly connected component of the basic-block
/// graph reached from the function's start block that holds a cycle and has no
/// edge out of it: the block through which a depth-first walk entered it.
pub(crate) fn exitless_loops(fd: &Funcdata) -> Vec<BlockId> {
    sink_heads(fd, &[])
}

/// A call after a loop may disappear with the loop's exit. If its sole
/// read of a global through INDIRECT takes
/// the stored register instead of the global now, early removal deletes
/// the store before `after_pruning` can see it.
pub(super) fn crosses_loop(fd: &Funcdata, copy: OpId, global: VarnodeId, marker: OpId) -> bool {
    let value = fd.vbank().get(global).expect("COPY output");
    if !value.is_persist() || !value.is_addr_tied() {
        return false;
    }
    let reader = fd.obank().get(marker).expect("marker");
    if reader.code() != OpCode::CPUI_INDIRECT || reader.is_indirect_store()
        || fd.lone_descend(global) != Some(marker)
    {
        return false;
    }
    let store = fd.obank().get(copy).expect("COPY").get_parent();
    let mut at = reader.get_parent();
    while let Some(bb) = at {
        if Some(bb) == store {
            break;
        }
        let block = fd.bblocks_ref().block(bb);
        if (0..block.size_in()).any(|i| block.is_back_edge_in(i)) {
            return true;
        }
        at = block.get_immed_dom();
    }
    false
}

/// A stack load can become constant after globals have already been
/// renamed. Removing the last exit also removes the RETURN that read the
/// globals. Recover the same reaching values as renaming: the header's
/// joins, then the last definition of each range on the dominator chain.
pub(super) fn after_pruning(fd: &mut Funcdata, changed: &[BlockId]) {
    if changed.is_empty() {
        return;
    }
    for head in sink_heads(fd, changed) {
        let mut seen = FxHashSet::default();
        let mut reaching = Vec::new();
        let mut block = Some(head);
        while let Some(bb) = block {
            let mut cursor = fd.bb_op_tail(bb);
            while let Some(id) = cursor {
                let op = fd.obank().get(id).expect("block operation");
                cursor = op.basic_neighbours().0;
                if bb == head && op.code() != OpCode::CPUI_MULTIEQUAL {
                    continue;
                }
                let Some(out) = op.get_out() else { continue };
                let v = fd.vbank().get(out).expect("operation output");
                if v.is_persist() && v.is_addr_tied() && !op.is_return_copy()
                    && seen.insert((v.get_space().get_index(), v.get_offset(), v.get_size()))
                {
                    reaching.push(out);
                }
            }
            block = fd.bblocks_ref().block(bb).get_immed_dom();
        }
        mark(fd, &reaching);
    }
}

/// With a nonempty filter, visit only cycles containing a pruned branch.
fn sink_heads(fd: &Funcdata, changed: &[BlockId]) -> Vec<BlockId> {
    let g = fd.bblocks_ref();
    let Some(root) = g.root else { return Vec::new() };
    let n = g.block(root).get_size() as usize;
    if n == 0 {
        return Vec::new();
    }
    let blocks: Vec<BlockId> = (0..n).map(|i| g.block(root).get_block(i as int4)).collect();
    if blocks.iter().enumerate().any(|(i, &b)| g.block(b).get_index() as usize != i) {
        return Vec::new();
    }
    let succ = |v: usize, e: int4| g.block(g.block(blocks[v]).get_out(e)).get_index() as usize;
    const UNSEEN: usize = usize::MAX;
    let mut order = vec![UNSEEN; n];
    let mut low = vec![0usize; n];
    let mut comp = vec![UNSEEN; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut walk: Vec<(usize, int4)> = Vec::new();
    let mut heads = Vec::new();
    let mut next = 0usize;
    order[0] = next;
    low[0] = next;
    next += 1;
    stack.push(0);
    walk.push((0, 0));
    while let Some(&(v, e)) = walk.last() {
        if e < g.block(blocks[v]).size_out() {
            walk.last_mut().expect("walk top").1 += 1;
            let w = succ(v, e);
            if order[w] == UNSEEN {
                order[w] = next;
                low[w] = next;
                next += 1;
                stack.push(w);
                walk.push((w, 0));
            } else if comp[w] == UNSEEN {
                low[v] = low[v].min(order[w]);
            }
            continue;
        }
        walk.pop();
        if let Some(&(p, _)) = walk.last() {
            low[p] = low[p].min(low[v]);
        }
        if low[v] != order[v] {
            continue;
        }
        let mut members = Vec::new();
        while let Some(w) = stack.pop() {
            comp[w] = v;
            members.push(w);
            if w == v {
                break;
            }
        }
        let mut cyclic = members.len() > 1;
        let mut sink = true;
        for &m in &members {
            for e in 0..g.block(blocks[m]).size_out() {
                let w = succ(m, e);
                if comp[w] != v {
                    sink = false;
                } else if w == m {
                    cyclic = true;
                }
            }
        }
        if sink && cyclic && (changed.is_empty() || members.iter().any(|&m| changed.contains(&blocks[m]))) {
            heads.push(blocks[v]);
        }
    }
    heads
}

/// Record each loop entry in `heads` as a block whose entry [`mark`] keeps the
/// range at `addr` alive at, when the range is persistent (`fl`) and the
/// function stores to it.
pub(crate) fn guard(
    fd: &Funcdata,
    heads: &[BlockId],
    fl: uint4,
    addr: &Address,
    write: &[VarnodeId],
    marks: &mut BTreeMap<usize, Vec<Address>>,
) {
    if heads.is_empty() || (fl & varnode_flags::persist) == 0 {
        return;
    }
    let stored = write.iter().any(|&vn| {
        fd.vbank()
            .get(vn)
            .and_then(|v| v.get_def())
            .and_then(|d| fd.obank().get(d))
            .is_some_and(|o| !o.is_marker() && !o.is_return_copy())
    });
    if !stored {
        return;
    }
    for &head in heads {
        let index = fd.bblocks_ref().block(head).get_index() as usize;
        marks.entry(index).or_default().push(addr.clone());
    }
}

/// Make the writes behind each value in `reaching`, the definitions renaming
/// had current at a marked block's entry, `addrforce`, which `ActionDeadCode`
/// keeps alive with what they read. A MULTIEQUAL is looked through to the
/// writes it joins rather than marked itself: the block holding it may do
/// nothing once dead code is gone, and removing that block drops it. An input
/// the function never wrote needs nothing.
///
/// An INDIRECT carries the value across a call, and the write in front of the call is
/// marked too. Otherwise copy propagation gives the INDIRECT the value that write
/// stores, and the write is left without a reader. A write that copies another
/// global is not lost that way, since a marker never takes another global. Marked,
/// it would take that value past the register it was read into, and the read would move
/// from its branch to where the global got the value ([`stores_a_global`]).
pub(crate) fn mark(fd: &mut Funcdata, reaching: &[VarnodeId]) {
    let mut seen: FxHashSet<(VarnodeId, bool)> = FxHashSet::default();
    // With each value: does a later call's INDIRECT carry it on?
    let mut work: Vec<(VarnodeId, bool)> = reaching.iter().map(|&vn| (vn, false)).collect();
    while let Some((vn, carried)) = work.pop() {
        if !seen.insert((vn, carried)) {
            continue;
        }
        let Some(def) = fd.vbank().get(vn).and_then(|v| v.get_def()) else { continue };
        let Some(op) = fd.obank().get(def) else { continue };
        if op.code() == OpCode::CPUI_MULTIEQUAL {
            work.extend((0..op.num_input()).filter_map(|i| op.get_in(i)).map(|v| (v, carried)));
            continue;
        }
        if op.code() == OpCode::CPUI_INDIRECT {
            if !op.is_indirect_creation() {
                work.extend(op.get_in(0).map(|v| (v, true)));
            }
            if carried {
                continue;
            }
        } else if carried && stores_a_global(fd, vn) {
            continue;
        }
        if let Some(v) = fd.vbank_mut().get_mut(vn) {
            v.set_addr_force();
        }
    }
}

/// Is `vn` written with an unchanged copy of a global? Registers may hold the value in
/// between, and wider: ARM reads a byte with a zero extension and stores the low byte.
/// Every step has to pass all bytes on in their place, so a value that was narrower on
/// the way, or is taken from higher bytes, is none. Such a store stays an operation of
/// its own that nothing moves.
fn stores_a_global(fd: &Funcdata, vn: VarnodeId) -> bool {
    let get = |v: VarnodeId| fd.vbank().get(v);
    let Some(size) = get(vn).map(|v| v.get_size()) else { return false };
    let mut at = vn;
    while let Some(op) = get(at).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) {
        let in_place = match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => true,
            OpCode::CPUI_SUBPIECE => op.get_in(1).and_then(get).is_some_and(|c| c.is_constant() && c.get_offset() == 0),
            _ => false,
        };
        let Some((from, v)) = op.get_in(0).filter(|_| in_place).and_then(|f| Some((f, get(f)?))) else { return false };
        if v.get_size() < size {
            return false;
        }
        if v.is_persist() {
            return v.get_size() == size;
        }
        at = from;
    }
    false
}
