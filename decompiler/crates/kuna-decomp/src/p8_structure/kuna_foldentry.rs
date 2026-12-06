//! (kuna) A fold is entered only at its entry.
//!
//! Every structuring rule collapses a set of components into one node, and
//! `BlockGraph::self_identify` then moves each edge that enters the set from
//! outside onto the new node.  For the first component, where the new node
//! starts, that is the same jump.  For any other component it is a different
//! one: the jump now lands at the start of the fold, and when its source also
//! jumps to the first component the two edges merge, so a conditional branch
//! has one successor left and its test prints nowhere.  The upstream rules never
//! build such a fold, since each requires the components after the first to be
//! entered only from inside it.  `self_identify` counts every edge it moves from
//! a later component ([`BlockGraph::side_entries`]), and a structuring that
//! moved one is not kept:
//!
//! * a debug build panics, so a test that reaches such a fold fails;
//! * the region structurer reports the structuring as failed, and the function
//!   is structured again by `CollapseStructure` from a fresh copy of the blocks;
//! * a `CollapseStructure` result that moved one is replaced by the structuring
//!   that prints every jump but a switch's own as a `goto` ([`mark_every_jump`]).

use crate::block::BlockGraph;
use crate::context::BlockId;
use crate::funcdata::Funcdata;

/// Is the structured `sblocks` free of moved entries?  A debug build panics when
/// it is not.
pub(crate) fn kept(data: &Funcdata, engine: &str) -> bool {
    let moved = data.sblocks_ref().side_entries;
    if moved == 0 {
        return true;
    }
    if cfg!(debug_assertions) {
        panic!(
            "{engine} moved {moved} jump(s) of {} into a fold that does not start at their target",
            data.get_name()
        );
    }
    false
}

/// Mark every out-edge of every component of `root` as a goto, except the edges
/// of a switch, which its cases print.
pub(crate) fn mark_every_jump(graph: &mut BlockGraph, root: BlockId) {
    let comps: Vec<BlockId> = graph.block(root).get_list().to_vec();
    for c in comps {
        if graph.block(c).is_switch_out() {
            continue;
        }
        for i in 0..graph.block(c).size_out() {
            let _ = graph.set_goto_branch(c, i);
        }
    }
}

#[cfg(test)]
#[path = "kuna_foldentry/tests.rs"]
mod tests;
