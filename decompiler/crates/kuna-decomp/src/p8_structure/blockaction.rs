//! Control-flow structuring and its IR actions.
//!
//! Schema precedence, loop ordering and goto-edge scoring determine emitted
//! control flow; their ordering must remain stable.
//!
//! Upstream anchors: `decompiler/cpp/blockaction.{cc,hh}`.

#![allow(clippy::needless_range_loop)] // C++ indexes by edge/path slot; preserve it

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::{int4, uint4};
use kuna_num::opcodes::OpCode;

use crate::block::{BlockGraph, BlockKind, BlockType};
use crate::context::BlockId;

// ===========================================================================
// FloatingEdge (blockaction.hh:31-39, blockaction.cc:27-38)
// ===========================================================================

/// \brief Class for holding an edge while the underlying graph is being
/// manipulated (C++ `FloatingEdge`).
///
/// The original FlowBlock nodes that define the end-points of the edge may get
/// collapsed, but the edge may still exist between higher-level components.  The
/// edge can still be retrieved via [`get_current_edge`](FloatingEdge::get_current_edge).
#[derive(Debug, Clone, Copy)]
pub struct FloatingEdge {
    /// Starting FlowBlock of the edge (C++ `FlowBlock *top`)
    top: BlockId,
    /// Ending FlowBlock of the edge (C++ `FlowBlock *bottom`)
    bottom: BlockId,
}

impl FloatingEdge {
    /// Construct given end points (C++ `FloatingEdge(FlowBlock*,FlowBlock*)`).
    pub fn new(t: BlockId, b: BlockId) -> FloatingEdge {
        FloatingEdge { top: t, bottom: b }
    }

    /// Get the starting FlowBlock (C++ `getTop`).
    pub fn get_top(&self) -> BlockId {
        self.top
    }
    /// Get the ending FlowBlock (C++ `getBottom`).
    pub fn get_bottom(&self) -> BlockId {
        self.bottom
    }

    /// Retrieve the current edge as a \e top FlowBlock and the index of the
    /// outgoing edge (C++ `FloatingEdge::getCurrentEdge`, `blockaction.cc:27`).
    ///
    /// If the end-points have been collapsed together, returns `(None, _)`.  The
    /// `top`/`bottom` nodes are updated to FlowBlocks in the current collapsed
    /// graph (`graph_id` is the containing BlockGraph node).  On success returns
    /// `(Some(top), outedge)` where `outedge` is the outgoing-edge index.
    pub fn get_current_edge(&mut self, graph: &BlockGraph, graph_id: BlockId) -> (Option<BlockId>, int4) {
        while graph.block(self.top).get_parent() != Some(graph_id) {
            // Move up through collapse hierarchy to current graph
            self.top = graph.block(self.top).get_parent().expect("getCurrentEdge: top parent");
        }
        while graph.block(self.bottom).get_parent() != Some(graph_id) {
            self.bottom = graph.block(self.bottom).get_parent().expect("getCurrentEdge: bottom parent");
        }
        let outedge = graph.block(self.top).get_out_index(self.bottom);
        if outedge < 0 {
            return (None, outedge); // Edge does not exist (any longer)
        }
        (Some(self.top), outedge)
    }
}

// ===========================================================================
// LoopBody (blockaction.hh:46-76, blockaction.cc:46-497)
// ===========================================================================

/// \brief A description of the body of a loop (C++ `LoopBody`).
///
/// Following Tarjan, assuming there are no \e irreducible edges, a loop body is
/// defined by the \e head (entry-point) and 1 or more tails, which each have a
/// \e back \e edge into the head.
///
/// Stored in a `Vec` (the C++ `list<LoopBody>`); ordering across LoopBody
/// records (by [`compare_ends`](LoopBody::compare_ends), then by `depth` for the
/// nesting sort) is output-determining and transcribed exactly.  The `head`
/// field is set to `None` when a LoopBody is subsumed by `mergeIdenticalHeads`
/// (the C++ sets `head = (FlowBlock *)0`).
#[derive(Debug, Clone)]
pub struct LoopBody {
    /// head of the loop (C++ `FlowBlock *head`); `None` once subsumed
    head: Option<BlockId>,
    /// (Possibly multiple) nodes with back edge returning to the head
    tails: Vec<BlockId>,
    /// Nested depth of this loop (C++ `int4 depth`)
    depth: int4,
    /// Total number of unique head and tail nodes (C++ `int4 uniquecount`)
    uniquecount: int4,
    /// Official exit block from loop, or `None` (C++ `FlowBlock *exitblock`)
    exitblock: Option<BlockId>,
    /// Edges that exit to the formal exit block (C++ `list<FloatingEdge> exitedges`)
    exitedges: Vec<FloatingEdge>,
    /// Immediately containing loop body index into the looporder vector, or `None`
    /// (C++ `LoopBody *immed_container`).  We use a `Vec` index because the C++
    /// pointer aliases a record in the same `looporder`/`loopbody` collection.
    immed_container: Option<usize>,
}

impl LoopBody {
    /// Construct with a loop head (C++ `LoopBody(FlowBlock *h)`).
    pub fn new(h: BlockId) -> LoopBody {
        LoopBody {
            head: Some(h),
            tails: Vec::new(),
            depth: 0,
            uniquecount: 0,
            exitblock: None,
            exitedges: Vec::new(),
            immed_container: None,
        }
    }

    /// Return the head FlowBlock of the loop (C++ `getHead`).  `None` if subsumed.
    pub fn get_head(&self) -> Option<BlockId> {
        self.head
    }
    /// Add a \e tail to the loop (C++ `addTail`).
    pub fn add_tail(&mut self, bl: BlockId) {
        self.tails.push(bl);
    }
    /// Get the exit FlowBlock or `None` (C++ `getExitBlock`).
    pub fn get_exit_block(&self) -> Option<BlockId> {
        self.exitblock
    }

    /// \brief Find blocks in containing loop that aren't in \b this (C++
    /// `LoopBody::extendToContainer`, `blockaction.cc:46`).
    ///
    /// Assuming \b this has all of its nodes marked, find all additional nodes
    /// that create the body of the `container` loop.  Mark these and put them in
    /// the `body` list.
    fn extend_to_container(&self, container: &LoopBody, body: &mut Vec<BlockId>, graph: &mut BlockGraph) {
        let mut i = 0;
        let container_head = container.head.expect("extendToContainer: container head");
        if !graph.block(container_head).is_mark() {
            // container head may already be in subloop, if not
            graph.block_mut(container_head).set_mark(); // add it to new body
            body.push(container_head);
            i = 1; // make sure we don't traverse back from it
        }
        for j in 0..container.tails.len() {
            let tail = container.tails[j];
            if !graph.block(tail).is_mark() {
                // container tail may already be in subloop, if not
                graph.block_mut(tail).set_mark();
                body.push(tail); // add to body, make sure we DO traverse back from it
            }
        }
        // -this- head is already marked, but hasn't been traversed
        let head = self.head.expect("extendToContainer: head");
        if head != container_head {
            // Unless the container has the same head, traverse the contained head
            let sizein = graph.block(head).size_in();
            for k in 0..sizein {
                if graph.block(head).is_goto_in(k) {
                    continue; // Don't trace back through irreducible edges
                }
                let bl = graph.block(head).get_in(k);
                if graph.block(bl).is_mark() {
                    continue; // Already in list
                }
                graph.block_mut(bl).set_mark();
                body.push(bl);
            }
        }

        while i < body.len() {
            let curblock = body[i];
            i += 1;
            let sizein = graph.block(curblock).size_in();
            for k in 0..sizein {
                if graph.block(curblock).is_goto_in(k) {
                    continue; // Don't trace back through irreducible edges
                }
                let bl = graph.block(curblock).get_in(k);
                if graph.block(bl).is_mark() {
                    continue; // Already in list
                }
                graph.block_mut(bl).set_mark();
                body.push(bl);
            }
        }
    }

    /// Update loop body to current view (C++ `LoopBody::update`, `blockaction.cc:94`).
    ///
    /// Updates the \b head node to the FlowBlock in the current collapsed graph.
    /// The \b tail nodes are also updated until one is found that has not
    /// collapsed into \b head; this first updated \b tail is returned.  Returns
    /// `None` if the loop has been completely collapsed.
    pub fn update(&mut self, graph: &BlockGraph, graph_id: BlockId) -> Option<BlockId> {
        let mut head = self.head.expect("LoopBody::update: head");
        while graph.block(head).get_parent() != Some(graph_id) {
            head = graph.block(head).get_parent().expect("update: head parent");
        }
        self.head = Some(head);
        for i in 0..self.tails.len() {
            let mut bottom = self.tails[i];
            while graph.block(bottom).get_parent() != Some(graph_id) {
                bottom = graph.block(bottom).get_parent().expect("update: tail parent");
            }
            self.tails[i] = bottom;
            if bottom != head {
                // If the loop hasn't been fully collapsed yet
                return Some(bottom);
            }
        }
        let mut i = graph.block(head).size_out() - 1;
        while i >= 0 {
            if graph.block(head).get_out(i) == head {
                // Check for head looping with itself
                return Some(head);
            }
            i -= 1;
        }
        None
    }

    /// Mark the body FlowBlocks of \b this loop (C++ `LoopBody::findBase`,
    /// `blockaction.cc:119`).  Collect all FlowBlock nodes that reach a \b tail
    /// without going through \b head, into `body`, and mark them.
    pub fn find_base(&mut self, body: &mut Vec<BlockId>, graph: &mut BlockGraph) {
        let head = self.head.expect("findBase: head");
        graph.block_mut(head).set_mark();
        body.push(head);
        for j in 0..self.tails.len() {
            let tail = self.tails[j];
            if !graph.block(tail).is_mark() {
                graph.block_mut(tail).set_mark();
                body.push(tail);
            }
        }
        self.uniquecount = body.len() as int4; // Number of nodes that either head or tail
        let mut i = 1;
        while i < body.len() {
            let curblock = body[i];
            i += 1;
            let sizein = graph.block(curblock).size_in();
            for k in 0..sizein {
                if graph.block(curblock).is_goto_in(k) {
                    continue; // Don't trace back through irreducible edges
                }
                let bl = graph.block(curblock).get_in(k);
                if graph.block(bl).is_mark() {
                    continue; // Already in list
                }
                graph.block_mut(bl).set_mark();
                body.push(bl);
            }
        }
    }

    /// Extend body (to blocks that never exit) (C++ `LoopBody::extend`,
    /// `blockaction.cc:150`).  Extend the \b body to every FlowBlock reachable
    /// \b only from \b head without hitting the \b exitblock.
    pub fn extend(&self, body: &mut Vec<BlockId>, graph: &mut BlockGraph) {
        let mut trial: Vec<BlockId> = Vec::new();
        let mut i = 0;
        while i < body.len() {
            let bl = body[i];
            i += 1;
            let sizeout = graph.block(bl).size_out();
            for j in 0..sizeout {
                if graph.block(bl).is_goto_out(j) {
                    continue; // Don't extend through goto edge
                }
                let curbl = graph.block(bl).get_out(j);
                if graph.block(curbl).is_mark() {
                    continue;
                }
                if Some(curbl) == self.exitblock {
                    continue;
                }
                let mut count = graph.block(curbl).get_visit_count();
                if count == 0 {
                    trial.push(curbl); // New possible extension
                }
                count += 1;
                graph.block_mut(curbl).set_visit_count(count);
                if count == graph.block(curbl).size_in() {
                    graph.block_mut(curbl).set_mark();
                    body.push(curbl);
                }
            }
        }
        for i in 0..trial.len() {
            graph.block_mut(trial[i]).set_visit_count(0); // Make sure to clear the count
        }
    }

    /// Choose the exit block for \b this loop (C++ `LoopBody::findExit`,
    /// `blockaction.cc:182`).  A structured loop is allowed at most one exit
    /// block; pick it.  `looporder` is needed only to resolve `immed_container`.
    pub fn find_exit(
        &mut self,
        body: &[BlockId],
        graph: &mut BlockGraph,
        looporder: &[LoopBody],
        cond: Option<BlockId>,
    ) {
        self.exitblock = self.choose_exit(body, graph, looporder, cond, None);
    }

    /// (kuna `nestedexit`) The head of the loop immediately containing this one.
    pub(crate) fn container_head(&self, looporder: &[LoopBody]) -> Option<BlockId> {
        looporder[self.immed_container?].head
    }

    /// Read the enclosing loop in place. Commit the exit after the borrow ends.
    /// (kuna `nestedexit`) An exit to `avoid` is taken only when the enclosing
    /// loop offers no other.
    pub(crate) fn choose_exit(
        &self,
        body: &[BlockId],
        graph: &mut BlockGraph,
        looporder: &[LoopBody],
        cond: Option<BlockId>,
        avoid: Option<BlockId>,
    ) -> Option<BlockId> {
        let mut trialexit: Vec<BlockId> = Vec::new();

        if let Some(c) = cond {
            for i in 0..graph.block(c).size_out() {
                if graph.block(c).is_goto_out(i) {
                    continue;
                }
                let curbl = graph.block(c).get_out(i);
                if !graph.block(curbl).is_mark() {
                    if self.immed_container.is_none() {
                        return Some(curbl);
                    }
                    trialexit.push(curbl);
                }
            }
        }

        for j in 0..self.tails.len() {
            let tail = self.tails[j];
            let sizeout = graph.block(tail).size_out();
            for i in 0..sizeout {
                if graph.block(tail).is_goto_out(i) {
                    continue; // Don't use goto as exit edge
                }
                let curbl = graph.block(tail).get_out(i);
                if !graph.block(curbl).is_mark() {
                    if self.immed_container.is_none() {
                        return Some(curbl);
                    }
                    trialexit.push(curbl);
                }
            }
        }

        for i in 0..body.len() {
            let bl = body[i];
            if (i > 0) && ((i as int4) < self.uniquecount) {
                continue; // Filter out tails (processed previously)
            }
            let sizeout = graph.block(bl).size_out();
            for j in 0..sizeout {
                if graph.block(bl).is_goto_out(j) {
                    continue; // Don't use goto as exit edge
                }
                let curbl = graph.block(bl).get_out(j);
                if !graph.block(curbl).is_mark() {
                    if self.immed_container.is_none() {
                        return Some(curbl);
                    }
                    trialexit.push(curbl);
                }
            }
        }

        let container_idx = self.immed_container?;
        if trialexit.is_empty() {
            return None;
        }
        let mut extension = Vec::new();
        self.extend_to_container(&looporder[container_idx], &mut extension, graph);
        let exit = trialexit
            .iter()
            .copied()
            .find(|&bl| graph.block(bl).is_mark() && Some(bl) != avoid)
            .or_else(|| trialexit.iter().copied().find(|&bl| graph.block(bl).is_mark()));
        LoopBody::clear_marks(&extension, graph);
        exit
    }

    /// Find preferred \b tail (C++ `LoopBody::orderTails`, `blockaction.cc:245`).
    /// If there is a single \b tail that has an outgoing edge to the \b exitblock,
    /// make sure it is the first tail.
    pub fn order_tails(&mut self, graph: &BlockGraph) {
        if self.tails.len() <= 1 {
            return;
        }
        let exitblock = match self.exitblock {
            Some(e) => e,
            None => return,
        };
        let mut prefindex = 0;
        let mut trial = self.tails[0];
        while prefindex < self.tails.len() {
            trial = self.tails[prefindex];
            let sizeout = graph.block(trial).size_out();
            let mut j = 0;
            while j < sizeout {
                if graph.block(trial).get_out(j) == exitblock {
                    break;
                }
                j += 1;
            }
            if j < sizeout {
                break;
            }
            prefindex += 1;
        }
        if prefindex >= self.tails.len() {
            return;
        }
        if prefindex == 0 {
            return;
        }
        self.tails[prefindex] = self.tails[0]; // Swap preferred tail into the first position
        self.tails[0] = trial;
    }

    /// Label edges that exit the loop (C++ `LoopBody::labelExitEdges`,
    /// `blockaction.cc:270`).  Put the edges in priority for removal: middle exit
    /// at front, \e head exit, then \e tail exit.
    pub fn label_exit_edges(&mut self, body: &[BlockId], graph: &BlockGraph) {
        let mut toexitblock: Vec<BlockId> = Vec::new();
        let mut i = self.uniquecount as usize;
        while i < body.len() {
            // For non-head/tail nodes of graph
            let curblock = body[i];
            i += 1;
            let sizeout = graph.block(curblock).size_out();
            for k in 0..sizeout {
                if graph.block(curblock).is_goto_out(k) {
                    continue; // Don't exit through goto edges
                }
                let bl = graph.block(curblock).get_out(k);
                if Some(bl) == self.exitblock {
                    toexitblock.push(curblock);
                    continue; // Postpone exit to exitblock
                }
                if !graph.block(bl).is_mark() {
                    self.exitedges.push(FloatingEdge::new(curblock, bl));
                }
            }
        }
        if let Some(head) = self.head {
            let sizeout = graph.block(head).size_out();
            for k in 0..sizeout {
                if graph.block(head).is_goto_out(k) {
                    continue; // Don't exit through goto edges
                }
                let bl = graph.block(head).get_out(k);
                if Some(bl) == self.exitblock {
                    toexitblock.push(head);
                    continue; // Postpone exit to exitblock
                }
                if !graph.block(bl).is_mark() {
                    self.exitedges.push(FloatingEdge::new(head, bl));
                }
            }
        }
        let mut i = self.tails.len() as int4 - 1;
        while i >= 0 {
            // Put exits from more preferred tails later
            let curblock = self.tails[i as usize];
            i -= 1;
            if Some(curblock) == self.head {
                continue;
            }
            let sizeout = graph.block(curblock).size_out();
            for k in 0..sizeout {
                if graph.block(curblock).is_goto_out(k) {
                    continue; // Don't exit through goto edges
                }
                let bl = graph.block(curblock).get_out(k);
                if Some(bl) == self.exitblock {
                    toexitblock.push(curblock);
                    continue; // Postpone exit to exitblock
                }
                if !graph.block(bl).is_mark() {
                    self.exitedges.push(FloatingEdge::new(curblock, bl));
                }
            }
        }
        for i in 0..toexitblock.len() {
            // Now we do exits to exitblock
            let bl = toexitblock[i];
            self.exitedges
                .push(FloatingEdge::new(bl, self.exitblock.expect("labelExitEdges: exitblock")));
        }
    }

    /// Record any loops that \b body contains (C++ `LoopBody::labelContainments`,
    /// `blockaction.cc:327`).  Searches for any loop contained by \b this and
    /// updates its `depth` and `immed_container` field.
    ///
    /// `self_idx` is the index of \b this within `looporder` (the C++ uses the
    /// `this` pointer; here we pass the index because `immed_container` is an
    /// index into the same vector).  Operates on the full `looporder` slice in
    /// place; mutates `depth`/`immed_container` of contained loops.
    pub fn label_containments(
        body: &[BlockId],
        looporder_indices: &[usize],
        loopbody: &mut [LoopBody],
        self_idx: usize,
        graph: &BlockGraph,
        looporder_lookup: &[(int4, usize)],
    ) {
        let mut containlist: Vec<usize> = Vec::new();

        let head = loopbody[self_idx].head;
        for i in 0..body.len() {
            let curblock = body[i];
            if Some(curblock) != head {
                if let Some(subloop) = LoopBody::find(curblock, looporder_lookup, graph) {
                    // subloop is an index into loopbody (the looporder record).
                    containlist.push(subloop);
                    loopbody[subloop].depth += 1;
                }
            }
        }
        // See C++ comment: depth ordering means immed_container is settled here.
        let depth = loopbody[self_idx].depth;
        for i in 0..containlist.len() {
            let lb = containlist[i];
            let take = match loopbody[lb].immed_container {
                None => true,
                Some(ic) => loopbody[ic].depth < depth,
            };
            if take {
                loopbody[lb].immed_container = Some(self_idx);
            }
        }
        let _ = looporder_indices;
    }

    /// Collect likely \e unstructured edges (C++ `LoopBody::emitLikelyEdges`,
    /// `blockaction.cc:364`).  Add edges that exit from \b this loop body to the
    /// list of likely \e gotos, giving them the proper priority (`likely` holds
    /// the exit edges in reverse priority order).
    pub fn emit_likely_edges(&mut self, likely: &mut Vec<FloatingEdge>, graph: &BlockGraph, graph_id: BlockId) {
        let mut head = self.head.expect("emitLikelyEdges: head");
        while graph.block(head).get_parent() != Some(graph_id) {
            head = graph.block(head).get_parent().expect("emitLikelyEdges: head parent");
        }
        self.head = Some(head);
        if let Some(mut exitblock) = self.exitblock {
            while graph.block(exitblock).get_parent() != Some(graph_id) {
                exitblock = graph.block(exitblock).get_parent().expect("emitLikelyEdges: exit parent");
            }
            self.exitblock = Some(exitblock);
        }
        for i in 0..self.tails.len() {
            let mut tail = self.tails[i];
            while graph.block(tail).get_parent() != Some(graph_id) {
                tail = graph.block(tail).get_parent().expect("emitLikelyEdges: tail parent");
            }
            self.tails[i] = tail;
            if Some(tail) == self.exitblock {
                // If the exitblock was collapsed into the tail, we no longer really have an exit
                self.exitblock = None;
            }
        }
        let enditer = self.exitedges.len();
        let mut iter = 0;
        let mut holdin: Option<BlockId> = None;
        let mut holdout: Option<BlockId> = None;
        while iter != enditer {
            let (inbl, outedge) = self.exitedges[iter].get_current_edge(graph, graph_id);
            iter += 1;
            let inbl = match inbl {
                Some(b) => b,
                None => continue,
            };
            let outbl = graph.block(inbl).get_out(outedge);
            if iter == enditer && Some(outbl) == self.exitblock {
                // If this is the official exit edge
                holdin = Some(inbl); // Hold off putting the edge in list
                holdout = Some(outbl);
                break;
            }
            likely.push(FloatingEdge::new(inbl, outbl));
        }
        let mut i = self.tails.len() as int4 - 1;
        while i >= 0 {
            // Go in reverse order, to put out less preferred back-edges first
            if let (Some(hin), Some(hout)) = (holdin, holdout) {
                if i == 0 {
                    likely.push(FloatingEdge::new(hin, hout));
                }
            }
            let tail = self.tails[i as usize];
            let sizeout = graph.block(tail).size_out();
            for j in 0..sizeout {
                let bl = graph.block(tail).get_out(j);
                if Some(bl) == self.head {
                    // If out edge to head (back-edge for this loop)
                    likely.push(FloatingEdge::new(tail, head));
                }
            }
            i -= 1;
        }
    }

    /// Mark all the exits to this loop (C++ `LoopBody::setExitMarks`,
    /// `blockaction.cc:416`).  Exit edges have their `f_loop_exit_edge` set.
    pub fn set_exit_marks(&mut self, graph: &mut BlockGraph, graph_id: BlockId) {
        for idx in 0..self.exitedges.len() {
            let (inloop, outedge) = self.exitedges[idx].get_current_edge(graph, graph_id);
            if let Some(inloop) = inloop {
                graph.set_loop_exit(inloop, outedge);
            }
        }
    }

    /// Clear the mark on all the exits to this loop (C++ `LoopBody::clearExitMarks`,
    /// `blockaction.cc:430`).
    pub fn clear_exit_marks(&mut self, graph: &mut BlockGraph, graph_id: BlockId) {
        for idx in 0..self.exitedges.len() {
            let (inloop, outedge) = self.exitedges[idx].get_current_edge(graph, graph_id);
            if let Some(inloop) = inloop {
                graph.clear_loop_exit(inloop, outedge);
            }
        }
    }

    /// Merge loop bodies that share the same \e head (C++
    /// `LoopBody::mergeIdenticalHeads`, `blockaction.cc:446`).  Merge each \b tail
    /// from one into the other and set the merged LoopBody \b head to `None`.
    /// Operates on `looporder` (a list of indices into `loopbody`); resizes the
    /// `looporder` index list in place.
    pub fn merge_identical_heads(looporder: &mut Vec<usize>, loopbody: &mut [LoopBody]) {
        let mut i = 0;
        let mut j = i + 1;

        let mut curbody = looporder[i];
        while j < looporder.len() {
            let nextbody = looporder[j];
            j += 1;
            if loopbody[nextbody].head == loopbody[curbody].head {
                let tail0 = loopbody[nextbody].tails[0];
                loopbody[curbody].add_tail(tail0);
                loopbody[nextbody].head = None; // Mark this LoopBody as subsumed
            } else {
                i += 1;
                looporder[i] = nextbody;
                curbody = nextbody;
            }
        }
        i += 1; // Total size of merged array
        looporder.truncate(i);
    }

    /// Compare the \b head then \b tail (C++ `LoopBody::compare_ends`,
    /// `blockaction.cc:473`).  Returns `true` if `a` comes before `b`.
    pub fn compare_ends(a: &LoopBody, b: &LoopBody, graph: &BlockGraph) -> std::cmp::Ordering {
        let aindex = graph.block(a.head.expect("compare_ends a")).get_index();
        let bindex = graph.block(b.head.expect("compare_ends b")).get_index();
        if aindex != bindex {
            return aindex.cmp(&bindex);
        }
        let aindex = graph.block(a.tails[0]).get_index(); // Only compare the first tail
        let bindex = graph.block(b.tails[0]).get_index();
        aindex.cmp(&bindex)
    }

    /// Compare just the \b head (C++ `LoopBody::compare_head`, `blockaction.cc:489`).
    /// Returns -1, 0, or 1.
    pub fn compare_head(a_head_index: int4, looptop_index: int4) -> int4 {
        if a_head_index != looptop_index {
            if a_head_index < looptop_index {
                -1
            } else {
                1
            }
        } else {
            0
        }
    }

    /// Find a LoopBody (C++ `LoopBody::find`, `blockaction.cc:1021`).  Given the
    /// top FlowBlock of a loop, find the corresponding LoopBody index from the
    /// ordered lookup `(head_index, loopbody_index)` pairs (sorted by head index;
    /// the C++ binary-searches the sorted `looporder` vector).  Returns the
    /// `loopbody` index or `None`.
    pub fn find(looptop: BlockId, looporder_lookup: &[(int4, usize)], graph: &BlockGraph) -> Option<usize> {
        let looptop_index = graph.block(looptop).get_index();
        let mut min: int4 = 0;
        let mut max: int4 = looporder_lookup.len() as int4 - 1;
        while min <= max {
            let mid = (min + max) / 2;
            let comp = LoopBody::compare_head(looporder_lookup[mid as usize].0, looptop_index);
            if comp == 0 {
                return Some(looporder_lookup[mid as usize].1);
            }
            if comp < 0 {
                min = mid + 1;
            } else {
                max = mid - 1;
            }
        }
        None
    }

    /// Clear the body marks (C++ `LoopBody::clearMarks`, `blockaction.cc:1039`).
    pub fn clear_marks(body: &[BlockId], graph: &mut BlockGraph) {
        for i in 0..body.len() {
            graph.block_mut(body[i]).clear_mark();
        }
    }
}

// ===========================================================================
// TraceDAG (blockaction.hh:96-181, blockaction.cc:499-1014)
// ===========================================================================

/// f_active: this BlockTrace is \e active (C++ `BlockTrace::f_active`).
const F_ACTIVE: uint4 = 1;
/// f_terminal: all paths from this point exit (C++ `BlockTrace::f_terminal`).
const F_TERMINAL: uint4 = 2;

/// A node in the control-flow graph with multiple outgoing edges in the DAG
/// (C++ `TraceDAG::BranchPoint`).  Identified by its arena index in
/// [`TraceDAG::branchlist`]; child traces are indices into
/// [`TraceDAG::tracelist`].
#[derive(Debug, Clone)]
struct BranchPoint {
    /// The parent BranchPoint index along which \b this is only one path; `None`
    /// for the virtual root (C++ `BranchPoint *parent`)
    parent: Option<usize>,
    /// Index (of the out edge from the parent) of the path along which \b this
    /// lies (C++ `int4 pathout`)
    pathout: int4,
    /// FlowBlock that embodies the branch point; `None` for the virtual root
    /// (C++ `FlowBlock *top`)
    top: Option<BlockId>,
    /// BlockTrace indices for each possible path out of \b this BranchPoint
    /// (C++ `vector<BlockTrace *> paths`)
    paths: Vec<usize>,
    /// Depth of BranchPoints from the root (C++ `int4 depth`)
    depth: int4,
}

/// A trace of a single path out of a BranchPoint (C++ `TraceDAG::BlockTrace`).
/// Identified by its arena index in [`TraceDAG::tracelist`].
#[derive(Debug, Clone)]
struct BlockTrace {
    /// Properties of the BlockTrace (C++ `uint4 flags`)
    flags: uint4,
    /// Parent BranchPoint index for which this is a path (C++ `BranchPoint *top`)
    top: usize,
    /// Index of the out-edge for this path relative to the parent BranchPoint
    /// (C++ `int4 pathout`)
    pathout: int4,
    /// Current node being traversed along 1 path from the decision point; `None`
    /// for a virtual-root child before its first push, or once terminal
    /// (C++ `FlowBlock *bottom`)
    bottom: Option<BlockId>,
    /// Next FlowBlock node \b this BlockTrace will try to push into; `None` once
    /// terminal (C++ `FlowBlock *destnode`)
    destnode: Option<BlockId>,
    /// If >1, edge to \b destnode is "virtual" representing multiple edges coming
    /// together (C++ `int4 edgelump`)
    edgelump: int4,
    /// BranchPoint blocker \b this traces into; `None` if none
    /// (C++ `BranchPoint *derivedbp`)
    derivedbp: Option<usize>,
}

impl BlockTrace {
    /// Return `true` if \b this is active (C++ `isActive`).
    fn is_active(&self) -> bool {
        (self.flags & F_ACTIVE) != 0
    }
    /// Return `true` if \b this terminates (C++ `isTerminal`).
    fn is_terminal(&self) -> bool {
        (self.flags & F_TERMINAL) != 0
    }
}

/// \brief Record for scoring a BlockTrace for suitability as an unstructured
/// branch (C++ `TraceDAG::BadEdgeScore`).
#[derive(Debug, Clone)]
struct BadEdgeScore {
    /// Putative exit block for the BlockTrace (C++ `FlowBlock *exitproto`)
    exitproto: BlockId,
    /// Stable C++ sort key (exit index, branch index, outgoing slot).
    sort_key: (int4, int4, int4),
    /// The active BlockTrace being considered (index into tracelist)
    trace: usize,
    /// Minimum distance crossed by \b this and any other BlockTrace sharing the
    /// same exit block (C++ `int4 distance`)
    distance: int4,
    /// 1 if BlockTrace destination has no exit, 0 otherwise (C++ `int4 terminal`)
    terminal: int4,
    /// Number of active BlockTraces with same BranchPoint and exit as \b this
    /// (C++ `int4 siblingedge`)
    siblingedge: int4,
}

/// Best trace left in one group of equal destinations. Prefer the first
/// trace in the sorted list when two traces compare equal.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct RankedExit {
    rank: (std::cmp::Reverse<int4>, int4, int4, int4),
    chosen: std::cmp::Reverse<usize>,
    start: usize,
    end: usize,
}

/// After a stall, each heap entry owns a disjoint range of scores.
#[derive(Default)]
struct ExitScores {
    scores: Vec<BadEdgeScore>,
    other: std::collections::BinaryHeap<RankedExit>,
    last: Option<RankedExit>,
}

/// Two closest traces arriving at a branch point from different directions.
/// Keeping the runner-up lets a child exclude its own subtree.
#[derive(Clone, Copy)]
struct BranchDistances {
    via: usize,
    best: int4,
    other: int4,
    count: int4,
}

impl BranchDistances {
    fn offer(&mut self, via: usize, distance: int4) {
        if distance < self.best {
            self.other = self.best;
            self.best = distance;
            self.via = via;
        } else if distance < self.other {
            self.other = distance;
        }
    }
}

/// \brief Algorithm for selecting unstructured edges based on Directed Acyclic
/// Graphs (DAG) (C++ `TraceDAG`).
///
/// Traces edges with single-entry/at-most-one-exit structure from given root
/// points, retiring [`BranchPoint`]s as their paths merge, and on a stall
/// selecting the least-structurable edge ([`select_bad_edge`](TraceDAG::select_bad_edge))
/// as a likely goto.  Produces the `likelygoto` list used whenever
/// [`CollapseStructure`] gets stuck.
struct TraceDAG<'a> {
    /// A reference to the list of likely goto edges being produced
    likelygoto: &'a mut Vec<FloatingEdge>,
    /// List of root FlowBlocks to trace from (C++ `vector<FlowBlock *> rootlist`)
    rootlist: Vec<BlockId>,
    /// Current set of BranchPoints that have been traced (the C++ `branchlist`
    /// owns them; here they live in this arena indexed by `usize`)
    branchlist: Vec<BranchPoint>,
    /// All BlockTrace objects ever created (the C++ `BranchPoint` owns its
    /// BlockTraces; here they live in this arena indexed by `usize`)
    tracelist: Vec<BlockTrace>,
    /// Number of active BlockTrace objects (C++ `int4 activecount`)
    activecount: int4,
    /// Current number of active BlockTraces that can't be pushed further
    missedactivecount: int4,
    /// The list of \e active BlockTrace objects, in order (C++
    /// `list<BlockTrace *> activetrace`).  Holds tracelist indices; the C++
    /// `activeiter` is realized by searching this list (the trace stores no
    /// iterator — see [`remove_active`]).
    activetrace: Vec<usize>,
    /// Position of the current \e active BlockTrace being pushed (index into
    /// `activetrace`) (C++ `list<...>::iterator current_activeiter`)
    current_activeiter: usize,
    /// Designated exit block for the DAG (or `None`) (C++ `FlowBlock *finishblock`)
    finishblock: Option<BlockId>,
}

impl<'a> TraceDAG<'a> {
    /// Construct given the container for likely unstructured edges (C++
    /// `TraceDAG::TraceDAG`, `blockaction.cc:951`).
    fn new(lg: &'a mut Vec<FloatingEdge>) -> TraceDAG<'a> {
        TraceDAG {
            likelygoto: lg,
            rootlist: Vec::new(),
            branchlist: Vec::new(),
            tracelist: Vec::new(),
            activecount: 0,
            missedactivecount: 0,
            activetrace: Vec::new(),
            current_activeiter: 0,
            finishblock: None,
        }
    }

    /// Add a root FlowBlock to the trace (C++ `addRoot`).
    fn add_root(&mut self, root: BlockId) {
        self.rootlist.push(root);
    }
    /// Mark an exit point not to trace beyond (C++ `setFinishBlock`).
    fn set_finish_block(&mut self, bl: BlockId) {
        self.finishblock = Some(bl);
    }

    // --- BranchPoint helpers (members of BranchPoint in C++) ---------------

    /// Given the BlockTrace objects, create them for a new BranchPoint (C++
    /// `BranchPoint::createTraces`, `blockaction.cc:499`).  `bp` is the index of
    /// the branch point being populated.
    fn create_traces(&mut self, bp: usize, graph: &BlockGraph) {
        let top = self.branchlist[bp].top.expect("createTraces: top");
        let sizeout = graph.block(top).size_out();
        for i in 0..sizeout {
            if !graph.block(top).is_loop_dag_out(i) {
                continue;
            }
            let po = self.branchlist[bp].paths.len() as int4;
            let bottom = top;
            let destnode = graph.block(bottom).get_out(i);
            let trace = BlockTrace {
                flags: 0,
                top: bp,
                pathout: po,
                bottom: Some(bottom),
                destnode: Some(destnode),
                edgelump: 1,
                derivedbp: None,
            };
            let tidx = self.tracelist.len();
            self.tracelist.push(trace);
            self.branchlist[bp].paths.push(tidx);
        }
    }

    /// Tree distance (C++ `BranchPoint::distance`, `blockaction.cc:524`).
    /// Align the depths and stop at the first shared ancestor. Most
    /// conflicts meet well below the root.
    fn distance(&self, mut a: usize, mut b: usize) -> int4 {
        let depth = |id: usize| self.branchlist[id].depth;
        let parent = |id: usize| self.branchlist[id].parent.expect("non-root branch");
        let (da, db) = (depth(a), depth(b));
        for _ in db..da {
            a = parent(a);
        }
        for _ in da..db {
            b = parent(b);
        }
        while a != b {
            a = parent(a);
            b = parent(b);
        }
        (da - depth(a)) + (db - depth(a))
    }

    /// Create a child BranchPoint from a parent BlockTrace (C++
    /// `BranchPoint::BranchPoint(BlockTrace *parenttrace)`, `blockaction.cc:565`).
    /// Returns the new branch point index.
    fn new_branch_point_from_trace(&mut self, parenttrace: usize, graph: &BlockGraph) -> usize {
        let parent = self.tracelist[parenttrace].top;
        let depth = self.branchlist[parent].depth + 1;
        let pathout = self.tracelist[parenttrace].pathout;
        let top = self.tracelist[parenttrace].destnode;
        let bp = BranchPoint {
            parent: Some(parent),
            depth,
            pathout,
            top,
            paths: Vec::new(),
        };
        let bpidx = self.branchlist.len();
        self.branchlist.push(bp);
        self.create_traces(bpidx, graph);
        bpidx
    }

    // --- BadEdgeScore comparators (C++ BadEdgeScore) -----------------------

    /// C++ `BadEdgeScore::compareFinal`, `blockaction.cc:617`. A smaller
    /// sibling count wins, then terminal, distance and branch depth.
    fn rank_exit(&self, scores: &[BadEdgeScore], start: usize, end: usize) -> RankedExit {
        use std::cmp::Reverse;
        let rank = |i: usize| {
            let s = &scores[i];
            let depth = self.branchlist[self.tracelist[s.trace].top].depth;
            (Reverse(s.siblingedge), s.terminal, s.distance, depth)
        };
        let mut chosen = start;
        let mut best = rank(start);
        for i in start + 1..end {
            let next = rank(i);
            if next > best {
                chosen = i;
                best = next;
            }
        }
        RankedExit { rank: best, chosen: Reverse(chosen), start, end }
    }

    // --- TraceDAG members --------------------------------------------------

    /// Remove the indicated BlockTrace (C++ `TraceDAG::removeTrace`,
    /// `blockaction.cc:656`).  Records the edge as a likely goto and patches the
    /// BranchPoint/BlockTrace/pathout hierarchy.
    fn remove_trace(&mut self, trace: usize, graph: &mut BlockGraph) {
        // Record that we should now treat this edge like goto
        let bottom = self.tracelist[trace].bottom.expect("removeTrace: bottom");
        let destnode = self.tracelist[trace].destnode.expect("removeTrace: destnode");
        self.likelygoto.push(FloatingEdge::new(bottom, destnode)); // Create goto record
        let newcount = graph.block(destnode).get_visit_count() + self.tracelist[trace].edgelump;
        graph.block_mut(destnode).set_visit_count(newcount); // Ignore edge(s)

        let parentbp = self.tracelist[trace].top;

        if self.tracelist[trace].bottom != self.branchlist[parentbp].top {
            // If trace has moved past the root branch, we can treat trace as terminal
            self.tracelist[trace].flags |= F_TERMINAL;
            self.tracelist[trace].bottom = None;
            self.tracelist[trace].destnode = None;
            self.tracelist[trace].edgelump = 0;
            // Do NOT remove from active list
            return;
        }
        // Otherwise actually remove the path from the BranchPoint
        self.remove_active(trace);
        let size = self.branchlist[parentbp].paths.len();
        let trace_pathout = self.tracelist[trace].pathout;
        for i in (trace_pathout + 1) as usize..size {
            // Move every trace above -trace-'s pathout down one slot
            let movedtrace = self.branchlist[parentbp].paths[i];
            self.tracelist[movedtrace].pathout -= 1; // Correct the trace's pathout
            if let Some(derivedbp) = self.tracelist[movedtrace].derivedbp {
                self.branchlist[derivedbp].pathout -= 1; // Correct derived BranchPoint's pathout
            }
            self.branchlist[parentbp].paths[i - 1] = movedtrace;
        }
        self.branchlist[parentbp].paths.pop(); // Remove the vacated slot
        // The C++ deletes the trace record; our arena keeps it (no longer referenced).
    }

    /// Count siblings and find the closest other trace with this exit.
    fn process_exit_conflict(&self, scores: &mut [BadEdgeScore]) {
        let branch = |s: &BadEdgeScore| self.tracelist[s.trace].top;
        // For small groups, avoid allocating or visiting unrelated branches.
        if scores.len() < 12 || scores.len().saturating_mul(scores.len()) < self.branchlist.len() {
            for i in 0..scores.len() {
                let (left, right) = scores.split_at_mut(i + 1);
                let s = &mut left[i];
                for t in right {
                    let (a, b) = (branch(s), branch(t));
                    if a == b {
                        s.siblingedge += 1;
                        t.siblingedge += 1;
                    }
                    let dist = self.distance(a, b);
                    if s.distance == -1 || s.distance > dist {
                        s.distance = dist;
                    }
                    if t.distance == -1 || t.distance > dist {
                        t.distance = dist;
                    }
                }
            }
            return;
        }

        // Parents precede children in branchlist. First propagate distances
        // from below, then fill in the best route through each parent.
        let empty = BranchDistances { via: usize::MAX, best: int4::MAX, other: int4::MAX, count: 0 };
        let mut near = vec![empty; self.branchlist.len()];
        for s in scores.iter() {
            let b = branch(s);
            near[b].count += 1;
            near[b].best = 0;
        }
        for (i, bp) in self.branchlist.iter().enumerate().rev() {
            if let Some(p) = bp.parent {
                let distance = near[i].best.saturating_add(1);
                near[p].offer(i, distance);
            }
        }
        for (i, bp) in self.branchlist.iter().enumerate() {
            if let Some(p) = bp.parent {
                let parent = near[p];
                let distance = if parent.via == i { parent.other } else { parent.best };
                near[i].offer(p, distance.saturating_add(1));
            }
        }
        for s in scores {
            let b = near[branch(s)];
            s.siblingedge = b.count - 1;
            s.distance = if b.count > 1 { 0 } else { b.other };
        }
    }

    fn score_exits(&self, graph: &BlockGraph, scores: &mut Vec<BadEdgeScore>) {
        scores.clear();
        scores.reserve(self.activetrace.len());
        for &aiter in &self.activetrace {
            if self.tracelist[aiter].is_terminal() {
                continue;
            }
            let top_top = self.branchlist[self.tracelist[aiter].top].top;
            if top_top.is_none() && self.tracelist[aiter].bottom.is_none() {
                continue; // Never remove virtual edges
            }
            let destnode = self.tracelist[aiter].destnode.expect("selectBadEdge: destnode");
            let terminal = if graph.block(destnode).size_out() == 0 { 1 } else { 0 };
            scores.push(BadEdgeScore {
                trace: aiter,
                exitproto: destnode,
                sort_key: (
                    graph.block(destnode).get_index(),
                    top_top.map_or(-1, |bl| graph.block(bl).get_index()),
                    self.tracelist[aiter].pathout,
                ),
                distance: -1,
                siblingedge: 0,
                terminal,
            });
        }
        scores.sort_by_key(|score| score.sort_key);

        // Equal block indices can belong to distinct exit blocks.
        for group in scores.chunk_by_mut(|a, b| a.exitproto == b.exitproto) {
            if group.len() > 1 {
                self.process_exit_conflict(group);
            }
        }
    }

    // A cut can renumber paths of one branch. Relative order is preserved
    // among siblings, but equal block indices could interleave two branches
    // or split the traces for one destination into several groups.
    fn stable_after_cut(&self, scores: &[BadEdgeScore]) -> bool {
        scores.windows(2).all(|pair| {
            let (a, b) = (&pair[0], &pair[1]);
            a.sort_key.0 != b.sort_key.0
                || (a.exitproto == b.exitproto
                    && (a.sort_key.1 != b.sort_key.1 || self.tracelist[a.trace].top == self.tracelist[b.trace].top))
        })
    }

    // A cut leaves the branch tree intact. Filter the affected group
    // in place, preserving relative order within it and the positions
    // of every other group. Only this exit needs new distances.
    fn rescore_exit(&self, cut: &mut ExitScores, last: RankedExit) {
        let mut end = last.start;
        for i in last.start..last.end {
            if i != last.chosen.0 && !self.tracelist[cut.scores[i].trace].is_terminal() {
                cut.scores.swap(i, end);
                end += 1;
            }
        }
        if end == last.start {
            return;
        }
        let group = &mut cut.scores[last.start..end];
        for score in group.iter_mut() {
            score.siblingedge = 0;
            score.distance = -1;
        }
        if group.len() > 1 {
            self.process_exit_conflict(group);
        }
        cut.other.push(self.rank_exit(&cut.scores, last.start, end));
    }

    /// Select the most likely unstructured edge (C++ `TraceDAG::selectBadEdge`,
    /// `blockaction.cc:730`). Keep one candidate per exit across consecutive cuts.
    fn select_bad_edge(&self, graph: &BlockGraph, prior: &mut ExitScores) -> usize {
        if let Some(last) = prior.last.take() {
            self.rescore_exit(prior, last);
        } else {
            let scores = &mut prior.scores;
            self.score_exits(graph, scores);
            if scores.len() < 8 || !self.stable_after_cut(scores) {
                return scores[self.rank_exit(scores, 0, scores.len()).chosen.0].trace;
            }
            prior.other.clear();
            let mut start = 0;
            for group in scores.chunk_by(|a, b| a.exitproto == b.exitproto) {
                let end = start + group.len();
                prior.other.push(self.rank_exit(scores, start, end));
                start = end;
            }
        }
        let last = prior.other.pop().expect("remaining exit");
        let trace = prior.scores[last.chosen.0].trace;
        prior.last = Some(last);
        trace
    }

    /// Move a BlockTrace into the \e active category (C++ `TraceDAG::insertActive`,
    /// `blockaction.cc:786`).
    fn insert_active(&mut self, trace: usize) {
        self.activetrace.push(trace);
        self.tracelist[trace].flags |= F_ACTIVE;
        self.activecount += 1;
    }

    /// Remove a BlockTrace from the \e active category (C++
    /// `TraceDAG::removeActive`, `blockaction.cc:798`).
    fn remove_active(&mut self, trace: usize) {
        if let Some(pos) = self.activetrace.iter().position(|&t| t == trace) {
            self.activetrace.remove(pos);
        }
        self.tracelist[trace].flags &= !F_ACTIVE;
        self.activecount -= 1;
    }

    /// Check if we can push the given BlockTrace into its next node (C++
    /// `TraceDAG::checkOpen`, `blockaction.cc:810`).
    fn check_open(&self, trace: usize, graph: &BlockGraph) -> bool {
        if self.tracelist[trace].is_terminal() {
            return false; // Already been opened
        }
        let mut isroot = false;
        if self.branchlist[self.tracelist[trace].top].depth == 0 {
            if self.tracelist[trace].bottom.is_none() {
                return true; // Artificial root can always open its first level
            }
            isroot = true;
        }

        let bl = self.tracelist[trace].destnode.expect("checkOpen: destnode");
        if Some(bl) == self.finishblock && !isroot {
            return false; // Only the root can open the designated exit
        }
        let ignore = self.tracelist[trace].edgelump + graph.block(bl).get_visit_count();
        let mut count = 0;
        for i in 0..graph.block(bl).size_in() {
            if graph.block(bl).is_loop_dag_in(i) {
                count += 1;
                if count > ignore {
                    return false;
                }
            }
        }
        true
    }

    /// Open a new BranchPoint along a given BlockTrace (C++ `TraceDAG::openBranch`,
    /// `blockaction.cc:839`).  Returns the new `current_activeiter` position (index
    /// into `activetrace`).
    fn open_branch(&mut self, parent: usize, graph: &BlockGraph) -> usize {
        let newbranch = self.new_branch_point_from_trace(parent, graph);
        self.tracelist[parent].derivedbp = Some(newbranch);
        if self.branchlist[newbranch].paths.is_empty() {
            // No new traces, return immediately to parent trace (mark terminal)
            self.tracelist[parent].derivedbp = None;
            self.tracelist[parent].flags |= F_TERMINAL;
            self.tracelist[parent].bottom = None;
            self.tracelist[parent].destnode = None;
            self.tracelist[parent].edgelump = 0;
            // The C++ deletes the empty newbranch; our arena keeps it unreferenced.
            return self.active_pos(parent);
        }
        self.remove_active(parent);
        for i in 0..self.branchlist[newbranch].paths.len() {
            let p = self.branchlist[newbranch].paths[i];
            self.insert_active(p);
        }
        let first = self.branchlist[newbranch].paths[0];
        self.active_pos(first)
    }

    /// Position of a trace within the active list (the C++ trace `activeiter`).
    fn active_pos(&self, trace: usize) -> usize {
        self.activetrace.iter().position(|&t| t == trace).unwrap_or(self.activetrace.len())
    }

    /// Check if a given BlockTrace can be retired (C++ `TraceDAG::checkRetirement`,
    /// `blockaction.cc:866`).  On success returns `(true, Some(exitblock))` (the
    /// exit block may itself be `None` if all sibling paths are terminal).
    fn check_retirement(&self, trace: usize) -> (bool, Option<BlockId>) {
        if self.tracelist[trace].pathout != 0 {
            return (false, None); // Only check, if this is the first sibling
        }
        let bp = self.tracelist[trace].top;
        if self.branchlist[bp].depth == 0 {
            // Special conditions for retirement of root branch point
            for i in 0..self.branchlist[bp].paths.len() {
                let curtrace = self.branchlist[bp].paths[i];
                if !self.tracelist[curtrace].is_active() {
                    return (false, None);
                }
                if !self.tracelist[curtrace].is_terminal() {
                    return (false, None); // All root paths must be terminal
                }
            }
            return (true, None);
        }
        let mut outblock: Option<BlockId> = None;
        for i in 0..self.branchlist[bp].paths.len() {
            let curtrace = self.branchlist[bp].paths[i];
            if !self.tracelist[curtrace].is_active() {
                return (false, None);
            }
            if self.tracelist[curtrace].is_terminal() {
                continue;
            }
            if outblock == self.tracelist[curtrace].destnode {
                continue;
            }
            if outblock.is_some() {
                return (false, None);
            }
            outblock = self.tracelist[curtrace].destnode;
        }
        (true, outblock)
    }

    /// Retire a BranchPoint, updating its parent BlockTrace (C++
    /// `TraceDAG::retireBranch`, `blockaction.cc:900`).  Returns the next
    /// `current_activeiter` position (index into `activetrace`).
    fn retire_branch(&mut self, bp: usize, exitblock: Option<BlockId>) -> usize {
        let mut edgeout_bl: Option<BlockId> = None;
        let mut edgelump_sum = 0;

        for i in 0..self.branchlist[bp].paths.len() {
            let curtrace = self.branchlist[bp].paths[i];
            if !self.tracelist[curtrace].is_terminal() {
                edgelump_sum += self.tracelist[curtrace].edgelump;
                if edgeout_bl.is_none() {
                    edgeout_bl = self.tracelist[curtrace].bottom;
                }
            }
            self.remove_active(curtrace); // Child traces are complete and no longer active
        }
        if self.branchlist[bp].depth == 0 {
            // If this is the root block
            return 0; // activetrace.begin()
        }

        if let Some(parent) = self.branchlist[bp].parent {
            let parenttrace = self.branchlist[parent].paths[self.branchlist[bp].pathout as usize];
            self.tracelist[parenttrace].derivedbp = None; // Derived branchpoint is gone
            if edgeout_bl.is_none() {
                // If all traces were terminal
                self.tracelist[parenttrace].flags |= F_TERMINAL;
                self.tracelist[parenttrace].bottom = None;
                self.tracelist[parenttrace].destnode = None;
                self.tracelist[parenttrace].edgelump = 0;
            } else {
                self.tracelist[parenttrace].bottom = edgeout_bl;
                self.tracelist[parenttrace].destnode = exitblock;
                self.tracelist[parenttrace].edgelump = edgelump_sum;
            }
            self.insert_active(parenttrace); // Parent trace gets re-activated
            return self.active_pos(parenttrace);
        }
        0
    }

    /// Clear the \b visitcount field of any FlowBlock we have modified (C++
    /// `TraceDAG::clearVisitCount`, `blockaction.cc:940`).
    fn clear_visit_count(&self, graph: &mut BlockGraph) {
        for fe in self.likelygoto.iter() {
            graph.block_mut(fe.get_bottom()).set_visit_count(0);
        }
    }

    /// Create the initial (virtual) BranchPoint and BlockTrace objects (C++
    /// `TraceDAG::initialize`, `blockaction.cc:967`).
    fn initialize(&mut self) {
        let rootbranch = BranchPoint {
            parent: None,
            depth: 0,
            pathout: -1,
            top: None,
            paths: Vec::new(),
        };
        self.branchlist.push(rootbranch); // index 0
        let rootidx = 0;

        for i in 0..self.rootlist.len() {
            // BlockTrace(rootBranch, paths.size(), rootlist[i]): bottom=null, destnode=bl
            let po = self.branchlist[rootidx].paths.len() as int4;
            let bl = self.rootlist[i];
            let trace = BlockTrace {
                flags: 0,
                top: rootidx,
                pathout: po,
                bottom: None,
                destnode: Some(bl),
                edgelump: 1,
                derivedbp: None,
            };
            let tidx = self.tracelist.len();
            self.tracelist.push(trace);
            self.branchlist[rootidx].paths.push(tidx);
            self.insert_active(tidx);
        }
    }

    // All traces stalled. A cut changes retirement for its siblings
    // and the visit count for its destination. If either can now make
    // progress, the ordinary scan chooses which goes first.
    fn stalled_after_cut(&self, cut: &ExitScores, graph: &BlockGraph) -> bool {
        let Some(last) = cut.last.as_ref() else { return false };
        let chosen = last.chosen.0;
        let removed = &cut.scores[chosen];
        let branch = &self.branchlist[self.tracelist[removed.trace].top];
        if let Some(&first) = branch.paths.first() {
            if self.tracelist[first].is_active() && self.check_retirement(first).0 {
                return false;
            }
        }
        let before = &cut.scores[last.start..chosen];
        let after = &cut.scores[chosen + 1..last.end];
        !before.iter().chain(after).any(|s| self.check_open(s.trace, graph))
    }

    /// Push the trace through, removing edges as necessary (C++
    /// `TraceDAG::pushBranches`, `blockaction.cc:983`).
    fn push_branches(&mut self, graph: &mut BlockGraph) {
        self.current_activeiter = 0; // activetrace.begin()
        self.missedactivecount = 0;
        // Keep the ranking only while a single group of exits changes.
        let mut prior = ExitScores::default();
        while self.activecount > 0 {
            if self.current_activeiter >= self.activetrace.len() {
                self.current_activeiter = 0; // activetrace.begin()
            }
            let curtrace = self.activetrace[self.current_activeiter];
            if self.missedactivecount >= self.activecount {
                // Could not push any trace further
                let badtrace = self.select_bad_edge(graph, &mut prior);
                self.remove_trace(badtrace, graph);
                self.current_activeiter = 0;
                self.missedactivecount = if self.stalled_after_cut(&prior, graph) {
                    self.activecount
                } else {
                    0
                };
            } else {
                let (can_retire, exitblock) = self.check_retirement(curtrace);
                if can_retire {
                    prior.last = None;
                    let bp = self.tracelist[curtrace].top;
                    self.current_activeiter = self.retire_branch(bp, exitblock);
                    self.missedactivecount = 0;
                } else if self.check_open(curtrace, graph) {
                    // Opening a dead end at the cut destination takes
                    // one more candidate out of the same group.
                    let exit = self.tracelist[curtrace].destnode;
                    self.current_activeiter = self.open_branch(curtrace, graph);
                    if !self.tracelist[curtrace].is_terminal()
                        || prior.last.as_ref().is_some_and(|last| exit != Some(prior.scores[last.chosen.0].exitproto))
                    {
                        prior.last = None;
                    }
                    self.missedactivecount = 0;
                } else {
                    self.missedactivecount += 1;
                    self.current_activeiter += 1;
                }
            }
        }
        self.clear_visit_count(graph);
    }
}

// ===========================================================================
// negateCondition / isComplex stubs (block.cc virtuals; STUB(W7) in block.rs)
// ===========================================================================

// `FlowBlock::negateCondition` and its subtype overrides (C++
// `block.cc:294/2355/3015/3071`) are realized as the method
// [`CollapseStructure::negate_condition_rec`] above: the topology half
// (`swapEdges`) runs in place on the structured graph, and the data-flow half
// (the leaf `BlockBasic` CBRANCH `boolean_flip`/`fallthru_true` op flags +
// the `BlockCondition` opcode) is recorded into `pending_flips` (op flags) and
// realized against the obank by `ActionBlockStructure::apply` after the collapse.


/// Surface the unported `BlockGraph::newBlockSwitch` (C++ `block.cc:1907`).
///
/// STUB(W7/W4): the switch *factory* needs `FlowBlock::getExitLeaf` and
/// `BlockSwitch::grabCaseBasic` (the latter reads `JumpTable` labels, W4) — both
/// left unported in `block.rs`, and the `BlockGraph` switch factory is not yet
/// public.  [`CollapseStructure::rule_block_switch`] performs the full match /
/// exit-block / skip-edge decision (the structuring novelty) but cannot build
/// the node here; this returns an `Err` so the stub is visible.  See losses.
fn new_block_switch_stub(_has_exit: bool) -> KunaResult<()> {
    Err(KunaError::lowlevel(
        "kuna rust port: BlockGraph::newBlockSwitch needs getExitLeaf + grabCaseBasic \
         (JumpTable labels, W4) which block.rs leaves as STUB(W7); not available at this \
         item's boundary",
    ))
}

// ===========================================================================
// CollapseStructure (blockaction.hh:192-226, blockaction.cc:1046-1893)
// ===========================================================================

/// \brief Build a code structure from a control-flow graph (C++ `CollapseStructure`).
///
/// Manages the main control-flow structuring algorithm: repeatedly search for
/// sub-graphs matching code-structure elements and collapse them; when stuck,
/// remove an edge (chosen by [`TraceDAG`]) and mark it unstructured.  Operates on
/// a [`BlockGraph`] (the `sblocks` graph) identified by its root [`BlockId`].
pub struct CollapseStructure<'a> {
    /// Have we made a search for unstructured edges in the final DAG (C++ `finaltrace`)
    finaltrace: bool,
    /// Have we generated a \e likely \e goto list for the current innermost loop
    /// (C++ `likelylistfull`)
    likelylistfull: bool,
    /// The current \e likely \e goto list (C++ `list<FloatingEdge> likelygoto`)
    likelygoto: Vec<FloatingEdge>,
    /// Index of the next most \e likely \e goto edge (C++ `likelyiter`)
    likelyiter: usize,
    /// The list of loop bodies (C++ `list<LoopBody> loopbody`)
    loopbody: Vec<LoopBody>,
    /// Current (innermost) loop being structured (index into `loopbody`)
    /// (C++ `loopbodyiter`)
    loopbodyiter: usize,
    /// The control-flow graph (C++ `BlockGraph &graph`)
    graph: &'a mut BlockGraph,
    /// The root BlockGraph node id within `graph`
    graph_id: BlockId,
    /// Number of data-flow changes made during structuring (C++ `dataflow_changecount`)
    dataflow_changecount: int4,
    /// After the first if fold, no schema in this pass leaves scratch marks.
    component_marks_clear: bool,
    /// bblocks `BlockBasic` ids whose underlying CBRANCH op needs its
    /// `boolean_flip`/`fallthru_true` flipped (the data-flow half of
    /// `BlockBasic::negateCondition`).  In C++ this flip happens in-place on the
    /// live `BlockBasic` (the `BlockCopy::copy` pointer); in the dual-arena port
    /// the op flags live in the `Funcdata` obank, so we record each flip here and
    /// apply (XOR-reduced — even flips cancel) after `collapseAll` returns, when
    /// `ActionBlockStructure::apply` holds `&mut Funcdata` again.
    pending_flips: Vec<BlockId>,
    /// bblocks `BlockBasic` ids that are \e complex (C++ `BlockBasic::isComplex`
    /// returned true).  Precomputed by `ActionBlockStructure::apply` over the
    /// live op lists (which the structuring graph — a BlockCopy mirror — does not
    /// own) and consulted by [`is_complex`] through the BlockCopy `copy` pointer.
    complex_blocks: std::collections::BTreeSet<BlockId>,
    /// Map from a **bblocks** `BlockBasic` id (the underlying switch block, i.e.
    /// the `BlockCopy::copy` of the switch's exit-leaf) to the `Funcdata::jumpvec`
    /// slot of its [`JumpTable`](crate::jumptable::JumpTable).  Precomputed by
    /// `ActionBlockStructure::apply` (which holds `&mut Funcdata`) so
    /// `new_block_switch` can attach the table to the `BlockSwitch` without a
    /// Funcdata back-pointer (C++ `BlockSwitch(ind)` does `ind->getJumptable()`).
    switch_blocks: std::collections::BTreeMap<BlockId, usize>,
    /// Per-switch case-edge topology resolved against the **bblocks** graph (the
    /// underlying basic blocks, whose in/out edges are never severed by the
    /// sblocks structuring).  Keyed by `(switch_bblocks_block, case_bblocks_block)`
    /// → `(outindex, isdefault)`.  This reproduces C++ `BlockSwitch::addCase`'s
    /// `basicbl->getInIndex(switchbl)` / `getInRevIndex` / `isDefaultBranch`, which
    /// in C++ runs on the live `BlockBasic` (`BlockCopy::subBlock(0)`) — the Rust
    /// port's dual-arena structuring graph (a BlockCopy mirror) can lose a case's
    /// in-edge once it is wrapped in a `BlockGoto`, so the case→outindex/default
    /// resolution must use the stable bblocks topology.  Precomputed in
    /// `ActionBlockStructure::apply` (which holds `&mut Funcdata`).
    switch_case_edges: std::collections::BTreeMap<(BlockId, BlockId), (int4, bool)>,
    /// (kuna, `option condfold`) the two admission-rule verdicts for every bblocks
    /// `BlockBasic`: Rule A (bounded, branch-free, comment-free printed-statement
    /// prefix in front of the trailing CBRANCH) and Rule B (statement-shape
    /// allowlist).  A *complex* sibling may be folded into a short-circuit condition
    /// operand when EITHER rule admits it — angr Phoenix's
    /// `MultiStatementExpression` relaxation; see
    /// [`crate::p8_structure::kuna_condfold`].  Empty (and every use dead) when the
    /// option is off.
    condfold_sets: crate::p8_structure::kuna_condfold::CondFoldSets,
    /// (kuna, `option condfold`) structuring nodes produced by a condfold-relaxed
    /// [`rule_block_or`](Self::rule_block_or) fold.  `BlockCondition::isComplex`
    /// delegates to sub-block 0, so a folded node whose *right* operand carries a
    /// comma chain would look trivial to `ruleBlockWhileDo` and the whole chain
    /// would be swallowed into a `while(...)` header.  [`is_complex`](Self::is_complex)
    /// reports these as complex unconditionally.
    condfolded: std::collections::BTreeSet<BlockId>,
    /// (kuna) Per-`bblocks`-block facts the `BlockCopy` mirror cannot read for
    /// itself — the artificial-halt type of a block's trailing `RETURN` and its
    /// start address.  Precomputed by `ActionBlockStructure::apply`; see
    /// [`crate::p8_structure::kuna_ifnoexit`].
    exitleaf_facts: crate::p8_structure::kuna_ifnoexit::ExitLeafFacts,
    /// (kuna) `KUNA_RS_DEBUG` decision trace for `rule_block_if_no_exit`.
    dbg_ifne: bool,
    /// (kuna) `ActionBlockStructure::apply` invocation index, for the trace.
    dbg_apply: u32,
    /// (kuna, `option guardarm`) break a two-eligible-arm `ruleBlockIfNoExit`
    /// tie by source layout instead of by out-index.
    guard_arm: bool,
    /// (kuna, `option loopcondhoist`) how this function's loop conditions are found.
    loop_cond: Option<crate::p8_structure::kuna_loopcond::Rule>,
    /// (kuna, `option loopcondhoist`) per loop with a known condition, its index
    /// in `loopbody` and the leaf whose test is the condition.
    loop_conds: Vec<(usize, BlockId)>,
    /// (kuna, `option loopcondhoist`) the rule made a choice upstream would not.
    rule_changed: bool,
    /// (kuna `nestedexit`) take a nested loop's other exit over its enclosing
    /// loop's head.
    nested_exit: bool,
    /// (kuna `nestedexit`) some nested loop had that choice.
    nested_exit_seen: bool,
}

impl<'a> CollapseStructure<'a> {
    /// Construct given a control-flow graph (C++ `CollapseStructure::CollapseStructure`,
    /// `blockaction.cc:1870`).  `graph_id` is the root BlockGraph node.
    pub fn new(graph: &'a mut BlockGraph, graph_id: BlockId) -> CollapseStructure<'a> {
        CollapseStructure {
            finaltrace: false,
            likelylistfull: false,
            likelygoto: Vec::new(),
            likelyiter: 0,
            loopbody: Vec::new(),
            loopbodyiter: 0,
            graph,
            graph_id,
            dataflow_changecount: 0,
            component_marks_clear: false,
            pending_flips: Vec::new(),
            complex_blocks: std::collections::BTreeSet::new(),
            switch_blocks: std::collections::BTreeMap::new(),
            switch_case_edges: std::collections::BTreeMap::new(),
            condfold_sets: Default::default(),
            condfolded: std::collections::BTreeSet::new(),
            exitleaf_facts: Default::default(),
            dbg_ifne: crate::p8_structure::kuna_ifnoexit::trace_enabled(),
            dbg_apply: 0,
            guard_arm: false,
            loop_cond: None,
            loop_conds: Vec::new(),
            rule_changed: false,
            nested_exit: false,
            nested_exit_seen: false,
        }
    }

    /// (kuna, `option loopcondhoist`) Install the loop-condition rule.
    pub fn with_loop_cond(mut self, rule: Option<crate::p8_structure::kuna_loopcond::Rule>) -> Self {
        self.loop_cond = rule;
        self
    }

    /// (kuna, `option loopcondhoist`) The block of loop `idx` whose test is its
    /// condition; the loop's body is marked.
    fn loop_condition(&self, idx: usize) -> Option<BlockId> {
        use crate::p8_structure::kuna_loopcond::{condition, Cond};
        let rule = self.loop_cond?;
        let lb = &self.loopbody[idx];
        let head = lb.get_head()?;
        let leaves = |bl: BlockId| {
            let b = self.graph.block(bl);
            let exits = (0..b.size_out()).any(|i| {
                let t = b.get_out(i);
                !b.is_goto_out(i) && !self.graph.block(t).is_mark() && !self.is_noreturn_exit(t)
            });
            (self.ifnoexit_arm_addr(bl), b.size_out() == 2 && !b.is_switch_out() && exits)
        };
        let latches: Vec<(Option<u64>, bool)> = lb.tails.iter().map(|&t| leaves(t)).collect();
        match condition(rule, leaves(head), &latches)? {
            Cond::Head => Some(head),
            Cond::Latch(i) => Some(lb.tails[i]),
        }
    }

    /// Could `ruleBlockIfNoExit` fold `bl` now?
    fn ifnoexit_eligible(&self, bl: BlockId) -> bool {
        let b = self.graph.block(bl);
        b.size_out() == 2
            && !b.is_switch_out()
            && (0..2).all(|i| b.get_out(i) != bl && !b.is_goto_out(i))
            && (self.ifnoexit_arm_eligible(bl, 0) || self.ifnoexit_arm_eligible(bl, 1))
    }

    /// Does the first block of `bl` end in a call that does not return?
    fn is_noreturn_exit(&self, bl: BlockId) -> bool {
        self.graph
            .get_front_leaf(bl)
            .and_then(|l| self.graph.block(l).get_copy())
            .is_some_and(|bb| self.exitleaf_facts.is_noreturn_halt(bb))
    }

    /// The top-level component holding `bl`.
    fn top_component(&self, bl: BlockId) -> Option<BlockId> {
        let mut cur = bl;
        while self.graph.block(cur).get_parent() != Some(self.graph_id) {
            cur = self.graph.block(cur).get_parent()?;
        }
        Some(cur)
    }

    /// Has loop `idx` not yet collapsed into one loop block?
    fn loop_live(&self, idx: usize) -> bool {
        let lb = &self.loopbody[idx];
        let Some(head) = lb.get_head().and_then(|h| self.top_component(h)) else {
            return false;
        };
        lb.tails.iter().any(|&t| self.top_component(t) != Some(head))
            || (0..self.graph.block(head).size_out()).any(|i| self.graph.block(head).get_out(i) == head)
    }

    /// (kuna, `option loopcondhoist`) The current nodes of the loop conditions, each
    /// with whether its loop still holds a live loop.
    fn loop_condition_nodes(&self) -> std::collections::BTreeMap<BlockId, bool> {
        // A live loop protects the conditions of all its proper ancestors.
        // Stop at a marked parent: its ancestors are already marked too.
        let mut has_live_inner = vec![false; self.loopbody.len()];
        for (idx, body) in self.loopbody.iter().enumerate() {
            let Some(mut parent) = body.immed_container else { continue };
            if has_live_inner[parent] || !self.loop_live(idx) {
                continue;
            }
            while !has_live_inner[parent] {
                has_live_inner[parent] = true;
                let Some(next) = self.loopbody[parent].immed_container else { break };
                parent = next;
            }
        }
        let mut out = std::collections::BTreeMap::new();
        for &(idx, c) in &self.loop_conds {
            if let Some(top) = self.top_component(c) {
                *out.entry(top).or_insert(false) |= has_live_inner[idx];
            }
        }
        out
    }

    /// (kuna `nestedexit`) Take a nested loop's other exit over its enclosing
    /// loop's head.  Builder method.
    pub fn with_nested_exit(mut self, nested_exit: bool) -> Self {
        self.nested_exit = nested_exit;
        self
    }

    /// (kuna) Install the `guardarm` verdict.  Builder method; hand-built
    /// unit-test graphs keep the upstream-identical default.
    pub fn with_guard_arm(mut self, guard_arm: bool) -> Self {
        self.guard_arm = guard_arm;
        self
    }

    /// (kuna) Install the precomputed exit-leaf facts (artificial-halt type and
    /// start address per `bblocks` block).  Builder method; hand-built unit-test
    /// graphs keep the empty default.
    pub fn with_exitleaf_facts(
        mut self,
        facts: crate::p8_structure::kuna_ifnoexit::ExitLeafFacts,
        apply_index: u32,
    ) -> Self {
        self.exitleaf_facts = facts;
        self.dbg_apply = apply_index;
        self
    }

    /// (kuna, `option condfold`) install the precomputed admission-rule verdicts (see
    /// [`kuna_condfold::compute_condfold_sets`](crate::p8_structure::kuna_condfold::compute_condfold_sets)).
    /// Builder method; the empty default (option off, and every hand-built unit-test
    /// graph) means "nothing is condfold-eligible", i.e. upstream-identical behavior.
    pub fn with_condfold_sets(
        mut self,
        condfold_sets: crate::p8_structure::kuna_condfold::CondFoldSets,
    ) -> Self {
        self.condfold_sets = condfold_sets;
        self
    }

    /// Install the precomputed set of \e complex bblocks `BlockBasic` ids (C++
    /// `BlockBasic::isComplex`), keyed by the bblocks id that each structuring
    /// BlockCopy's `copy` pointer references.  Builder method so existing callers
    /// (and the unit tests, whose hand-built graphs have no live op lists) keep
    /// the empty default — an empty set means "nothing is complex", matching the
    /// hand-built leaf blocks' trivial statement counts.
    pub fn with_complex_blocks(
        mut self,
        complex_blocks: std::collections::BTreeSet<BlockId>,
    ) -> Self {
        self.complex_blocks = complex_blocks;
        self
    }

    /// Seed the bblocks-switch-block → `jumpvec` index map (C++
    /// `BlockSwitch(ind)`'s `ind->getJumptable()` resolution, precomputed because
    /// the structuring graph has no Funcdata back-pointer).  Builder method;
    /// hand-built unit-test graphs keep the empty default.
    pub fn with_switch_blocks(
        mut self,
        switch_blocks: std::collections::BTreeMap<BlockId, usize>,
    ) -> Self {
        self.switch_blocks = switch_blocks;
        self
    }

    /// Seed the per-switch case-edge topology resolved against the bblocks graph
    /// (C++ `BlockSwitch::addCase`'s `basicbl->getInIndex(switchbl)` /
    /// `getInRevIndex` / `isDefaultBranch`).  Keyed by `(switch_bblocks_block,
    /// case_bblocks_block)` → `(outindex, isdefault)`.  Builder method; hand-built
    /// unit-test graphs keep the empty default (those compute the in-index from the
    /// sblocks topology, which is exact for un-wrapped leaf cases).
    pub fn with_switch_case_edges(
        mut self,
        switch_case_edges: std::collections::BTreeMap<(BlockId, BlockId), (int4, bool)>,
    ) -> Self {
        self.switch_case_edges = switch_case_edges;
        self
    }

    /// Get the number of data-flow changes (C++ `getChangeCount`).
    pub fn get_change_count(&self) -> int4 {
        self.dataflow_changecount
    }

    /// The XOR-reduced set of bblocks `BlockBasic` ids whose CBRANCH op must have
    /// its `boolean_flip`/`fallthru_true` toggled (the deferred data-flow half of
    /// `BlockBasic::negateCondition`).  Even numbers of flips on the same block
    /// cancel out (a double-negation), so we reduce to parity here.
    pub fn take_pending_flips(&mut self) -> Vec<BlockId> {
        let mut parity: std::collections::BTreeMap<BlockId, bool> = std::collections::BTreeMap::new();
        for &b in &self.pending_flips {
            let e = parity.entry(b).or_insert(false);
            *e = !*e;
        }
        parity.into_iter().filter(|&(_, v)| v).map(|(b, _)| b).collect()
    }

    /// The data-flow half of `FlowBlock::negateCondition` and its subtype
    /// overrides (C++ `block.cc:294/2355` + the `BlockCopy`/`BlockList`/
    /// `BlockCondition` virtuals in `block.hh:53` etc.).
    ///
    /// The **topology** half (`swapEdges` on every node visited) runs here exactly
    /// as in C++.  The **data-flow** half — flipping the `boolean_flip`/
    /// `fallthru_true` op flags on the leaf `BlockBasic`'s CBRANCH (reached via the
    /// `BlockCopy::copy` pointer) and flipping a `BlockCondition`'s opcode — is
    /// recorded into `pending_flips` (op flags) / applied to the structured node
    /// (opcode) so it can be realized against the obank after the collapse.
    /// Returns `true` if a data-flow change was made (the C++ return that drives
    /// `dataflow_changecount`).
    fn negate_condition_rec(&mut self, bl: BlockId, toporbottom: bool) -> bool {
        let bt = self.graph.block(bl).get_type();
        let res = match bt {
            // BlockCopy::negateCondition: `copy` is the bblocks BlockBasic — record
            // its op-flag flip, then swap.
            BlockType::Copy => {
                if let Some(copy) = self.graph.block(bl).get_copy() {
                    self.pending_flips.push(copy);
                }
                true
            }
            // BlockList::negateCondition: negate the last block, then swap this
            // node's edges.
            BlockType::Ls => {
                let sz = self.graph.block(bl).get_size();
                if sz > 0 {
                    let last = self.graph.block(bl).get_block(sz - 1);
                    self.negate_condition_rec(last, false)
                } else {
                    false
                }
            }
            // BlockCondition::negateCondition: distribute the NOT to both sides,
            // flip the AND/OR opcode, then swap this node's edges.
            BlockType::Condition => {
                let b0 = self.graph.block(bl).get_block(0);
                let b1 = self.graph.block(bl).get_block(1);
                let r0 = self.negate_condition_rec(b0, false);
                let r1 = self.negate_condition_rec(b1, false);
                self.graph.block_mut(bl).flip_condition_opcode();
                r0 || r1
            }
            // base FlowBlock::negateCondition: edge swap only, no data-flow change.
            _ => false,
        };
        if toporbottom {
            self.graph.swap_edges(bl);
        }
        res
    }

    /// Number of components in the structuring graph (C++ `graph.getSize()`).
    fn size(&self) -> int4 {
        self.graph.block(self.graph_id).get_size()
    }
    /// The i-th component (C++ `graph.getBlock(i)`).
    fn block_at(&self, i: int4) -> BlockId {
        self.graph.block(self.graph_id).get_block(i)
    }

    /// \brief Mark FlowBlocks \b only reachable from a given root (C++
    /// `CollapseStructure::onlyReachableFromRoot`, `blockaction.cc:1052`).
    fn only_reachable_from_root(&mut self, root: BlockId, body: &mut Vec<BlockId>) {
        let mut trial: Vec<BlockId> = Vec::new();
        let mut i = 0;
        self.graph.block_mut(root).set_mark();
        body.push(root);
        while i < body.len() {
            let bl = body[i];
            i += 1;
            let sizeout = self.graph.block(bl).size_out();
            for j in 0..sizeout {
                let curbl = self.graph.block(bl).get_out(j);
                if self.graph.block(curbl).is_mark() {
                    continue;
                }
                let mut count = self.graph.block(curbl).get_visit_count();
                if count == 0 {
                    trial.push(curbl); // New possible extension
                }
                count += 1;
                self.graph.block_mut(curbl).set_visit_count(count);
                if count == self.graph.block(curbl).size_in() {
                    self.graph.block_mut(curbl).set_mark();
                    body.push(curbl);
                }
            }
        }
        for i in 0..trial.len() {
            self.graph.block_mut(trial[i]).set_visit_count(0); // Make sure to clear the count
        }
    }

    /// Mark edges exiting the body as \e unstructured gotos (C++
    /// `CollapseStructure::markExitsAsGotos`, `blockaction.cc:1083`).  Returns the
    /// number of edges marked.
    fn mark_exits_as_gotos(&mut self, body: &[BlockId]) -> KunaResult<int4> {
        let mut changecount = 0;
        for i in 0..body.len() {
            let bl = body[i];
            let sizeout = self.graph.block(bl).size_out();
            for j in 0..sizeout {
                let curbl = self.graph.block(bl).get_out(j);
                if !self.graph.block(curbl).is_mark() {
                    self.graph.set_goto_branch(bl, j)?; // mark edge as goto
                    changecount += 1;
                }
            }
        }
        Ok(changecount)
    }

    /// Mark edges between root components as \e unstructured gotos (C++
    /// `CollapseStructure::clipExtraRoots`, `blockaction.cc:1108`).  Returns
    /// `true` if any cross-over edges were found (and marked).
    fn clip_extra_roots(&mut self) -> KunaResult<bool> {
        for i in 1..self.size() {
            // Skip the canonical root
            let bl = self.block_at(i);
            if self.graph.block(bl).size_in() != 0 {
                continue;
            }
            let mut body: Vec<BlockId> = Vec::new();
            self.only_reachable_from_root(bl, &mut body);
            let count = self.mark_exits_as_gotos(&body)?;
            LoopBody::clear_marks(&body, self.graph);
            if count != 0 {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Identify all the loops in this graph (C++ `CollapseStructure::labelLoops`,
    /// `blockaction.cc:1126`).  Creates a [`LoopBody`] for each back-edge; returns
    /// the `looporder` index list (into `self.loopbody`) sorted by head/tail.
    fn label_loops(&mut self) -> Vec<usize> {
        let mut looporder: Vec<usize> = Vec::new();
        for i in 0..self.size() {
            let bl = self.block_at(i);
            let sizein = self.graph.block(bl).size_in();
            for j in 0..sizein {
                if self.graph.block(bl).is_back_edge_in(j) {
                    // back-edge coming in must be from the bottom of a loop
                    let loopbottom = self.graph.block(bl).get_in(j);
                    let mut lb = LoopBody::new(bl);
                    lb.add_tail(loopbottom);
                    looporder.push(self.loopbody.len());
                    self.loopbody.push(lb);
                }
            }
        }
        // Split-borrow `graph` (read-only here) and `loopbody` immutably so the
        // sort comparator can read both without re-borrowing `self`.
        let graph: &BlockGraph = self.graph;
        let loopbody = &self.loopbody;
        looporder.sort_by(|&a, &b| LoopBody::compare_ends(&loopbody[a], &loopbody[b], graph));
        looporder
    }

    /// Identify and label all loop structure for this graph (C++
    /// `CollapseStructure::orderLoopBodies`, `blockaction.cc:1148`).
    fn order_loop_bodies(&mut self) {
        let mut looporder = self.label_loops();
        if !self.loopbody.is_empty() {
            let oldsize = looporder.len();
            LoopBody::merge_identical_heads(&mut looporder, &mut self.loopbody);
            if oldsize != looporder.len() {
                // If there was merging, drop subsumed loop bodies (head == None).
                // Keep the looporder indices valid by remapping after compaction.
                let mut keep: Vec<usize> = Vec::new();
                for idx in 0..self.loopbody.len() {
                    if self.loopbody[idx].get_head().is_some() {
                        keep.push(idx);
                    }
                }
                // Build remap old-index -> new-index
                let mut remap = vec![usize::MAX; self.loopbody.len()];
                for (newi, &oldi) in keep.iter().enumerate() {
                    remap[oldi] = newi;
                }
                let mut compacted: Vec<LoopBody> = Vec::with_capacity(keep.len());
                for &oldi in &keep {
                    let mut lb = self.loopbody[oldi].clone();
                    if let Some(ic) = lb.immed_container {
                        lb.immed_container = if remap[ic] == usize::MAX { None } else { Some(remap[ic]) };
                    }
                    compacted.push(lb);
                }
                self.loopbody = compacted;
                looporder = looporder.iter().map(|&o| remap[o]).filter(|&n| n != usize::MAX).collect();
            }
            // Build the sorted head-index lookup for LoopBody::find.
            let lookup = self.build_looporder_lookup(&looporder);
            for idx in 0..self.loopbody.len() {
                let mut body: Vec<BlockId> = Vec::new();
                self.loopbody[idx].find_base(&mut body, self.graph);
                LoopBody::label_containments(
                    &body,
                    &looporder,
                    &mut self.loopbody,
                    idx,
                    self.graph,
                    &lookup,
                );
                LoopBody::clear_marks(&body, self.graph);
            }
            // loopbody.sort(): by depth (deepest first), stable.
            self.stable_sort_loopbody_by_depth();
            for idx in 0..self.loopbody.len() {
                let mut body: Vec<BlockId> = Vec::new();
                self.loopbody[idx].find_base(&mut body, self.graph);
                let cond = self.loop_condition(idx);
                let current = &self.loopbody[idx];
                let mut exit = current.choose_exit(&body, self.graph, &self.loopbody, None, None);
                if let Some(c) = cond {
                    self.loop_conds.push((idx, c));
                    let preferred = current.choose_exit(&body, self.graph, &self.loopbody, cond, None);
                    self.rule_changed |= exit != preferred;
                    exit = preferred;
                }
                // (kuna `nestedexit`)
                if let Some(other) =
                    crate::p8_structure::kuna_nestedexit::other_exit(current, &body, self.graph, &self.loopbody, cond, exit)
                {
                    self.nested_exit_seen = true;
                    if self.nested_exit {
                        exit = Some(other);
                    }
                }
                let current = &mut self.loopbody[idx];
                current.exitblock = exit;
                current.order_tails(self.graph);
                current.extend(&mut body, self.graph);
                current.label_exit_edges(&body, self.graph);
                LoopBody::clear_marks(&body, self.graph);
            }
        }
        self.likelylistfull = false;
        self.loopbodyiter = 0;
    }

    /// Stable-sort `loopbody` by depth, deepest first (C++ `loopbody.sort()` with
    /// `operator<` ordering by `depth > op2.depth`).  Re-maps `immed_container`
    /// indices through the permutation.
    fn stable_sort_loopbody_by_depth(&mut self) {
        let n = self.loopbody.len();
        let mut order: Vec<usize> = (0..n).collect();
        // Stable sort by depth descending (operator<: a < b iff a.depth > b.depth).
        order.sort_by(|&a, &b| self.loopbody[b].depth.cmp(&self.loopbody[a].depth));
        let mut remap = vec![usize::MAX; n];
        for (newi, &oldi) in order.iter().enumerate() {
            remap[oldi] = newi;
        }
        let mut sorted: Vec<LoopBody> = Vec::with_capacity(n);
        for &oldi in &order {
            let mut lb = self.loopbody[oldi].clone();
            if let Some(ic) = lb.immed_container {
                lb.immed_container = Some(remap[ic]);
            }
            sorted.push(lb);
        }
        self.loopbody = sorted;
    }

    /// Build the sorted `(head_index, loopbody_index)` lookup that
    /// `LoopBody::find` binary-searches (the C++ `looporder` vector is already
    /// sorted by head index after `mergeIdenticalHeads`).
    fn build_looporder_lookup(&self, looporder: &[usize]) -> Vec<(int4, usize)> {
        let mut lookup: Vec<(int4, usize)> = looporder
            .iter()
            .map(|&idx| {
                let head = self.loopbody[idx].get_head().expect("looporder head");
                (self.graph.block(head).get_index(), idx)
            })
            .collect();
        lookup.sort_by_key(|&(h, _)| h);
        lookup
    }

    /// Find likely \e unstructured edges within the innermost loop body (C++
    /// `CollapseStructure::updateLoopBody`, `blockaction.cc:1193`).  Returns
    /// `true` if there are likely unstructured edges left to provide.
    fn update_loop_body(&mut self) -> bool {
        if self.finaltrace {
            // If we've already performed trace on DAG with no likely goto edges
            return false; // don't repeat the trace
        }
        let mut loopbottom: Option<BlockId> = None;
        let mut looptop: Option<BlockId> = None;
        while self.loopbodyiter < self.loopbody.len() {
            loopbottom = self.loopbody[self.loopbodyiter].update(self.graph, self.graph_id);
            if loopbottom.is_some() {
                looptop = self.loopbody[self.loopbodyiter].get_head();
                if loopbottom == looptop {
                    // Check for single node looping back to itself
                    self.likelygoto.clear();
                    self.likelygoto
                        .push(FloatingEdge::new(looptop.unwrap(), looptop.unwrap()));
                    self.likelyiter = 0;
                    self.likelylistfull = true;
                    return true;
                }
                if !self.likelylistfull || self.likelyiter != self.likelygoto.len() {
                    break; // Loop still exists
                }
            }
            self.loopbodyiter += 1;
            self.likelylistfull = false; // Need to generate likely list for new loopbody (or no loopbody)
            loopbottom = None;
        }
        if self.likelylistfull && self.likelyiter != self.likelygoto.len() {
            return true;
        }

        // Need to generate likely gotos for a new inner loop or DAG
        self.likelygoto.clear();
        {
            let graph_id = self.graph_id;
            let mut likely = std::mem::take(&mut self.likelygoto);
            {
                let mut tracer = TraceDAG::new(&mut likely);
                if let Some(lb) = loopbottom {
                    tracer.add_root(looptop.unwrap()); // Trace from the top of the loop
                    tracer.set_finish_block(lb);
                    self.loopbody[self.loopbodyiter].set_exit_marks(self.graph, graph_id);
                } else {
                    for i in 0..self.size() {
                        let bl = self.block_at(i);
                        if self.graph.block(bl).size_in() == 0 {
                            tracer.add_root(bl);
                        }
                    }
                }
                tracer.initialize();
                tracer.push_branches(self.graph);
            }
            self.likelygoto = likely;
        }
        self.likelylistfull = true; // Mark likelygoto generation complete
        if let Some(_lb) = loopbottom {
            let graph_id = self.graph_id;
            let mut likely = std::mem::take(&mut self.likelygoto);
            self.loopbody[self.loopbodyiter].emit_likely_edges(&mut likely, self.graph, graph_id);
            self.likelygoto = likely;
            self.loopbody[self.loopbodyiter].clear_exit_marks(self.graph, graph_id);
        } else if self.likelygoto.is_empty() {
            self.finaltrace = true; // No loops left and trace didn't find gotos
            return false;
        }
        self.likelyiter = 0;
        true
    }

    /// Select an edge to mark as \e unstructured (C++ `CollapseStructure::selectGoto`,
    /// `blockaction.cc:1260`).  Returns the FlowBlock whose outgoing edge was
    /// marked, or `None`.  Errors (the C++ `throw LowlevelError`) if it cannot
    /// finish collapsing.
    fn select_goto(&mut self) -> KunaResult<Option<BlockId>> {
        while self.update_loop_body() {
            while self.likelyiter != self.likelygoto.len() {
                let graph_id = self.graph_id;
                let (startbl, outedge) =
                    self.likelygoto[self.likelyiter].get_current_edge(self.graph, graph_id);
                self.likelyiter += 1;
                if let Some(startbl) = startbl {
                    self.graph.set_goto_branch(startbl, outedge)?; // Mark selected branch as goto
                    return Ok(Some(startbl));
                }
            }
        }
        if !self.clip_extra_roots()? {
            // (kuna, `option loopcondhoist`) An inner loop that gotos took apart
            // never becomes one block. The condition waiting for it goes now.
            if self.release_loop_conditions() {
                self.finaltrace = false;
                return Ok(None);
            }
            return Err(KunaError::lowlevel("Could not finish collapsing block structure"));
        }
        Ok(None)
    }

    fn release_loop_conditions(&mut self) -> bool {
        !std::mem::take(&mut self.loop_conds).is_empty()
    }

    /// Attempt to apply a BlockList structure (C++ `CollapseStructure::ruleBlockCat`,
    /// `blockaction.cc:1284`).
    fn rule_block_cat(&mut self, bl: BlockId) -> KunaResult<bool> {
        if self.graph.block(bl).size_out() != 1 {
            return Ok(false);
        }
        if self.graph.block(bl).is_switch_out() {
            return Ok(false);
        }
        if self.graph.block(bl).size_in() == 1
            && self.graph.block(self.graph.block(bl).get_in(0)).size_out() == 1
        {
            return Ok(false); // Must be start of chain
        }
        let mut outblock = self.graph.block(bl).get_out(0);
        if outblock == bl {
            return Ok(false); // No looping
        }
        if self.graph.block(outblock).size_in() != 1 {
            return Ok(false); // Nothing else can hit outblock
        }
        if !self.graph.block(bl).is_decision_out(0) {
            return Ok(false); // Not a goto or a loopbottom
        }
        if self.graph.block(outblock).is_switch_out() {
            return Ok(false); // Switch must be resolved first
        }

        let mut nodes: Vec<BlockId> = Vec::new();
        nodes.push(bl); // The first two blocks being concatenated
        nodes.push(outblock);

        while self.graph.block(outblock).size_out() == 1 {
            let outbl2 = self.graph.block(outblock).get_out(0);
            if outbl2 == bl {
                break; // No looping
            }
            if self.graph.block(outbl2).size_in() != 1 {
                break; // Nothing else can hit outblock
            }
            if !self.graph.block(outblock).is_decision_out(0) {
                break; // Don't use loop bottom
            }
            if self.graph.block(outbl2).is_switch_out() {
                break; // Switch must be resolved first
            }
            outblock = outbl2;
            nodes.push(outblock); // Extend the cat chain
        }

        let graph_id = self.graph_id;
        self.graph.new_block_list(graph_id, &nodes)?; // Concatenate into a single block
        Ok(true)
    }

    /// Is structuring block `bl` too complex to be a condition clause (C++
    /// `FlowBlock::isComplex` virtual dispatch)?
    ///
    /// Faithful to the upstream override set (`decompiler/cpp/block.hh`):
    ///   * base `FlowBlock::isComplex` (block.hh:254) returns `true` — every
    ///     graph subtype without an override (**BlockList, BlockIf, ...**) is
    ///     unconditionally complex;
    ///   * `BlockBasic::isComplex` (block.cc:2403) is the statement-count test,
    ///     precomputed over the live op lists into `complex_blocks` (keyed by
    ///     the bblocks id);
    ///   * `BlockCopy::isComplex` (block.hh:549) delegates to the copied block
    ///     — the `complex_blocks` lookup through the `copy` pointer;
    ///   * `BlockCondition::isComplex` (block.hh:649) delegates to
    ///     `getBlock(0)`.
    ///
    /// Note this is *not* a front-leaf descent: a compound condition block
    /// (e.g. the BlockList a `ruleBlockWhileDo` condition can collapse to) is
    /// complex regardless of how trivial its front `BlockBasic` is — that is
    /// what forces the valid `while(true){...; if (cond) break;}` overflow
    /// syntax instead of inlining statements into the `while(...)` parens.
    pub(crate) fn is_complex(&self, bl: BlockId) -> bool {
        let mut bl = bl;
        loop {
            // (kuna, `option condfold`) a node produced by a condfold-relaxed fold
            // is complex regardless of its left operand: its RIGHT operand carries
            // a comma chain that `BlockCondition::isComplex`'s delegation to
            // sub-block 0 cannot see, and `ruleBlockWhileDo` must never lift that
            // chain into a `while(...)` header.  Checked BEFORE the Condition
            // delegation.  Empty set when the option is off.
            if !self.condfolded.is_empty() && self.condfolded.contains(&bl) {
                return true;
            }
            match self.graph.block(bl).get_type() {
                // BlockCopy: the copied BlockBasic's statement-count verdict,
                // precomputed in `complex_blocks`.
                BlockType::Copy => {
                    return match self.graph.block(bl).get_copy() {
                        Some(basic) => self.complex_blocks.contains(&basic),
                        None => true,
                    };
                }
                // BlockCondition: delegate to the first sub-block.
                BlockType::Condition => bl = self.graph.block(bl).get_block(0),
                // Everything else inherits the base FlowBlock::isComplex
                // default `true`.
                _ => return true,
            }
        }
    }

    /// Attempt to apply a BlockCondition structure (C++ `CollapseStructure::ruleBlockOr`,
    /// `blockaction.cc:1321`).
    fn rule_block_or(&mut self, bl: BlockId) -> KunaResult<bool> {
        if self.graph.block(bl).size_out() != 2 {
            return Ok(false);
        }
        if self.graph.block(bl).is_goto_out(0) {
            return Ok(false);
        }
        if self.graph.block(bl).is_goto_out(1) {
            return Ok(false);
        }
        if self.graph.block(bl).is_switch_out() {
            return Ok(false);
        }
        for i in 0..2 {
            let orblock = self.graph.block(bl).get_out(i); // False out is other part of OR
            if orblock == bl {
                continue; // orblock cannot be same block
            }
            if self.graph.block(orblock).size_in() != 1 {
                continue; // Nothing else can hit orblock
            }
            if self.graph.block(orblock).size_out() != 2 {
                continue; // orblock must also be binary condition
            }
            if self.graph.block(orblock).is_interior_goto_target() {
                continue; // No unstructured jumps into or
            }
            if self.graph.block(orblock).is_switch_out() {
                continue;
            }
            if self.graph.block(bl).is_back_edge_out(i) {
                continue; // Don't use loop branch to get to orblock
            }
            // (kuna, `option condfold`) upstream declines outright on a complex
            // sibling.  When condfold is on, a complex sibling is still accepted if
            // EITHER admission rule takes it — angr Phoenix's
            // MultiStatementExpression relaxation.  See
            // [`crate::p8_structure::kuna_condfold`].
            let relaxed = if self.is_complex(orblock) {
                if !self.condfold_ok(bl, orblock) {
                    continue;
                }
                true
            } else {
                false
            };
            let clauseblock = self.graph.block(bl).get_out(1 - i);
            if clauseblock == bl {
                continue; // No looping
            }
            if clauseblock == orblock {
                continue;
            }
            let mut j = 0;
            while j < 2 {
                if clauseblock == self.graph.block(orblock).get_out(j) {
                    break;
                }
                j += 1;
            }
            if j == 2 {
                continue;
            }
            if self.graph.block(orblock).get_out(1 - j) == bl {
                continue; // No looping
            }
            // (kuna `loopcontinue auto`) tests written as different jump statements stay apart.
            if !crate::p8_structure::kuna_o0jumps::may_join(self.graph, bl, 1 - i, orblock, j as int4) {
                continue;
            }

            if i == 1 {
                // orblock needs to be false out of bl
                if self.negate_condition_rec(bl, true) {
                    self.dataflow_changecount += 1;
                }
            }
            if j == 0 {
                // clauseblock needs to be true out of orblock
                if self.negate_condition_rec(orblock, true) {
                    self.dataflow_changecount += 1;
                }
            }

            let graph_id = self.graph_id;
            let newcond = self.graph.new_block_condition(graph_id, bl, orblock)?;
            if relaxed {
                // (kuna, `option condfold`) the right operand carries a comma
                // chain: force the folded node complex so `ruleBlockWhileDo` can
                // never hoist it into a `while(...)` header.
                self.condfolded.insert(newcond);
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// (kuna, `option condfold`) may the fold of `bl` with the *complex* sibling
    /// `orblock` proceed anyway?  The union of the two admission rules — see
    /// [`crate::p8_structure::kuna_condfold`] for why they are a union and not an
    /// intersection.
    ///
    /// * **Rule A (bounded prefix).**  `orblock` is a
    ///   [`BlockCopy`](crate::block::BlockKind::Copy) of a single bblocks
    ///   `BlockBasic` in the precomputed `prefix` set.  A `BlockList`/`BlockIf`/
    ///   `BlockCondition` operand can render braces, multiple lines, or a label
    ///   inside the parentheses — i.e. invalid C — so this rule never takes one.
    /// * **Rule B (statement shape).**  [`Self::shape_admits`] — the allowlist
    ///   verdict plus the expression-size caps, which additionally permits a nested
    ///   `BlockCondition` operand so a guard *cascade* can fold.
    ///
    /// Always `false` when the option is off (both sets are empty).
    fn condfold_ok(&self, bl: BlockId, orblock: BlockId) -> bool {
        if self.condfold_sets.is_empty() {
            return false;
        }
        // Rule A.
        if self.graph.block(orblock).get_type() == BlockType::Copy {
            if let Some(basic) = self.graph.block(orblock).get_copy() {
                if self.condfold_sets.prefix.contains(&basic) {
                    crate::p8_structure::kuna_condfold::trace_admit_fold(
                        "CollapseStructure",
                        "prefix",
                        bl,
                        orblock,
                    );
                    return true;
                }
            }
        }
        // Rule B.
        self.shape_admits(bl, orblock)
    }

    /// (kuna, `option condfold`, Rule B) Is `bl` safe to absorb into a short-circuit
    /// condition as a **comma-separated multi-statement operand** under the
    /// statement-shape allowlist, even though [`Self::is_complex`] says it exceeds
    /// Ghidra's readability budget?
    ///
    /// Mirrors [`Self::is_complex`]'s virtual dispatch, but resolves through the
    /// precomputed `shape` map:
    ///
    ///   * `BlockCopy` — admissible when the copied `BlockBasic` passed Rule B, or
    ///     when it is not complex at all (already accepted upstream).  A block that
    ///     only passed *Rule A* is deliberately NOT admitted here: Rule A's cap is
    ///     up to 9 printed statements, which the expression-size caps below have no
    ///     honest way to charge, so a Rule-A block may only ever be the direct
    ///     operand of one fold (which is exactly what #193 shipped).
    ///   * `BlockCondition` — **both** sub-blocks must be admissible.  Unlike
    ///     `isComplex`, this is not a `getBlock(0)`-only delegation: when a
    ///     `BlockCondition` is nested as the *right* operand of another fold,
    ///     `PrintC::emit_block_condition` emits both of its sub-blocks under
    ///     `COMMA_SEPARATE`, so both must render as expressions.
    ///   * anything else — declined (a `BlockList`/`BlockIf`/loop can never be an
    ///     expression).
    fn is_shape_foldable(&self, bl: BlockId) -> bool {
        match self.graph.block(bl).get_type() {
            BlockType::Copy => match self.graph.block(bl).get_copy() {
                Some(basic) => {
                    self.condfold_sets.shape.contains_key(&basic)
                        || !self.complex_blocks.contains(&basic)
                }
                None => false,
            },
            BlockType::Condition => {
                let b0 = self.graph.block(bl).get_block(0);
                let b1 = self.graph.block(bl).get_block(1);
                self.is_shape_foldable(b0) && self.is_shape_foldable(b1)
            }
            _ => false,
        }
    }

    /// (kuna, `option condfold`, Rule B) Number of condition leaves under `bl` — 1 for
    /// a leaf, the sum of both operands for a `BlockCondition`.  Caps how wide a
    /// compound condition a relaxed fold may build (`collapse_conditions` is a fixpoint
    /// loop with no natural bound).
    fn cond_leaf_count(&self, bl: BlockId) -> int4 {
        match self.graph.block(bl).get_type() {
            BlockType::Condition => {
                let b0 = self.graph.block(bl).get_block(0);
                let b1 = self.graph.block(bl).get_block(1);
                self.cond_leaf_count(b0) + self.cond_leaf_count(b1)
            }
            _ => 1,
        }
    }

    /// (kuna, `option condfold`, Rule B) Conservatively-scored printed statements that
    /// `bl` would contribute to a comma-separated condition.  A leaf with no recorded
    /// score is charged the per-block maximum
    /// [`MAX_SHAPE_STMTS`](crate::p8_structure::kuna_condfold::MAX_SHAPE_STMTS) (a
    /// not-complex block holds at most that many by definition), so the sum is always
    /// an upper bound.
    fn cond_stmt_count(&self, bl: BlockId) -> int4 {
        let cap = crate::p8_structure::kuna_condfold::MAX_SHAPE_STMTS;
        match self.graph.block(bl).get_type() {
            BlockType::Condition => {
                let b0 = self.graph.block(bl).get_block(0);
                let b1 = self.graph.block(bl).get_block(1);
                self.cond_stmt_count(b0) + self.cond_stmt_count(b1)
            }
            BlockType::Copy => match self.graph.block(bl).get_copy() {
                Some(basic) => self
                    .condfold_sets
                    .shape
                    .get(&basic)
                    .map(|v| v.scored)
                    .unwrap_or(cap),
                None => cap,
            },
            _ => cap,
        }
    }

    /// (kuna, `option condfold`, Rule B) May the fold of `bl` with the complex
    /// `orblock` proceed under the statement-shape rule?  The per-block allowlist and
    /// caps were resolved when `condfold_sets` was precomputed; this is the
    /// expression-size half.
    fn shape_admits(&self, bl: BlockId, orblock: BlockId) -> bool {
        if self.condfold_sets.shape.is_empty() {
            return false;
        }
        if !self.is_shape_foldable(orblock) {
            return false;
        }
        if self.cond_leaf_count(bl) + self.cond_leaf_count(orblock)
            > crate::p8_structure::kuna_condfold::MAX_JOIN_LEAVES
        {
            return false;
        }
        // Only `orblock` renders under COMMA_SEPARATE at this fold; `bl`'s leading
        // statements are emitted by the NO_BRANCH pass ahead of the `if`.  But a later
        // fold can nest this whole BlockCondition as someone else's right operand, at
        // which point every leaf prints inside the expression — so budget both sides.
        if self.cond_stmt_count(bl) + self.cond_stmt_count(orblock)
            > crate::p8_structure::kuna_condfold::MAX_JOIN_TOTAL_STMTS
        {
            return false;
        }
        crate::p8_structure::kuna_condfold::trace_admit_fold(
            "CollapseStructure",
            "shape",
            bl,
            orblock,
        );
        true
    }

    /// Attempt to apply a 2-component form of BlockIf (C++
    /// `CollapseStructure::ruleBlockProperIf`, `blockaction.cc:1378`).
    fn rule_block_proper_if(&mut self, bl: BlockId) -> bool {
        if self.graph.block(bl).size_out() != 2 {
            return false; // Must be binary condition
        }
        if self.graph.block(bl).is_switch_out() {
            return false;
        }
        if self.graph.block(bl).get_out(0) == bl {
            return false; // No loops
        }
        if self.graph.block(bl).get_out(1) == bl {
            return false;
        }
        if self.graph.block(bl).is_goto_out(0) {
            return false; // Neither branch must be unstructured
        }
        if self.graph.block(bl).is_goto_out(1) {
            return false;
        }
        for i in 0..2 {
            let clauseblock = self.graph.block(bl).get_out(i);
            if self.graph.block(clauseblock).size_in() != 1 {
                continue; // Nothing else can hit clauseblock
            }
            if self.graph.block(clauseblock).size_out() != 1 {
                continue; // Only one way out of clause
            }
            if self.graph.block(clauseblock).is_switch_out() {
                continue; // Don't use switch
            }
            if !self.graph.block(bl).is_decision_out(i) {
                continue; // Don't use loopbottom or exit
            }
            if self.graph.block(clauseblock).is_goto_out(0) {
                continue; // No unstructured jumps out of clause
            }
            let outblock = self.graph.block(clauseblock).get_out(0);
            if outblock != self.graph.block(bl).get_out(1 - i) {
                continue; // Path after clause must be the same
            }

            if i == 0 {
                // Clause must be true
                if self.negate_condition_rec(bl, true) {
                    self.dataflow_changecount += 1;
                }
            }

            let graph_id = self.graph_id;
            self.graph.new_block_if_in_pass(graph_id, bl, clauseblock, self.component_marks_clear);
            self.component_marks_clear = true;
            return true;
        }
        false
    }

    /// Attempt to apply a 3-component form of BlockIf (C++
    /// `CollapseStructure::ruleBlockIfElse`, `blockaction.cc:1416`).
    fn rule_block_if_else(&mut self, bl: BlockId) -> bool {
        if self.graph.block(bl).size_out() != 2 {
            return false; // Must be binary condition
        }
        if self.graph.block(bl).is_switch_out() {
            return false;
        }
        if !self.graph.block(bl).is_decision_out(0) {
            return false;
        }
        if !self.graph.block(bl).is_decision_out(1) {
            return false;
        }

        let tc = self.graph.block(bl).get_true_out();
        let fc = self.graph.block(bl).get_false_out();
        if self.graph.block(tc).size_in() != 1 {
            return false; // Nothing else must hit true clause
        }
        if self.graph.block(fc).size_in() != 1 {
            return false; // Nothing else must hit false clause
        }

        if self.graph.block(tc).size_out() != 1 {
            return false; // Only one exit from clause
        }
        if self.graph.block(fc).size_out() != 1 {
            return false; // Only one exit from clause
        }
        let outblock = self.graph.block(tc).get_out(0);
        if outblock == bl {
            return false; // No loops
        }
        if outblock != self.graph.block(fc).get_out(0) {
            return false; // Clauses must exit to same place
        }

        if self.graph.block(tc).is_switch_out() {
            return false;
        }
        if self.graph.block(fc).is_switch_out() {
            return false;
        }
        if self.graph.block(tc).is_goto_out(0) {
            return false;
        }
        if self.graph.block(fc).is_goto_out(0) {
            return false;
        }

        let graph_id = self.graph_id;
        self.graph.new_block_if_else(graph_id, bl, tc, fc);
        true
    }

    /// Attempt to apply the BlockGoto or BlockMultiGoto structure (C++
    /// `CollapseStructure::ruleBlockGoto`, `blockaction.cc:1450`).
    fn rule_block_goto(&mut self, bl: BlockId) -> KunaResult<bool> {
        let sizeout = self.graph.block(bl).size_out();
        for i in 0..sizeout {
            if self.graph.block(bl).is_goto_out(i) {
                if self.graph.block(bl).is_switch_out() {
                    let graph_id = self.graph_id;
                    self.graph.new_block_multi_goto(graph_id, bl, i);
                    return Ok(true);
                }
                if sizeout == 2 {
                    if !self.graph.block(bl).is_goto_out(1) {
                        // True branch must be goto
                        if self.negate_condition_rec(bl, true) {
                            self.dataflow_changecount += 1;
                        }
                    }
                    let graph_id = self.graph_id;
                    self.graph.new_block_if_goto(graph_id, bl)?;
                    return Ok(true);
                }
                if sizeout == 1 {
                    let graph_id = self.graph_id;
                    self.graph.new_block_goto(graph_id, bl);
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// (kuna, trace) One-line description of a structuring node: index, type,
    /// the start address of its front leaf, and its in/out degree.
    fn dbg_node(&self, bl: BlockId) -> String {
        let b = self.graph.block(bl);
        let ty = format!("{:?}", b.get_type());
        let addr = self
            .graph
            .get_front_leaf(bl)
            .and_then(|lf| self.graph.block(lf).get_copy())
            .and_then(|bb| self.exitleaf_facts.addr.get(&bb).copied())
            .map(|a| format!("0x{a:x}"))
            .unwrap_or_else(|| "?".to_string());
        format!("#{}@{}:{} in={} out={}", b.get_index(), addr, ty, b.size_in(), b.size_out())
    }

    /// (kuna, trace) The artificial-halt type of a structuring node's exit leaf.
    fn dbg_exit_halt(&self, bl: BlockId) -> String {
        match self.graph.get_exit_leaf(bl).and_then(|lf| self.graph.block(lf).get_copy()) {
            Some(bb) => crate::p8_structure::kuna_ifnoexit::halt_str(
                self.exitleaf_facts.halt_type(bb),
            ),
            None => "noleaf".to_string(),
        }
    }

    /// (kuna, trace) Is `bl` still a live loop head in the `loopbody` list?
    fn dbg_loop_head(&self, bl: BlockId) -> String {
        for lb in self.loopbody.iter() {
            if lb.get_head() == Some(bl) {
                return format!("yes(depth={})", lb.depth);
            }
        }
        "no".to_string()
    }

    /// (kuna, trace) Would [`rule_block_while_do`](Self::rule_block_while_do)
    /// fire on `bl` right now?  Read-only mirror of its predicate.
    fn dbg_whiledo_would(&self, bl: BlockId) -> String {
        let b = self.graph.block(bl);
        if b.size_out() != 2
            || b.is_switch_out()
            || b.get_out(0) == bl
            || b.get_out(1) == bl
            || b.is_interior_goto_target()
            || b.is_goto_out(0)
            || b.is_goto_out(1)
        {
            return "no".to_string();
        }
        for i in 0..2 {
            let cb = self.graph.block(bl).get_out(i);
            let c = self.graph.block(cb);
            if c.size_in() == 1 && c.size_out() == 1 && !c.is_switch_out() && c.get_out(0) == bl {
                return format!("yes(i={i})");
            }
        }
        "no".to_string()
    }

    /// Does out-edge `i` of `bl` satisfy `ruleBlockIfNoExit`'s clause test?
    fn ifnoexit_arm_eligible(&self, bl: BlockId, i: int4) -> bool {
        let clauseblock = self.graph.block(bl).get_out(i);
        let c = self.graph.block(clauseblock);
        // Nothing else must hit the clause, there must be no way out of it, and
        // the edge must be a genuine decision edge.
        c.size_in() == 1
            && c.size_out() == 0
            && !c.is_switch_out()
            && self.graph.block(bl).is_decision_out(i)
    }

    /// The start address of the first leaf that executes inside a structuring
    /// node — the node's position in the original code layout.
    fn ifnoexit_arm_addr(&self, bl: BlockId) -> Option<u64> {
        let leaf = self.graph.get_front_leaf(bl)?;
        let bb = self.graph.block(leaf).get_copy()?;
        self.exitleaf_facts.addr.get(&bb).copied()
    }

    /// (kuna, `option guardarm`) The order in which `ruleBlockIfNoExit` tries
    /// the two arms.  Upstream is out-index order, which is arbitrary once
    /// `negateCondition`'s `swapEdges` has re-oriented the block — and when
    /// BOTH arms are eligible (both terminal, both in-degree 1) the choice is a
    /// pure coin flip that decides whether the guard clause or the rest of the
    /// function ends up inside the `if`.  With the option on, such a tie is
    /// broken by code layout: the arm that lies EARLIER in the address space is
    /// the clause, because an un-optimized compiler lays the taken clause of
    /// `if (c) A; B;` out in front of `B`.  Ties only; a single eligible arm is
    /// unaffected, so the vast majority of guards are untouched.
    fn ifnoexit_arm_order(&self, bl: BlockId) -> [int4; 2] {
        if !self.guard_arm {
            return [0, 1];
        }
        if !self.ifnoexit_arm_eligible(bl, 0) || !self.ifnoexit_arm_eligible(bl, 1) {
            return [0, 1];
        }
        let a0 = self.ifnoexit_arm_addr(self.graph.block(bl).get_out(0));
        let a1 = self.ifnoexit_arm_addr(self.graph.block(bl).get_out(1));
        match (a0, a1) {
            (Some(x), Some(y)) if y < x => [1, 0],
            _ => [0, 1],
        }
    }

    /// Attempt to apply BlockIf where the body does not exit (C++
    /// `CollapseStructure::ruleBlockIfNoExit`, `blockaction.cc:1481`).
    fn rule_block_if_no_exit(&mut self, bl: BlockId) -> bool {
        if self.dbg_ifne
            && self.graph.block(bl).size_out() == 2
            && !self.graph.block(bl).is_switch_out()
        {
            eprintln!(
                "[ifne] cand bl={} loophead={} whiledo_would={} goto=({},{})",
                self.dbg_node(bl),
                self.dbg_loop_head(bl),
                self.dbg_whiledo_would(bl),
                self.graph.block(bl).is_goto_out(0),
                self.graph.block(bl).is_goto_out(1),
            );
            for i in 0..2 {
                let cb = self.graph.block(bl).get_out(i);
                eprintln!(
                    "[ifne]   arm{} {} dec={} halt={}",
                    i,
                    self.dbg_node(cb),
                    self.graph.block(bl).is_decision_out(i),
                    self.dbg_exit_halt(cb),
                );
            }
        }
        if self.graph.block(bl).size_out() != 2 {
            return false; // Must be binary condition
        }
        if self.graph.block(bl).is_switch_out() {
            return false;
        }
        if self.graph.block(bl).get_out(0) == bl {
            return false; // No loops
        }
        if self.graph.block(bl).get_out(1) == bl {
            return false;
        }
        if self.graph.block(bl).is_goto_out(0) {
            return false;
        }
        if self.graph.block(bl).is_goto_out(1) {
            return false;
        }
        for i in self.ifnoexit_arm_order(bl) {
            let clauseblock = self.graph.block(bl).get_out(i);
            if !self.ifnoexit_arm_eligible(bl, i) {
                continue;
            }

            if self.dbg_ifne {
                eprintln!(
                    "[ifne]   CHOSE i={} clause={} negate={}",
                    i,
                    self.dbg_node(clauseblock),
                    i == 0
                );
            }
            if i == 0 {
                // clause must be true out of bl
                if self.negate_condition_rec(bl, true) {
                    self.dataflow_changecount += 1;
                }
            }
            let graph_id = self.graph_id;
            self.graph.new_block_if_in_pass(graph_id, bl, clauseblock, self.component_marks_clear);
            self.component_marks_clear = true;
            return true;
        }
        false
    }

    /// Attempt to apply the BlockWhileDo structure (C++
    /// `CollapseStructure::ruleBlockWhileDo`, `blockaction.cc:1518`).
    fn rule_block_while_do(&mut self, bl: BlockId) -> bool {
        if self.graph.block(bl).size_out() != 2 {
            return false; // Must be binary condition
        }
        if self.graph.block(bl).is_switch_out() {
            return false;
        }
        if self.graph.block(bl).get_out(0) == bl {
            return false; // No loops at this point
        }
        if self.graph.block(bl).get_out(1) == bl {
            return false;
        }
        if self.graph.block(bl).is_interior_goto_target() {
            return false;
        }
        if self.graph.block(bl).is_goto_out(0) {
            return false;
        }
        if self.graph.block(bl).is_goto_out(1) {
            return false;
        }
        for i in 0..2 {
            let clauseblock = self.graph.block(bl).get_out(i);
            if self.graph.block(clauseblock).size_in() != 1 {
                continue; // Nothing else must hit clause
            }
            if self.graph.block(clauseblock).size_out() != 1 {
                continue; // Only one way out of clause
            }
            if self.graph.block(clauseblock).is_switch_out() {
                continue;
            }
            if self.graph.block(clauseblock).get_out(0) != bl {
                continue; // Clause must loop back to bl
            }

            let overflow = self.is_complex(bl); // Check if we need overflow syntax
            if (i == 0) != overflow {
                // clause must be true out of bl unless we use overflow syntax
                if self.negate_condition_rec(bl, true) {
                    self.dataflow_changecount += 1;
                }
            }
            let graph_id = self.graph_id;
            let newbl = self.graph.new_block_while_do(graph_id, bl, clauseblock);
            if overflow {
                self.graph.block_mut(newbl).set_overflow_syntax();
            }
            return true;
        }
        false
    }

    /// Attempt to apply the BlockDoWhile structure (C++
    /// `CollapseStructure::ruleBlockDoWhile`, `blockaction.cc:1555`).
    fn rule_block_do_while(&mut self, bl: BlockId) -> bool {
        if self.graph.block(bl).size_out() != 2 {
            return false; // Must be binary condition
        }
        if self.graph.block(bl).is_switch_out() {
            return false;
        }
        if self.graph.block(bl).is_goto_out(0) {
            return false;
        }
        if self.graph.block(bl).is_goto_out(1) {
            return false;
        }
        for i in 0..2 {
            if self.graph.block(bl).get_out(i) != bl {
                continue; // Must loop back on itself
            }
            if i == 0 {
                // must loop on true condition
                if self.negate_condition_rec(bl, true) {
                    self.dataflow_changecount += 1;
                }
            }
            let graph_id = self.graph_id;
            self.graph.new_block_do_while(graph_id, bl);
            return true;
        }
        false
    }

    /// Attempt to apply the BlockInfLoop structure (C++
    /// `CollapseStructure::ruleBlockInfLoop`, `blockaction.cc:1579`).
    fn rule_block_inf_loop(&mut self, bl: BlockId) -> bool {
        if self.graph.block(bl).size_out() != 1 {
            return false; // Must only be one way out
        }
        // (see C++ comment: we intentionally do NOT check isSwitchOut here)
        if self.graph.block(bl).is_goto_out(0) {
            return false;
        }
        if self.graph.block(bl).get_out(0) != bl {
            return false; // Must fall into itself
        }
        let graph_id = self.graph_id;
        self.graph.new_block_inf_loop(graph_id, bl);
        true
    }

    /// \brief Check for switch edges that go straight to the exit block (C++
    /// `CollapseStructure::checkSwitchSkips`, `blockaction.cc:1607`).  If such skip
    /// edges exist, they are converted to gotos and `false` is returned.
    fn check_switch_skips(&mut self, switchbl: BlockId, exitblock: Option<BlockId>) -> KunaResult<bool> {
        let exitblock = match exitblock {
            Some(e) => e,
            None => return Ok(true),
        };

        // Is there a "default" edge that goes straight to the exitblock
        let sizeout = self.graph.block(switchbl).size_out();
        let mut defaultnottoexit = false;
        let mut anyskiptoexit = false;
        for edgenum in 0..sizeout {
            if self.graph.block(switchbl).get_out(edgenum) == exitblock {
                if !self.graph.block(switchbl).is_default_branch(edgenum) {
                    anyskiptoexit = true;
                }
            } else if self.graph.block(switchbl).is_default_branch(edgenum) {
                defaultnottoexit = true;
            }
        }

        if !anyskiptoexit {
            return Ok(true);
        }

        if !defaultnottoexit && self.graph.block(switchbl).get_type() == BlockType::MultiGoto {
            if let BlockKind::MultiGoto { defaultswitch, .. } = self.graph.block(switchbl).kind() {
                if *defaultswitch {
                    defaultnottoexit = true;
                }
            }
        }
        if !defaultnottoexit {
            return Ok(true);
        }

        for edgenum in 0..sizeout {
            if self.graph.block(switchbl).get_out(edgenum) == exitblock
                && !self.graph.block(switchbl).is_default_branch(edgenum)
            {
                self.graph.set_goto_branch(switchbl, edgenum)?;
            }
        }
        Ok(false)
    }

    /// (kuna) Does out edge `i` of the switch `bl` go back to the top of a loop with
    /// more in it than these two blocks? That top can look like a case once gotos took
    /// its other entries. As one it would hide the loop's only back edge, and
    /// [`TraceDAG`] would go round the loop for ever.
    fn is_top_of_longer_loop(&self, bl: BlockId, i: int4) -> bool {
        let switch = self.graph.block(bl);
        let top = self.graph.block(switch.get_out(i));
        switch.is_back_edge_out(i) && (0..top.size_out()).any(|j| top.get_out(j) != bl)
    }

    /// Attempt to apply the BlockSwitch structure (C++
    /// `CollapseStructure::ruleBlockSwitch`, `blockaction.cc:1649`).
    fn rule_block_switch(&mut self, bl: BlockId) -> KunaResult<bool> {
        if !self.graph.block(bl).is_switch_out() {
            return Ok(false);
        }
        let mut exitblock: Option<BlockId> = None;
        let sizeout = self.graph.block(bl).size_out();

        // Find "obvious" exitblock, is sizeIn>1 or sizeOut>1
        for i in 0..sizeout {
            let curbl = self.graph.block(bl).get_out(i);
            if curbl == bl {
                exitblock = Some(curbl); // Exit back to top of switch (loop)
                break;
            }
            if self.is_top_of_longer_loop(bl, i) {
                exitblock = Some(curbl);
                break;
            }
            if self.graph.block(curbl).size_out() > 1 {
                exitblock = Some(curbl);
                break;
            }
            if self.graph.block(curbl).size_in() > 1 {
                exitblock = Some(curbl);
                break;
            }
        }
        if exitblock.is_none() {
            // Every immediate block has sizeIn==1 and sizeOut<=1
            for i in 0..sizeout {
                let curbl = self.graph.block(bl).get_out(i);
                if self.graph.block(curbl).is_goto_in(0) {
                    return Ok(false); // In cannot be a goto
                }
                if self.graph.block(curbl).is_switch_out() {
                    return Ok(false); // Must resolve nested switch first
                }
                if self.graph.block(curbl).size_out() == 1 {
                    if self.graph.block(curbl).is_goto_out(0) {
                        return Ok(false); // Out cannot be goto
                    }
                    let curout = self.graph.block(curbl).get_out(0);
                    if let Some(e) = exitblock {
                        if e != curout {
                            return Ok(false);
                        }
                    } else {
                        exitblock = Some(curout);
                    }
                }
            }
        } else if let Some(e) = exitblock {
            // From here we have a determined exitblock
            for i in 0..sizeout {
                let curbl = self.graph.block(bl).get_out(i);
                if curbl == e {
                    continue; // The switch can go straight to the exit block
                }
                if self.graph.block(curbl).size_in() > 1 {
                    return Ok(false); // A case can only have the switch fall into it
                }
                if self.graph.block(curbl).is_goto_in(0) || self.is_top_of_longer_loop(bl, i) {
                    return Ok(false); // In cannot be a goto, nor the top of another loop
                }
                if self.graph.block(curbl).size_out() > 1 {
                    return Ok(false); // There can be at most 1 exit from a case
                }
                if self.graph.block(curbl).size_out() == 1 {
                    if self.graph.block(curbl).is_goto_out(0) {
                        return Ok(false); // Out cannot be goto
                    }
                    if self.graph.block(curbl).get_out(0) != e {
                        return Ok(false); // which must be to the exitblock
                    }
                }
                if self.graph.block(curbl).is_switch_out() {
                    return Ok(false); // Nested switch must be resolved first
                }
            }
            // The common exit can have many predecessors. Check it only
            // once the case bodies agree on the exit.
            for i in 0..self.graph.block(e).size_in() {
                // No in gotos to exitblock
                if self.graph.block(e).is_goto_in(i) {
                    return Ok(false);
                }
            }
            for i in 0..self.graph.block(e).size_out() {
                // No out gotos from exitblock
                if self.graph.block(e).is_goto_out(i) {
                    return Ok(false);
                }
            }
        }

        if !self.check_switch_skips(bl, exitblock)? {
            return Ok(true); // We match, but special condition that adds gotos
        }

        let mut cases: Vec<BlockId> = Vec::new();
        cases.push(bl);
        for i in 0..sizeout {
            let curbl = self.graph.block(bl).get_out(i);
            if Some(curbl) == exitblock {
                continue; // Don't include exit as a case
            }
            cases.push(curbl);
        }
        // Resolve the jump-table slot for this switch root.
        // The switch root `bl` is a BlockCopy whose `copy` points to the bblocks
        // BlockBasic carrying the BRANCHIND; `switch_blocks` was precomputed (in
        // ActionBlockStructure, which holds &mut Funcdata) keyed by that bblocks
        // id.  Drill to the exit-leaf copy first (the root may be a wrapping
        // graph after earlier collapses).
        let jt_index = self
            .graph
            .get_exit_leaf(bl)
            .and_then(|leaf| self.graph.block(leaf).get_copy())
            .and_then(|bb| self.switch_blocks.get(&bb).copied());
        let jt_index = match jt_index {
            Some(j) => j,
            None => {
                // No recovered table for this switch (e.g. an override-only or
                // unrecovered BRANCHIND): leave it unstructured rather than
                // fabricating a table.  Matches C++ when getJumptable()==0 would
                // make BlockSwitch construction meaningless; honest partial.
                new_block_switch_stub(exitblock.is_some())?;
                return Ok(true);
            }
        };
        self.graph.new_block_switch(
            self.graph_id,
            &cases,
            exitblock.is_some(),
            jt_index,
            &self.switch_case_edges,
        )?;
        Ok(true)
    }

    /// Attempt to mark switch cases that fall through to another case (C++
    /// `CollapseStructure::ruleCaseFallthru`, `blockaction.cc:1729`).
    fn rule_case_fallthru(&mut self, bl: BlockId) -> KunaResult<bool> {
        if !self.graph.block(bl).is_switch_out() {
            return Ok(false);
        }
        let sizeout = self.graph.block(bl).size_out();
        let mut nonfallthru = 0; // Count of exits that are not fallthru
        let mut fallthru: Vec<BlockId> = Vec::new();

        for i in 0..sizeout {
            let curbl = self.graph.block(bl).get_out(i);
            if curbl == bl {
                return Ok(false); // Cannot exit to itself
            }
            if self.graph.block(curbl).size_in() > 2 || self.graph.block(curbl).size_out() > 1 {
                nonfallthru += 1;
            } else if self.graph.block(curbl).size_out() == 1 {
                let target = self.graph.block(curbl).get_out(0);
                if self.graph.block(target).size_in() == 2 && self.graph.block(target).size_out() <= 1 {
                    let inslot = self.graph.block(curbl).get_out_rev_index(0);
                    if self.graph.block(target).get_in(1 - inslot) == bl {
                        fallthru.push(curbl);
                    }
                }
            }
            if nonfallthru > 1 {
                return Ok(false); // Can have at most 1 other exit block
            }
        }
        if fallthru.is_empty() {
            return Ok(false); // No fall thru candidates
        }

        // Mark the fallthru edges as gotos
        for i in 0..fallthru.len() {
            let curbl = fallthru[i];
            self.graph.set_goto_branch(curbl, 0)?;
        }

        Ok(true)
    }

    /// Reject impossible schemas before the ordered rule cascade. A
    /// single-entry arm can loop, join the opposite arm, or join its
    /// successor. Terminal arms belong to the deferred scan.
    fn collapse_candidates(&self, bl: BlockId) -> (bool, bool) {
        let b = self.graph.block(bl);
        if b.is_switch_out() {
            return (true, true);
        }
        match b.size_out() {
            1 => {
                let out = b.get_out(0);
                if b.is_goto_out(0) || out == bl {
                    return (true, false);
                }
                let next = self.graph.block(out);
                let start = next.size_in() == 1
                    && !next.is_switch_out()
                    && b.is_decision_out(0)
                    && (b.size_in() != 1 || self.graph.block(b.get_in(0)).size_out() != 1);
                (start, false)
            }
            2 => {
                let mut immediate = false;
                let mut deferred = false;
                let mut join = None;
                for i in 0..2 {
                    let out = b.get_out(i);
                    if out == bl || b.is_goto_out(i) {
                        return (true, false);
                    }
                    let arm = self.graph.block(out);
                    if arm.size_in() != 1 {
                        continue;
                    }
                    deferred |= arm.size_out() == 0;
                    if arm.size_out() == 1 && !arm.is_switch_out() {
                        let exit = arm.get_out(0);
                        immediate |= exit == bl || exit == b.get_out(1 - i) || join == Some(exit);
                        join = Some(exit);
                    }
                }
                (immediate, deferred)
            }
            _ => (false, false),
        }
    }

    /// The main collapsing loop (C++ `CollapseStructure::collapseInternal`,
    /// `blockaction.cc:1768`).  Collapse everything until no additional rules
    /// apply; if handed a particular `targetbl`, try simplifying from it first.
    /// Returns the count of \e isolated FlowBlocks.
    fn collapse_internal(&mut self, mut targetbl: Option<BlockId>) -> KunaResult<int4> {
        self.component_marks_clear = false;
        let mut isolated_count;
        let mut deferred = smallvec::SmallVec::<[BlockId; 8]>::new();

        'collapse: loop {
            let mut change;
            loop {
                change = false;
                deferred.clear();
                let mut index = 0;
                isolated_count = 0;
                while index < self.size() {
                    let bl;
                    if targetbl.is_none() {
                        bl = self.block_at(index);
                        index += 1;
                    } else {
                        bl = targetbl.unwrap(); // Pick out targeted block
                        change = true; // force a change so we still go through all blocks
                        targetbl = None; // Only target the block once
                        index = self.size();
                    }
                    if self.graph.block(bl).size_in() == 0 && self.graph.block(bl).size_out() == 0 {
                        // A completely collapsed block
                        isolated_count += 1;
                        continue; // This does not constitute a change
                    }
                    let (immediate, later) = self.collapse_candidates(bl);
                    // Only a complete scan without changes supplies the deferred order.
                    if !change && (later || self.dbg_ifne) {
                        deferred.push(bl);
                    }
                    if !immediate {
                        continue;
                    }
                    // Try each rule on the block, in C++ schema-precedence order
                    if self.rule_block_goto(bl)? {
                        change = true;
                        continue;
                    }
                    if self.rule_block_cat(bl)? {
                        change = true;
                        continue;
                    }
                    if self.rule_block_proper_if(bl) {
                        change = true;
                        continue;
                    }
                    if self.rule_block_if_else(bl) {
                        change = true;
                        continue;
                    }
                    if self.rule_block_while_do(bl) {
                        change = true;
                        continue;
                    }
                    if self.rule_block_do_while(bl) {
                        change = true;
                        continue;
                    }
                    if self.rule_block_inf_loop(bl) {
                        change = true;
                        continue;
                    }
                    if self.rule_block_switch(bl)? {
                        change = true;
                        continue;
                    }
                    // ruleBlockOr is intentionally NOT in this cascade (see C++ comment)
                }
                if !change {
                    break;
                }
            }
            // Applying IfNoExit too early can cause other (preferable) rules to miss.
            if self.dbg_ifne {
                let order: Vec<String> =
                    (0..self.size()).map(|i| self.dbg_node(self.block_at(i))).collect();
                eprintln!(
                    "[ifne] --- deferred scan (apply#{}) size={} order=[{}]",
                    self.dbg_apply,
                    self.size(),
                    order.join(" ")
                );
            }
            // (kuna, `option loopcondhoist`) A loop's condition block comes ahead
            // of its body in component order; folding its exit arm here drops it to
            // one out-edge and the loop prints as `while (true)`.  The other blocks
            // get a pass first, and a condition block whose loop still holds an
            // unstructured loop waits for `select_goto`, until that has nothing left.
            if deferred.is_empty() {
                break;
            }
            let conds = if self.loop_conds.is_empty() {
                std::collections::BTreeMap::new()
            } else {
                self.loop_condition_nodes()
            };
            if !conds.is_empty() {
                let mut skipped = false;
                for &bl in &deferred {
                    if conds.contains_key(&bl) {
                        skipped |= self.ifnoexit_eligible(bl);
                    } else if self.rule_block_if_no_exit(bl) {
                        self.rule_changed |= skipped;
                        continue 'collapse;
                    }
                }
            }
            let mut skipped = false;
            for &bl in &deferred {
                if conds.get(&bl) == Some(&true) {
                    skipped |= self.ifnoexit_eligible(bl);
                } else if self.rule_block_if_no_exit(bl) {
                    self.rule_changed |= skipped;
                    continue 'collapse;
                }
                if self.rule_case_fallthru(bl)? {
                    continue 'collapse;
                }
            }
            self.rule_changed |= skipped;
            break;
        }
        Ok(isolated_count)
    }

    /// Simplify just the conditional AND/OR constructions (C++
    /// `CollapseStructure::collapseConditions`, `blockaction.cc:1854`).
    fn collapse_conditions(&mut self) -> KunaResult<()> {
        let mut change = true;
        while change {
            change = false;
            // C++ re-evaluates graph.getSize() on each iteration: ruleBlockOr
            // shrinks the component list (the two condition blocks fold into one
            // BlockCondition), so the bound must be re-read every step.
            let mut i = 0;
            while i < self.size() {
                let bl = self.block_at(i);
                if self.rule_block_or(bl)? {
                    change = true;
                }
                i += 1;
            }
        }
        Ok(())
    }

    /// Run the whole algorithm (C++ `CollapseStructure::collapseAll`,
    /// `blockaction.cc:1877`).  Collapse everything to isolated blocks.
    pub fn collapse_all(&mut self) -> KunaResult<()> {
        self.finaltrace = false;
        let graph_id = self.graph_id;
        self.graph.clear_visit_count(graph_id);
        self.order_loop_bodies();

        self.collapse_conditions()?;

        let mut isolated_count = self.collapse_internal(None)?;
        while isolated_count < self.size() {
            let targetbl = self.select_goto()?;
            isolated_count = self.collapse_internal(targetbl)?;
        }
        Ok(())
    }
}

// ===========================================================================
// ConditionalJoin (blockaction.hh:234-265, blockaction.cc:1898-2108)
// ===========================================================================

/// Last op of a basic block (C++ `BlockBasic::lastOp` = `op.back()`).  Reads the
/// [`BasicData::op_tail`](crate::block::BasicData) of the block in `bblocks`.
fn last_op_of(data: &Funcdata, bl: BlockId) -> Option<crate::context::OpId> {
    match data.bblocks_ref().block(bl).kind() {
        crate::block::BlockKind::Basic(bd) => bd.op_tail,
        _ => None,
    }
}

/// First op of a basic block (C++ `BlockBasic::beginOp` = `op.front()`).
fn first_op_of(data: &Funcdata, bl: BlockId) -> Option<crate::context::OpId> {
    match data.bblocks_ref().block(bl).kind() {
        crate::block::BlockKind::Basic(bd) => bd.op_head,
        _ => None,
    }
}

/// The next op in the same basic block (C++ `++iter` over `op` list).
fn next_op_in_block(data: &Funcdata, op: crate::context::OpId) -> Option<crate::context::OpId> {
    let (_prev, next) = data.obank().get(op).expect("next_op_in_block: stale op").basic_neighbours();
    next
}

/// \brief A pair of Varnode objects that have been split (and should be merged)
/// (C++ `ConditionalJoin::MergePair`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergePair {
    /// Varnode coming from block1 (C++ `Varnode *side1`)
    pub side1: VarnodeId,
    /// Varnode coming from block2 (C++ `Varnode *side2`)
    pub side2: VarnodeId,
}

/// \brief Discover and eliminate \e split conditions (C++ `ConditionalJoin`).
///
/// A \b split condition is when a conditional expression (a CBRANCH) is
/// duplicated across two blocks that would otherwise merge.  This recognizes the
/// pattern ([`match`](ConditionalJoin::match_blocks)) and rejoins it
/// ([`execute`](ConditionalJoin::execute)).
///
/// # Faithfulness
///
/// The **match path** ([`match_blocks`](ConditionalJoin::match_blocks),
/// [`find_dups`](ConditionalJoin::find_dups), [`check_exit_block`]) is read-only
/// topology + the [`functional_equality_level`](crate::expression::functional_equality_level)
/// probe, fully ported.  The **execute path**
/// ([`execute`](ConditionalJoin::execute) → `nodeJoinCreateBlock` +
/// [`setup_multiequals`](ConditionalJoin::setup_multiequals) +
/// [`move_cbranch`](ConditionalJoin::move_cbranch) +
/// [`cut_down_multiequals`](ConditionalJoin::cut_down_multiequals)) reproduces the
/// C++ mutation sequence verbatim (`newOp`/`newUniqueOut`/`opSetOutput` +
/// `opSetOpcode` are all available at this merge base); it returns a `KunaResult`
/// only to surface the unreachable bank errors of the underlying primitives.
pub struct ConditionalJoin {
    block1: Option<BlockId>,
    block2: Option<BlockId>,
    exita: Option<BlockId>,
    exitb: Option<BlockId>,
    a_in1: int4,
    a_in2: int4,
    b_in1: int4,
    b_in2: int4,
    cbranch1: Option<crate::context::OpId>,
    cbranch2: Option<crate::context::OpId>,
    /// The new joined condition block (C++ `BlockBasic *joinblock`).  Written by
    /// [`execute`](ConditionalJoin::execute) (`nodeJoinCreateBlock`) and read by
    /// [`setup_multiequals`](ConditionalJoin::setup_multiequals) /
    /// [`move_cbranch`](ConditionalJoin::move_cbranch).
    joinblock: Option<BlockId>,
    /// Map from the MergePair of Varnodes to the merged Varnode (C++
    /// `map<MergePair,Varnode *> mergeneed`).  The C++ keys on a lexicographic
    /// compare of the create-indices; we carry the same order via an ordered
    /// `Vec` of `(MergePair, Option<VarnodeId>)` (the `BTree`-only convention with
    /// a non-`Ord` key resolved by the explicit ordered insert in
    /// [`merge_need_get_or_insert`](ConditionalJoin::merge_need_get_or_insert)).
    mergeneed: Vec<(MergePair, Option<VarnodeId>)>,
}

impl Default for ConditionalJoin {
    fn default() -> Self {
        ConditionalJoin::new()
    }
}

impl ConditionalJoin {
    pub fn new() -> ConditionalJoin {
        ConditionalJoin {
            block1: None,
            block2: None,
            exita: None,
            exitb: None,
            a_in1: 0,
            a_in2: 0,
            b_in1: 0,
            b_in2: 0,
            cbranch1: None,
            cbranch2: None,
            joinblock: None,
            mergeneed: Vec::new(),
        }
    }

    /// Compare two MergePairs lexicographically by create-index of `side1` then
    /// `side2` (C++ `MergePair::operator<`, `blockaction.cc:1898`).
    fn merge_pair_less(a: &MergePair, b: &MergePair, data: &Funcdata) -> std::cmp::Ordering {
        let s1 = data.vbank().get(a.side1).expect("mergePair: stale side1").get_create_index();
        let s2 = data.vbank().get(b.side1).expect("mergePair: stale side1").get_create_index();
        if s1 != s2 {
            return s1.cmp(&s2);
        }
        let a2 = data.vbank().get(a.side2).expect("mergePair: stale side2").get_create_index();
        let b2 = data.vbank().get(b.side2).expect("mergePair: stale side2").get_create_index();
        a2.cmp(&b2)
    }

    /// Insert a MergePair into the ordered `mergeneed` map (or find it), keeping
    /// the C++ `map<MergePair,...>` create-index ordering.  Returns the index in
    /// `mergeneed`.
    fn merge_need_get_or_insert(&mut self, mp: MergePair, data: &Funcdata) -> usize {
        // Find existing
        for (i, (k, _)) in self.mergeneed.iter().enumerate() {
            if *k == mp {
                return i;
            }
        }
        // Insert preserving order
        let pos = self
            .mergeneed
            .iter()
            .position(|(k, _)| ConditionalJoin::merge_pair_less(&mp, k, data) == std::cmp::Ordering::Less)
            .unwrap_or(self.mergeneed.len());
        self.mergeneed.insert(pos, (mp, None));
        pos
    }

    /// Search for duplicate conditional expressions (C++ `ConditionalJoin::findDups`,
    /// `blockaction.cc:1912`).
    fn find_dups(&mut self, data: &Funcdata) -> bool {
        let b1 = self.block1.expect("findDups: block1");
        let b2 = self.block2.expect("findDups: block2");
        let cbranch1 = match last_op_of(data, b1) {
            Some(op) => op,
            None => return false,
        };
        if data.obank().get(cbranch1).expect("findDups: cbranch1").code() != OpCode::CPUI_CBRANCH {
            return false;
        }
        let cbranch2 = match last_op_of(data, b2) {
            Some(op) => op,
            None => return false,
        };
        if data.obank().get(cbranch2).expect("findDups: cbranch2").code() != OpCode::CPUI_CBRANCH {
            return false;
        }
        self.cbranch1 = Some(cbranch1);
        self.cbranch2 = Some(cbranch2);

        if data.obank().get(cbranch1).unwrap().is_boolean_flip() {
            return false; // flip hasn't propagated through yet
        }
        if data.obank().get(cbranch2).unwrap().is_boolean_flip() {
            return false;
        }

        let vn1 = data.obank().get(cbranch1).unwrap().get_in(1).expect("findDups: cbranch1 in1");
        let vn2 = data.obank().get(cbranch2).unwrap().get_in(1).expect("findDups: cbranch2 in1");

        if vn1 == vn2 {
            return true;
        }

        // Parallel RulePushMulti, so we know it will apply if we do the join
        if !data.vbank().get(vn1).unwrap().is_written() {
            return false;
        }
        if !data.vbank().get(vn2).unwrap().is_written() {
            return false;
        }
        if data.vbank().get(vn1).unwrap().is_spacebase() {
            return false;
        }
        if data.vbank().get(vn2).unwrap().is_spacebase() {
            return false;
        }
        let mut buf1 = [vn1, vn1];
        let mut buf2 = [vn2, vn2];
        let res = crate::expression::functional_equality_level(
            vn1,
            vn2,
            &mut buf1,
            &mut buf2,
            data.vbank(),
            data.obank(),
        );
        if res < 0 {
            return false;
        }
        if res > 1 {
            return false;
        }
        let op1 = data.vbank().get(vn1).unwrap().get_def().expect("findDups: vn1 def");
        let op1c = data.obank().get(op1).unwrap().code();
        if op1c == OpCode::CPUI_SUBPIECE {
            return false;
        }
        if op1c == OpCode::CPUI_COPY {
            return false;
        }

        self.merge_need_get_or_insert(MergePair { side1: vn1, side2: vn2 }, data);
        true
    }

    /// Test blocks for the merge condition (C++ `ConditionalJoin::match`,
    /// `blockaction.cc:2065`).
    pub fn match_blocks(&mut self, b1: BlockId, b2: BlockId, data: &Funcdata) -> bool {
        self.block1 = Some(b1);
        self.block2 = Some(b2);
        // Check for the ConditionalJoin block pattern
        if b2 == b1 {
            return false;
        }
        let bb = data.bblocks_ref();
        if bb.block(b1).size_out() != 2 {
            return false;
        }
        if bb.block(b2).size_out() != 2 {
            return false;
        }
        let exita = bb.block(b1).get_out(0);
        let exitb = bb.block(b1).get_out(1);
        if exita == exitb {
            return false;
        }
        if bb.block(b2).get_out(0) != exita {
            return false; // False exits must match
        }
        if bb.block(b2).get_out(1) != exitb {
            return false; // True exits must match
        }
        self.exita = Some(exita);
        self.exitb = Some(exitb);
        self.a_in2 = bb.block(b2).get_out_rev_index(0);
        self.b_in2 = bb.block(b2).get_out_rev_index(1);
        self.a_in1 = bb.block(b1).get_out_rev_index(0);
        self.b_in1 = bb.block(b1).get_out_rev_index(1);

        if !self.find_dups(data) {
            self.clear();
            return false;
        }
        self.check_exit_block(exita, self.a_in1, self.a_in2, data);
        self.check_exit_block(exitb, self.b_in1, self.b_in2, data);
        true
    }

    /// \brief Look for additional Varnode pairs in an exit block that need to be
    /// merged (C++ `ConditionalJoin::checkExitBlock`, `blockaction.cc:1954`).
    /// Inspect every phi: stack analysis can rewrite an earlier phi into an add.
    fn check_exit_block(&mut self, exit: BlockId, in1: int4, in2: int4, data: &Funcdata) {
        let mut iter = first_op_of(data, exit);
        while let Some(op) = iter {
            let next = next_op_in_block(data, op);
            let code = data.obank().get(op).unwrap().code();
            if code == OpCode::CPUI_MULTIEQUAL {
                // Anything merging from our two root blocks
                let vn1 = data.obank().get(op).unwrap().get_in(in1).expect("checkExitBlock: in1");
                let vn2 = data.obank().get(op).unwrap().get_in(in2).expect("checkExitBlock: in2");
                if vn1 != vn2 {
                    self.merge_need_get_or_insert(MergePair { side1: vn1, side2: vn2 }, data);
                }
            }
            iter = next;
        }
    }

    /// Create a new Varnode and its defining MULTIEQUAL operation for each
    /// MergePair in the map (C++ `ConditionalJoin::setupMultiequals`,
    /// `blockaction.cc:2023`).
    fn setup_multiequals(&mut self, data: &mut Funcdata) {
        let joinblock = self.joinblock.expect("setupMultiequals: joinblock");
        let cbranch1 = self.cbranch1.expect("setupMultiequals: cbranch1");
        // C++ uses cbranch1->getAddr() for every new MULTIEQUAL.
        let addr = data.obank().get(cbranch1).expect("setupMultiequals: stale cbranch1").get_addr().clone();
        for idx in 0..self.mergeneed.len() {
            if self.mergeneed[idx].1.is_some() {
                continue;
            }
            let mp = self.mergeneed[idx].0;
            let vn1 = mp.side1;
            let vn2 = mp.side2;
            let multi = data.new_op(2, addr.clone());
            data.op_set_opcode(multi, crate::typeop::type_op_for(OpCode::CPUI_MULTIEQUAL));
            let size = data.vbank().get(vn1).expect("setupMultiequals: stale vn1").get_size();
            // (kuna `slotbarrier`) two versions of one guarded slot stay in it
            let outvn = match crate::p3_dataflow::kuna_slotbarrier::joined_slot(data, vn1, vn2) {
                Some(slot) => data.new_varnode_out(size, &slot, multi),
                None => data.new_unique_out(size, multi),
            }
            .expect("setupMultiequals: newUniqueOut");
            data.op_set_input(multi, vn1, 0).expect("setupMultiequals: opSetInput 0");
            data.op_set_input(multi, vn2, 1).expect("setupMultiequals: opSetInput 1");
            self.mergeneed[idx].1 = Some(outvn);
            data.op_insert_end(multi, joinblock);
        }
    }

    /// Remove the other CBRANCH, moving the surviving one into the join block
    /// (C++ `ConditionalJoin::moveCbranch`, `blockaction.cc:2043`).
    fn move_cbranch(&mut self, data: &mut Funcdata) {
        let joinblock = self.joinblock.expect("moveCbranch: joinblock");
        let cbranch1 = self.cbranch1.expect("moveCbranch: cbranch1");
        let cbranch2 = self.cbranch2.expect("moveCbranch: cbranch2");
        let vn1 = data.obank().get(cbranch1).expect("moveCbranch: cbranch1").get_in(1).expect("moveCbranch: cbranch1 in1");
        let vn2 = data.obank().get(cbranch2).expect("moveCbranch: cbranch2").get_in(1).expect("moveCbranch: cbranch2 in1");
        data.op_uninsert(cbranch1);
        data.op_insert_end(cbranch1, joinblock);
        let vn = if vn1 != vn2 {
            self.merge_need_lookup(MergePair { side1: vn1, side2: vn2 })
                .expect("moveCbranch: mergeneed entry missing")
        } else {
            vn1
        };
        data.op_set_input(cbranch1, vn, 1).expect("moveCbranch: opSetInput");
        data.op_destroy(cbranch2);
    }

    /// Substitute the new joined Varnode in the given exit block
    /// (C++ `ConditionalJoin::cutDownMultiequals`, `blockaction.cc:1981`).
    /// As in discovery, update phis after ordinary operations as well.
    fn cut_down_multiequals(&mut self, exit: BlockId, in1: int4, in2: int4, data: &mut Funcdata) {
        let (lo, hi) = if in1 > in2 { (in2, in1) } else { (in1, in2) };
        let mut iter = first_op_of(data, exit);
        while let Some(op) = iter {
            // Advance iterator before inserts happen
            let next = next_op_in_block(data, op);
            let code = data.obank().get(op).expect("cutDownMultiequals: stale op").code();
            if code == OpCode::CPUI_MULTIEQUAL {
                let vn1 = data.obank().get(op).unwrap().get_in(in1).expect("cutDownMultiequals: in1");
                let vn2 = data.obank().get(op).unwrap().get_in(in2).expect("cutDownMultiequals: in2");
                if vn1 == vn2 {
                    data.op_remove_input(op, hi);
                } else {
                    let subvn = self
                        .merge_need_lookup(MergePair { side1: vn1, side2: vn2 })
                        .expect("cutDownMultiequals: mergeneed entry missing");
                    data.op_remove_input(op, hi);
                    data.op_set_input(op, subvn, lo).expect("cutDownMultiequals: opSetInput");
                }
                // Collapsed to a single input: turn the MULTIEQUAL into a COPY.
                if data.obank().get(op).expect("cutDownMultiequals: stale op").num_input() == 1 {
                    data.op_uninsert(op);
                    data.op_set_opcode(op, crate::typeop::type_op_for(OpCode::CPUI_COPY));
                    data.op_insert_begin(op, exit);
                }
            }
            iter = next;
        }
    }

    /// Look up the merged Varnode for a MergePair (C++ `mergeneed[MergePair(...)]`).
    fn merge_need_lookup(&self, mp: MergePair) -> Option<VarnodeId> {
        self.mergeneed.iter().find(|(k, _)| *k == mp).and_then(|(_, v)| *v)
    }

    /// Execute the merge (C++ `ConditionalJoin::execute`, `blockaction.cc:2094`).
    pub fn execute(&mut self, data: &mut Funcdata) -> KunaResult<()> {
        let block1 = self.block1.expect("execute: block1");
        let block2 = self.block2.expect("execute: block2");
        let exita = self.exita.expect("execute: exita");
        let exitb = self.exitb.expect("execute: exitb");
        let cbranch1 = self.cbranch1.expect("execute: cbranch1");
        let addr = data.obank().get(cbranch1).expect("execute: stale cbranch1").get_addr().clone();
        let joinblock = data.node_join_create_block(
            block1,
            block2,
            exita,
            exitb,
            self.a_in1 > self.a_in2,
            self.b_in1 > self.b_in2,
            &addr,
        );
        self.joinblock = Some(joinblock);
        self.setup_multiequals(data);
        self.move_cbranch(data);
        self.cut_down_multiequals(exita, self.a_in1, self.a_in2, data);
        self.cut_down_multiequals(exitb, self.b_in1, self.b_in2, data);
        Ok(())
    }

    /// Clear for a new test (C++ `ConditionalJoin::clear`, `blockaction.cc:2104`).
    pub fn clear(&mut self) {
        self.mergeneed.clear();
    }
}

// ===========================================================================
// Structuring Actions (blockaction.hh:270-360, blockaction.cc:2110-2365)
// ===========================================================================

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::funcdata::Funcdata;
use crate::context::VarnodeId;

/// \brief Give each control-flow structure an opportunity to make a final
/// transform (C++ `ActionStructureTransform`).  Currently sets up \e for loops
/// via BlockWhileDo.
pub struct ActionStructureTransform {
    base: ActionBase,
    /// Are p-code ops allowed to be moved by \b this action (C++ `allowOpMoves`)
    allow_op_moves: bool,
}

impl ActionStructureTransform {
    /// Construct in group `g` (C++ `ActionStructureTransform::ActionStructureTransform`).
    pub fn boxed(g: impl Into<String>, allow_moves: bool) -> Box<dyn Action> {
        Box::new(ActionStructureTransform {
            base: ActionBase::new(0, "structuretransform", g),
            allow_op_moves: allow_moves,
        })
    }
}

impl Action for ActionStructureTransform {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionStructureTransform {
            base: self.base.clone(),
            allow_op_moves: self.allow_op_moves,
        }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // Drives BlockWhileDo::finalTransform — the whiledo->for reroll setup
        // (find loop variable / iterator / initializer over BlockWhileDo nodes).
        data.finalize_forloop_transform(self.allow_op_moves);
        0
    }
}

/// Prefer canonical comparisons by complementing the predicate and swapping
/// its successors (C++ `ActionNormalizeBranches`).
pub struct ActionNormalizeBranches {
    base: ActionBase,
}

impl ActionNormalizeBranches {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionNormalizeBranches { base: ActionBase::new(0, "normalizebranches", g) })
    }
}

impl Action for ActionNormalizeBranches {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionNormalizeBranches { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, ctx: &mut ActionContext) -> ApplyResult {
        let graph = data.bblocks_ref();
        let root = graph.root.expect("ActionNormalizeBranches: bblocks root");
        let blocks = graph.block(root).get_size();
        let mut flips = Vec::new();
        for i in 0..blocks {
            let bb = data.bblocks_ref().block(root).get_block(i);
            if data.bblocks_ref().block(bb).size_out() != 2 {
                continue;
            }
            let Some(branch) = data.bb_op_tail(bb) else { continue };
            let op = data.obank().get(branch).expect("normalizebranches: stale op");
            if op.code() != OpCode::CPUI_CBRANCH {
                continue;
            }
            let Some(cond) = op.get_in(1) else { continue };
            if data.lone_descend(cond) != Some(branch) {
                continue;
            }
            let Some(def) = data.vbank().get(cond).and_then(|vn| vn.get_def()) else { continue };

            // Normalize the predicate itself, independent of the branch's boolean_flip.
            flips.clear();
            if data.op_flip_in_place_test(def, &mut flips, true) != 0 {
                continue;
            }
            if let Err(error) = data.op_flip_in_place_execute(&flips) {
                ctx.error = Some(error);
                return -1;
            }
            data.obank_mut()
                .get_mut(branch)
                .expect("normalizebranches: stale branch")
                .flip_flag(crate::op::pcodeop_flags::fallthru_true);
            data.bblocks_mut().swap_edges(bb);
            self.base.count += 1;
        }
        data.clear_dead_ops();
        0
    }
}

/// \brief Attempt to normalize symmetric block structures (C++
/// `ActionPreferComplement`).  Uses `preferComplement()` on structured FlowBlocks
/// to choose between symmetric structurings.
pub struct ActionPreferComplement {
    base: ActionBase,
    /// Are p-code ops allowed to be modified by \b this action (C++ `allowOpMods`)
    allow_op_mods: bool,
}

impl ActionPreferComplement {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>, allow_mods: bool) -> Box<dyn Action> {
        Box::new(ActionPreferComplement {
            base: ActionBase::new(0, "prefercomplement", g),
            allow_op_mods: allow_mods,
        })
    }
}

impl Action for ActionPreferComplement {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionPreferComplement {
            base: self.base.clone(),
            allow_op_mods: self.allow_op_mods,
        }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ walks the structured-block tree and calls
        // curbl->preferComplement(data,allowOpMods) on each BlockGraph node
        // (blockaction.cc:2140); only BlockIf rearranges (the if/else complement
        // choice via getSplitPoint/flipInPlaceTest/flipInPlaceExecute).
        match data.prefer_complement(self.allow_op_mods) {
            Ok(count) => {
                self.base.count += count;
            }
            Err(_e) => {
                // A residual flip stub (e.g. replace_lessequal on an unported
                // shape) degrades to "no change made" rather than aborting the
                // bare-int4 apply — the honest-partial-parity stance.
            }
        }
        0
    }
}

/// \brief (kuna, option `branchflip`) Flip negated-guard `if/else` branches for
/// linearity — the angr-SAILR-style condition-polarity normalization that turns
/// `if (x == 0) {A} else {B}` into the positive complement `if (x != 0) {B} else {A}`.
///
/// Sits next to [`ActionPreferComplement`] in the structuring schedule and reuses
/// the same dual-arena flip machinery; the only difference is the accepted flip
/// class — it rewrites the *equality-to-zero / negated* guard
/// (`split_flip_in_place_test == 1`) that `preferComplement` leaves alone.  Gated
/// off the per-function `ArchContext::branch_flip` flag (option
/// `branchflip`, default-off); a no-op unless the flag is set.  Each flip is
/// logged via [`Funcdata::warning`] at the guard's CBRANCH.
pub struct ActionBranchFlip {
    base: ActionBase,
    /// Are p-code ops allowed to be modified by this action (C++ `allowOpMods`).
    allow_op_mods: bool,
}

impl ActionBranchFlip {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>, allow_mods: bool) -> Box<dyn Action> {
        Box::new(ActionBranchFlip {
            base: ActionBase::new(0, "branchflip", g),
            allow_op_mods: allow_mods,
        })
    }
}

impl Action for ActionBranchFlip {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionBranchFlip {
            base: self.base.clone(),
            allow_op_mods: self.allow_op_mods,
        }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // Gate: per-function `branch_flip` flag (option `branchflip`, default-off).
        // Carried into the `ArchContext` by `build_arch_handle`; absent => no-op so
        // the 675-datatest parity and the default rendering are untouched.
        if !data.get_arch().branch_flip {
            return 0;
        }
        match data.branch_flip_complement(self.allow_op_mods) {
            Ok(count) => {
                self.base.count += count;
            }
            Err(_e) => {
                // A residual flip stub degrades to "no change made" rather than
                // aborting (the honest-partial-parity stance, matching
                // `ActionPreferComplement`).
            }
        }
        0
    }
}

/// \brief Structure control-flow using standard high-level code constructs (C++
/// `ActionBlockStructure`).  Drives [`CollapseStructure`].
pub struct ActionBlockStructure {
    base: ActionBase,
    /// Per `o0jumps` gate level (off, latches, heads): the region structurer failed on this
    /// apply's graph, so a re-structuring of the same graph skips it.
    region_failed: [bool; 3],
    /// The structure in place dropped a test from the complex set (`condfold`).
    relaxed: bool,
    /// The last of the function's structurings, whose tree is printed.  The ones
    /// before it only guide the passes in between, such as `ActionReturnSplit`,
    /// which reads the jumps of an unfinished tree too.
    printed: bool,
}

impl ActionBlockStructure {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionBlockStructure { base: ActionBase::new(0, "blockstructure", g), region_failed: [false; 3], relaxed: false, printed: false })
    }

    /// The structuring whose tree is printed.
    pub fn boxed_printed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionBlockStructure { base: ActionBase::new(0, "blockstructure", g), region_failed: [false; 3], relaxed: false, printed: true })
    }
}

/// The per-function inputs `CollapseStructure` reads besides the graph.
type CollapseInputs = (
    crate::p8_structure::kuna_ifnoexit::ExitLeafFacts,
    std::collections::BTreeSet<BlockId>,
    crate::p8_structure::kuna_condfold::CondFoldSets,
    std::collections::BTreeMap<BlockId, usize>,
    std::collections::BTreeMap<(BlockId, BlockId), (int4, bool)>,
);

/// The `sblocks` copy each basic block maps to.  Two seedings that map every
/// block alike built the same graph with the same ids, so the structuring of one
/// stands for a structuring of the other.
fn copy_maps(data: &Funcdata) -> Vec<Option<BlockId>> {
    (0..data.bblocks_get_size()).map(|i| data.bblocks_ref().block(data.bblocks_get_block(i)).get_copy_map()).collect()
}

/// Run `CollapseStructure` once over the seeded `sblocks`, returning its result,
/// change count, the deferred condition flips, whether the loop-condition
/// rule changed a choice and whether a nested loop could leave other than
/// through its enclosing loop's head (`nestedexit`, taken when
/// `nested_exit`).  (kuna `stackalloc`) Each proved native stack lifetime is
/// pinned as its own region and structured first; failing to do so is the
/// outer error, which fails the function.
fn collapse_once(
    data: &mut Funcdata,
    loop_cond: Option<crate::p8_structure::kuna_loopcond::Rule>,
    inputs: CollapseInputs,
    guard_arm: bool,
    apply_index: u32,
    nested_exit: bool,
) -> KunaResult<(KunaResult<()>, int4, Vec<BlockId>, bool, bool)> {
    let (exitleaf_facts, complex_blocks, condfold_sets, switch_blocks, switch_case_edges) = inputs;
    let sroot = data.sblocks_root();
    if data.get_arch().loop_continue {
        crate::p8_structure::kuna_loopcontinue::refine_latches(data.sblocks_mut(), sroot);
    }
    let mut cc = 0;
    let mut flips = Vec::new();
    let mut rule_changed = false;
    let mut nested_seen = false;
    for region in seed_stack_scope_regions(data)? {
        let inner_complex = region.complex_blocks(&complex_blocks);
        let inner_condfold = region.condition_sets(&condfold_sets);
        let mut inner_facts = crate::p8_structure::kuna_ifnoexit::ExitLeafFacts::default();
        inner_facts.halt.extend(exitleaf_facts.halt.iter().filter(|(block, _)| region.contains(block))
            .map(|(&block, &halt)| (block, halt)));
        inner_facts.addr.extend(exitleaf_facts.addr.iter().filter(|(block, _)| region.contains(block))
            .map(|(&block, &address)| (block, address)));
        let mut inner = CollapseStructure::new(data.sblocks_mut(), region.graph)
            .with_exitleaf_facts(inner_facts, apply_index)
            .with_guard_arm(guard_arm)
            .with_loop_cond(loop_cond)
            .with_nested_exit(nested_exit)
            .with_complex_blocks(inner_complex)
            .with_condfold_sets(inner_condfold)
            .with_switch_blocks(switch_blocks.clone())
            .with_switch_case_edges(switch_case_edges.clone());
        let result = inner.collapse_all();
        cc += inner.get_change_count() + 1;
        flips.extend(inner.take_pending_flips());
        rule_changed |= inner.rule_changed;
        nested_seen |= inner.nested_exit_seen;
        result?;
    }
    let mut collapse = CollapseStructure::new(data.sblocks_mut(), sroot)
        .with_exitleaf_facts(exitleaf_facts, apply_index)
        .with_guard_arm(guard_arm)
        .with_loop_cond(loop_cond)
        .with_nested_exit(nested_exit)
        .with_complex_blocks(complex_blocks)
        .with_condfold_sets(condfold_sets)
        .with_switch_blocks(switch_blocks)
        .with_switch_case_edges(switch_case_edges);
    let res = collapse.collapse_all();
    cc += collapse.get_change_count();
    if flips.is_empty() {
        flips = collapse.take_pending_flips();
    } else {
        flips.extend(collapse.take_pending_flips());
    }
    Ok((res, cc, flips, rule_changed || collapse.rule_changed, nested_seen || collapse.nested_exit_seen))
}

impl Action for ActionBlockStructure {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionBlockStructure { base: self.base.clone(), region_failed: [false; 3], relaxed: false, printed: self.printed }))
    }
    fn apply(&mut self, data: &mut Funcdata, ctx: &mut ActionContext) -> ApplyResult {
        // (kuna `loopcontinue auto`) when keeping the recorded jump statements'
        // tests apart left gotos, structure again one gate level lower (tests
        // into a loop head fold, then all tests fold) and keep the form with
        // the fewest gotos, the highest level on a tie.
        use crate::p8_structure::kuna_o0jumps as o0j;
        if self.printed && data.sblocks_ref().unfinished {
            data.sblocks_clear();
        }
        crate::kuna_body::begin_structure(data);
        let saved = data.kuna_o0jumps.is_some().then(|| o0j::orientation(data));
        self.region_failed = [false; 3];
        let top = if data.get_arch().loop_continue_heads { o0j::HEADS } else { o0j::LATCHES };
        o0j::set_gate(top);
        let res = self.structure_granted(data, ctx);
        if let Some(saved) = saved {
            let mut best = if o0j::refused() && !ctx.deadline_expired() { o0j::gotos(data) } else { 0 };
            let (mut best_level, mut level) = (top, top);
            while best > 0 && level > o0j::OFF && o0j::refused() && !ctx.deadline_expired() {
                level -= 1;
                data.sblocks_clear();
                o0j::restore_orientation(data, &saved);
                o0j::set_gate(level);
                self.structure_granted(data, ctx);
                let left = o0j::gotos(data);
                if left < best {
                    (best, best_level) = (left, level);
                }
            }
            if best_level != level {
                data.sblocks_clear();
                o0j::restore_orientation(data, &saved);
                o0j::set_gate(best_level);
                self.structure_granted(data, ctx);
            }
        }
        o0j::set_gate(o0j::HEADS);
        res
    }
}

impl ActionBlockStructure {
    /// (kuna `condfold auto`) An unoptimized function folds a chain into an
    /// ordinary block only where that removes a goto the source did not write
    /// ([`crate::p8_structure::kuna_o0fold`]).  Such a fold has already paid for
    /// itself, so it does not ask the drive for a decompile without it.
    fn structure_granted(&mut self, data: &mut Funcdata, ctx: &mut ActionContext) -> ApplyResult {
        use crate::p8_structure::kuna_o0fold as o0f;
        data.set_chainfold_granted(false);
        let drops = if data.sblocks_get_size() == 0 { crate::p8_structure::kuna_fatalchain::may_grant(data) } else { None };
        let Some(drops) = drops else {
            return self.structure_held(data, ctx);
        };
        let start = o0f::Start::save(data);
        let count = self.base.count;
        let res = self.structure_held(data, ctx);
        let unrelaxed = !self.relaxed;
        let (written, unwritten) = o0f::gotos(data);
        if unwritten == 0 || (written > 0 && unrelaxed && start.fresh(&drops)) || ctx.deadline_expired() {
            return res;
        }
        let plain = o0f::Structured::take(data, self.base.count - count);
        let region_failed = self.region_failed;
        start.restore(data, true);
        if let Some(granted) = self.structure_relaxed(data, ctx, !unrelaxed) {
            let (kept, left) = o0f::gotos(data);
            if left < unwritten && kept >= written {
                data.set_chainfold_any(start.any());
                return granted;
            }
        }
        self.region_failed = region_failed;
        self.base.count += plain.restore(data);
        res
    }

    /// (kuna `condfold noreturn`) A structuring that relaxed a chain into a
    /// no-return call is kept only when it prints no goto; otherwise the function
    /// is structured again without the relaxation.
    fn structure_held(&mut self, data: &mut Funcdata, ctx: &mut ActionContext) -> ApplyResult {
        self.structure_relaxed(data, ctx, true).unwrap_or(0)
    }

    /// [`Self::structure_held`]; unless `hold`, `None` where it would structure
    /// again without the relaxation, leaving the relaxed structure in place.
    fn structure_relaxed(&mut self, data: &mut Funcdata, ctx: &mut ActionContext, hold: bool) -> Option<ApplyResult> {
        use crate::p8_structure::kuna_o0jumps as o0j;
        if data.sblocks_get_size() != 0 || !crate::p8_structure::kuna_fatalchain::pending(data) {
            return Some(self.structure_once(data, ctx));
        }
        let saved = o0j::orientation(data);
        let relaxed = data.fatalchain_relaxed().clone();
        let any = data.chainfold_any();
        let res = self.structure_once(data, ctx);
        if data.fatalchain_relaxed().len() == relaxed.len()
            || ctx.deadline_expired()
            || o0j::gotos(data) == 0
            || !crate::p8_structure::kuna_fatalchain::folded_any(data, &relaxed)
        {
            return Some(res);
        }
        if !hold {
            return None;
        }
        if data.chainfold_any() && data.bblocks_get_size() >= crate::p8_structure::kuna_fatalchain::GIVE_UP_BLOCKS {
            data.set_chainfold_given_up();
        }
        data.sblocks_clear();
        o0j::restore_orientation(data, &saved);
        data.set_fatalchain_relaxed(relaxed);
        data.set_chainfold_any(any);
        data.set_fatalchain_hold(true);
        let held = self.structure_once(data, ctx);
        data.set_fatalchain_hold(false);
        Some(held)
    }

    fn structure_once(&mut self, data: &mut Funcdata, ctx: &mut ActionContext) -> ApplyResult {
        // C++ blockaction.cc:2170.
        if data.sblocks_get_size() != 0 {
            crate::p8_structure::kuna_condstmts::record_hits(data);
            return 0; // Already structured
        }
        self.relaxed = false;
        data.install_switch_defaults();
        // Cross-arena copy: mirror every bblocks BlockBasic into sblocks as a
        // BlockCopy leaf (the copy's `copy` field points back at the bblocks block
        // so the printer can walk its op list).
        data.seed_sblocks_copy();
        // (kuna) Region-based (Phoenix/SAILR) structurer — `option regionstructure
        // on` (default-off, parity-safe).  When ON, replace Ghidra's
        // `CollapseStructure` with the region-driven structurer
        // (`run_region_structurer`): it runs the KunaRegionIdentifier over the real
        // CFG and structures the seeded `sblocks` graph with the acyclic-sequence
        // schema + SAILR-ordered virtualize-to-goto fallback.  Honest-partial-safe:
        // if it cannot collapse the graph to a single root (an un-virtualizable
        // knot or the hang-guard), re-seed `sblocks` and fall through to the
        // unchanged `CollapseStructure` path.  OFF (default) skips this entirely and
        // output is byte-identical.
        let loop_cond = crate::p8_structure::kuna_loopcond::rule_for(data);
        let gate = crate::p8_structure::kuna_o0jumps::gate_level() as usize;
        if data.get_arch().region_structure && self.region_failed[gate] {
            if ctx.deadline_expired() {
                return 0;
            }
            data.reseed_sblocks_copy();
        } else if data.get_arch().region_structure {
            let mut rs = crate::p8_structure::region_structurer::run_region_structurer(data, ctx.deadline, loop_cond);
            if matches!(rs, Ok((true, _, true))) {
                let with = crate::p8_structure::kuna_loopcond::printed_gotos(data.sblocks_ref(), data.sblocks_root());
                if with > 0 {
                    // Kept only against the structurer's own choice: where that one
                    // fails, so does this, and CollapseStructure decides.
                    data.reseed_sblocks_copy();
                    rs = crate::p8_structure::region_structurer::run_region_structurer(data, ctx.deadline, None);
                    if matches!(rs, Ok((true, _, _)))
                        && crate::p8_structure::kuna_loopcond::printed_gotos(data.sblocks_ref(), data.sblocks_root()) >= with
                    {
                        data.reseed_sblocks_copy();
                        rs = crate::p8_structure::region_structurer::run_region_structurer(data, ctx.deadline, loop_cond);
                    }
                }
            }
            match rs {
                Ok((true, flips, _)) => {
                    // Realize the deferred data-flow half of the loop-condition
                    // `negateCondition`s the region structurer recorded (the same
                    // CBRANCH `boolean_flip`/`fallthru_true` toggle the
                    // CollapseStructure path applies via `take_pending_flips`).
                    for &bb in &flips {
                        data.block_basic_negate_lastop(bb);
                    }
                    crate::kuna_body::record_structure_flips(data, &flips);
                    // Structured by the region structurer; report a single change so
                    // the ActionPool sees progress (spirit of `getChangeCount() > 0`).
                    self.base_mut().count += 1;
                    return 0;
                }
                Ok((false, _, _)) | Err(_) => {
                    if ctx.deadline_expired() {
                        return 0;
                    }
                    self.region_failed[gate] = true;
                    // Could not converge: discard the partially-structured sblocks
                    // and re-seed a clean BlockCopy mirror for the CollapseStructure
                    // fallback (never abort — honest-partial parity).
                    data.reseed_sblocks_copy();
                }
            }
        }
        // Precompute BlockBasic::isComplex over the live op lists (the structuring
        // graph is a BlockCopy mirror without op ownership), keyed by the bblocks
        // id each BlockCopy's `copy` pointer references.  ruleBlockOr/whileDo read
        // it through `CollapseStructure::is_complex`.
        let mut complex_blocks = crate::p8_structure::kuna_condstmts::complex_blocks(data);
        // Precompute the bblocks switch-block → jumpvec slot map (C++
        // `BlockSwitch(ind)` does `ind->getJumptable()`; the structuring graph has
        // no Funcdata pointer, so resolve it here).  A bblocks `BlockBasic` is a
        // switch block when it `is_switch_out` and its last op (a BRANCHIND) has a
        // recovered JumpTable in `jumpvec`.
        let mut switch_blocks: std::collections::BTreeMap<BlockId, usize> =
            std::collections::BTreeMap::new();
        // (kuna) Per-block exit-leaf facts the BlockCopy mirror cannot read: the
        // artificial-halt type of a trailing RETURN (`op_mark_halt`), which tells
        // a no-return-callee halt apart from a genuine source `return`, and the
        // block start address (trace only).
        let mut exitleaf_facts = crate::p8_structure::kuna_ifnoexit::ExitLeafFacts::default();
        let dbg_ifne = crate::p8_structure::kuna_ifnoexit::trace_enabled();
        let guard_arm = data.get_arch().guard_arm.applies(crate::kuna_unoptimized::is_unoptimized(data));
        let want_addr = dbg_ifne || guard_arm || loop_cond.is_some();
        let nbb = data.bblocks_get_size();
        for i in 0..nbb {
            let bb = data.bblocks_get_block(i);
            if let Some(tail) = data.bb_op_tail(bb) {
                if let Some(op) = data.obank().get(tail) {
                    let ht = op.get_halt_type();
                    if ht != 0 {
                        exitleaf_facts.halt.insert(bb, ht);
                    }
                }
            }
            if want_addr {
                let a = crate::block::block_get_start(&data.bblocks_ref().arena, bb);
                exitleaf_facts.addr.insert(bb, a.get_offset());
            }
            if data.bb_is_complex(bb) {
                complex_blocks.insert(bb);
            }
            if data.bblocks_ref().block(bb).is_switch_out() {
                if let Some(indop) = data.bb_op_tail(bb) {
                    if let Some(jt_idx) = data.find_jump_table_index(indop) {
                        switch_blocks.insert(bb, jt_idx);
                    }
                }
            }
        }
        // Precompute the per-switch case-edge topology against the **bblocks**
        // graph (C++ `BlockSwitch::addCase` resolves `outindex`/`isdefault` on the
        // live BlockBasic, whose switch in/out edges structuring never severs).  For
        // each switch BlockBasic, map `(switch_bb, target_bb) → (outindex,
        // isdefault)` using the first out-edge to each target (C++ `getInIndex`
        // returns the first matching in-edge).
        let mut switch_case_edges: std::collections::BTreeMap<(BlockId, BlockId), (int4, bool)> =
            std::collections::BTreeMap::new();
        for &sbb in switch_blocks.keys() {
            let nout = data.bblocks_ref().block(sbb).size_out();
            for j in 0..nout {
                let target = data.bblocks_ref().block(sbb).get_out(j);
                let isdef = data.bblocks_ref().block(sbb).is_default_branch(j);
                switch_case_edges.entry((sbb, target)).or_insert((j, isdef));
            }
        }
        let unrelaxed = complex_blocks.len();
        crate::p8_structure::kuna_fatalchain::relax(data, &mut complex_blocks);
        self.relaxed = complex_blocks.len() < unrelaxed;
        // (kuna, `option condfold`) the condfold-admissible subset of the *complex*
        // blocks under either admission rule: a bounded, branch-free, comment-free
        // printed-statement prefix in front of the trailing CBRANCH (Rule A), or the
        // statement-shape allowlist (Rule B).  Such a sibling may still be folded
        // into a short-circuit operand as a comma expression (angr Phoenix's
        // MultiStatementExpression relaxation).  Empty and unbuilt when the option
        // is off.
        let condfold_sets = crate::p8_structure::kuna_condfold::compute_condfold_sets(
            data,
            crate::p8_structure::kuna_condstmts::condfold_budget(
                data.get_arch().cond_fold,
                data.get_arch().cond_stmts,
            ),
        );
        let apply_index = crate::p8_structure::kuna_ifnoexit::next_apply_index();
        if dbg_ifne {
            eprintln!(
                "[ifne] === func={} entry=0x{:x} apply#{} ===",
                data.get_name(),
                data.get_address().get_offset(),
                apply_index
            );
        }
        // (kuna, `option loopcondhoist`) A structuring by the loop conditions that
        // prints more gotos than the upstream exit choice is not kept.
        let nested = data.get_arch().nested_exit;
        let retry = (loop_cond.is_some() || nested).then(|| {
            (exitleaf_facts.clone(), complex_blocks.clone(), condfold_sets.clone(), switch_blocks.clone(), switch_case_edges.clone())
        });
        let once = collapse_once(
            data,
            loop_cond,
            (exitleaf_facts, complex_blocks, condfold_sets, switch_blocks, switch_case_edges),
            guard_arm,
            apply_index,
            false,
        );
        let (mut collapse_res, mut cc, mut flips, changed, mut nested_seen) = match once {
            Ok(once) => once,
            Err(error) => {
                ctx.error = Some(error);
                return -1;
            }
        };
        let mut kept_cond = loop_cond;
        if let (Some(_), Some(inputs)) = (loop_cond, retry.clone()) {
            let with = crate::p8_structure::kuna_loopcond::printed_gotos(data.sblocks_ref(), data.sblocks_root());
            if collapse_res.is_ok() && with > 0 && changed {
                let first = std::mem::take(data.sblocks_mut());
                let seeded = copy_maps(data);
                data.reseed_sblocks_copy();
                let same_seed = first.root == data.sblocks_ref().root && seeded == copy_maps(data);
                let plain = match collapse_once(data, None, inputs.clone(), guard_arm, apply_index, false) {
                    Ok(plain) => plain,
                    Err(error) => {
                        ctx.error = Some(error);
                        return -1;
                    }
                };
                let without = crate::p8_structure::kuna_loopcond::printed_gotos(data.sblocks_ref(), data.sblocks_root());
                if plain.0.is_ok() && without < with {
                    (collapse_res, cc, flips, _, nested_seen) = plain;
                    kept_cond = None;
                } else if same_seed {
                    *data.sblocks_mut() = first;
                } else {
                    data.reseed_sblocks_copy();
                    match collapse_once(data, loop_cond, inputs, guard_arm, apply_index, false) {
                        Ok(again) => (collapse_res, cc, flips, _, nested_seen) = again,
                        Err(error) => {
                            ctx.error = Some(error);
                            return -1;
                        }
                    }
                }
            }
        }
        // (kuna `nestedexit`) A nested loop that left through its enclosing
        // loop's head leaves through its other exit when that prints fewer gotos.
        if let (true, true, true, Some(inputs)) = (nested, nested_seen, collapse_res.is_ok(), retry) {
            let with = crate::p8_structure::kuna_loopcond::printed_gotos(data.sblocks_ref(), data.sblocks_root());
            if with > 0 {
                let first = std::mem::take(data.sblocks_mut());
                let seeded = copy_maps(data);
                data.reseed_sblocks_copy();
                let same_seed = first.root == data.sblocks_ref().root && seeded == copy_maps(data);
                let trial = match collapse_once(data, kept_cond, inputs.clone(), guard_arm, apply_index, true) {
                    Ok(trial) => trial,
                    Err(error) => {
                        ctx.error = Some(error);
                        return -1;
                    }
                };
                let without = crate::p8_structure::kuna_loopcond::printed_gotos(data.sblocks_ref(), data.sblocks_root());
                if trial.0.is_ok() && without < with {
                    (collapse_res, cc, flips, _, _) = trial;
                } else if same_seed {
                    *data.sblocks_mut() = first;
                } else {
                    data.reseed_sblocks_copy();
                    match collapse_once(data, kept_cond, inputs, guard_arm, apply_index, false) {
                        Ok(again) => (collapse_res, cc, flips, _, _) = again,
                        Err(error) => {
                            ctx.error = Some(error);
                            return -1;
                        }
                    }
                }
            }
        }
        // (kuna `foldentry`) A structuring that moved a jump is replaced by the one
        // that prints every jump as written. So is one that stopped half way, whose
        // unfolded tests would print without their jumps.
        if (self.printed && collapse_res.is_err())
            || (collapse_res.is_ok() && !crate::p8_structure::kuna_foldentry::kept(data, "CollapseStructure"))
        {
            data.reseed_sblocks_copy();
            let sroot = data.sblocks_root();
            crate::p8_structure::kuna_foldentry::mark_every_jump(data.sblocks_mut(), sroot);
            let (switch_blocks, switch_case_edges) = crate::p8_structure::region_structurer::compute_switch_maps(data);
            let inputs = (Default::default(), Default::default(), Default::default(), switch_blocks, switch_case_edges);
            match collapse_once(data, None, inputs, false, apply_index, false) {
                Ok(again) => (collapse_res, cc, flips, _, _) = again,
                Err(error) => {
                    ctx.error = Some(error);
                    return -1;
                }
            }
        }
        // Realize the deferred data-flow half of BlockBasic::negateCondition: each
        // recorded bblocks block has its trailing CBRANCH `boolean_flip`/
        // `fallthru_true` toggled (XOR-reduced — even flips cancel).  This must run
        // whether or not `collapse_all` Err'd, because the flips that were already
        // recorded reflect topology changes the collapse committed before aborting.
        for &bb in &flips {
            data.block_basic_negate_lastop(bb);
        }
        crate::kuna_body::record_structure_flips(data, &flips);
        data.kuna_structure_failure = collapse_res.err().map(|error| error.explain().to_string());
        if data.kuna_structure_failure.is_some() {
            data.sblocks_mut().unfinished = true;
            return 0;
        }
        self.base_mut().count += cc;
        0
    }
}

/// \brief Perform final organization of the control-flow structure (C++
/// `ActionFinalStructure`).  Label unstructured edges, order switch cases, and
/// order disjoint components.
pub struct ActionFinalStructure {
    base: ActionBase,
}

impl ActionFinalStructure {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionFinalStructure { base: ActionBase::new(0, "finalstructure", g) })
    }
}

impl Action for ActionFinalStructure {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionFinalStructure { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if let Some(error) = data.kuna_structure_failure.take() {
            data.warning_header(&format!(
                "structuring failed, the control flow below may be incomplete: {error}"
            ));
        }
        // graph.orderBlocks(): put the residual top-level components in final
        // printing order — the entry component first, RETURN-terminated components
        // last, the rest by reverse-post-order index.  Without it a function whose
        // structuring left more than one component prints from whichever component
        // the collapse happened to append first, stranding the real entry behind an
        // unconditional `goto` as dead code (port of blockaction.cc:2192).
        data.sblocks_order_blocks();
        // `finalizePrinting` is ported for the switch case: assign + sort the case
        // labels from the recovered JumpTable so the printer can emit `case N:`,
        // and for the whiledo case: finalize the for-loop iterator/initializer
        // (BlockWhileDo::finalizePrinting) so the printer can emit
        // `for (init; cond; iter)`.
        // STUB(W7/W8): `scopeBreak` (the rest of the goto/break print-prep) remains
        // unported in `block.rs`.  Recorded as losses.
        // (`markLabelBumpUp` is now ported — see the call below.)
        data.finalize_switch_printing();
        data.finalize_forloop_printing();
        // graph.scopeBreak(-1,-1): lower loop-exit `goto <successor>` edges to
        // structured `break;` (a port of Ghidra `BlockGraph::scopeBreak`, the
        // `scopeBreak` STUB filled by `kuna_loopbreak_recovery`).  Gated by the
        // `loopbreak_recovery` P0 assertion (`recover_loop_break`, opt-in
        // default-off); must run BEFORE `markUnstructured` so a converted break's
        // target is no longer marked as an unstructured goto label.  (kuna)
        if data.get_arch().recover_loop_break {
            let sroot = data.sblocks_root();
            crate::kuna_loopbreak_recovery::kuna_scope_break(data.sblocks_mut(), sroot);
        }
        // graph.markUnstructured(): flag goto targets so the printer emits a label
        // line for them (and a clause carrying one suppresses the `else if`
        // collapse).  The graph-side recursion is faithful; the op-flag print-prep
        // it enables is the BlockCopy label statement.
        let sroot = data.sblocks_root();
        if data.get_arch().loop_continue {
            let points = crate::p8_structure::kuna_loopcontinue::continue_points(data, sroot);
            crate::p8_structure::kuna_loopcontinue::recover_continues(data.sblocks_mut(), sroot, &points);
            // (kuna `loopcontinue auto`) the recorded `continue;` statements.
            crate::p8_structure::kuna_o0jumps::print_continues(data, &points);
        }
        data.sblocks_mut().mark_unstructured(sroot);
        // graph.markLabelBumpUp(false): let loop blocks steal the label of their
        // (first) component so a loop-head label is hoisted to its own line above
        // the loop rather than emitted inside the loop condition (invalid C).
        // Must run AFTER markUnstructured (it reads the f_unstructured_targ marks
        // via the printer's emitAnyLabelStatement).  (port of blockaction.cc:2196)
        data.sblocks_mut().mark_label_bump_up(sroot, false);
        0
    }
}

/// \brief Look for conditional branch expressions that have been split and
/// rejoin them (C++ `ActionNodeJoin`).  Drives [`ConditionalJoin`].
pub struct ActionNodeJoin {
    base: ActionBase,
}

impl ActionNodeJoin {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionNodeJoin { base: ActionBase::new(0, "nodejoin", g) })
    }
}

impl Action for ActionNodeJoin {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionNodeJoin { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ (blockaction.cc:2327): iterate the basic blocks; for each 2-out
        // block bb, pick the out block with the fewer in-edges (`leastout`), and
        // if it has >1 in-edge, try ConditionalJoin::match(bb, sibling) for every
        // other in-edge.  On a match: count+=1; execute(); clear().
        let graph = data.bblocks_ref();
        if graph.root.is_none() {
            return 0;
        }
        let root = graph.root.unwrap();
        if graph.block(root).get_size() == 0 {
            return 0;
        }
        let mut condjoin = ConditionalJoin::new();
        let n = data.bblocks_ref().block(root).get_size();
        for i in 0..n {
            let bb = data.bblocks_ref().block(root).get_block(i);
            if data.bblocks_ref().block(bb).size_out() != 2 {
                continue;
            }
            let out1 = data.bblocks_ref().block(bb).get_out(0);
            let out2 = data.bblocks_ref().block(bb).get_out(1);
            let (leastout, inslot);
            if data.bblocks_ref().block(out1).size_in() < data.bblocks_ref().block(out2).size_in() {
                leastout = out1;
                inslot = data.bblocks_ref().block(bb).get_out_rev_index(0);
            } else {
                leastout = out2;
                inslot = data.bblocks_ref().block(bb).get_out_rev_index(1);
            }
            if data.bblocks_ref().block(leastout).size_in() == 1 {
                continue;
            }

            let size_in = data.bblocks_ref().block(leastout).size_in();
            for j in 0..size_in {
                if j == inslot {
                    continue;
                }
                let bb2 = data.bblocks_ref().block(leastout).get_in(j);
                if condjoin.match_blocks(bb, bb2, data) {
                    self.base_mut().count += 1; // Indicate change has been made
                    condjoin.execute(data).expect("ConditionalJoin::execute");
                    condjoin.clear();
                    break;
                }
            }
        }
        0
    }
}

/// \brief Split the epilog code of the function (C++ `ActionReturnSplit`).
/// Introduce RETURN operations corresponding to individual branches flowing to
/// the epilog.
pub struct ActionReturnSplit {
    base: ActionBase,
}

impl ActionReturnSplit {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionReturnSplit { base: ActionBase::new(0, "returnsplit", g) })
    }
}

impl Action for ActionReturnSplit {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionReturnSplit { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ (blockaction.cc:2265): iterate `data.beginOp(CPUI_RETURN)`, gather
        // goto-return blocks (`gatherReturnGotos`), pick splittable RETURN blocks
        // (`isSplittable`), and `data.nodeSplit(retnode[i],splitedge[i])`.  The
        // driver lives on Funcdata (it needs op + block + cloner access).
        let changes = data.return_split_apply();
        self.base_mut().count += changes;
        0
    }
}

pub(crate) struct StackScopeRegion {
    pub graph: BlockId,
    // Entry first; the remaining native block ids are sorted.
    blocks: Vec<BlockId>,
}

impl StackScopeRegion {
    pub(crate) fn contains(&self, block: &BlockId) -> bool {
        *block == self.blocks[0] || self.blocks[1..].binary_search(block).is_ok()
    }

    pub(crate) fn complex_blocks(&self, all: &std::collections::BTreeSet<BlockId>) -> std::collections::BTreeSet<BlockId> {
        let mut result: std::collections::BTreeSet<_> = all.iter().copied().filter(|block| self.contains(block)).collect();
        result.insert(self.blocks[0]); // A declaration is not a comma expression.
        result
    }

    pub(crate) fn condition_sets(&self, all: &crate::p8_structure::kuna_condfold::CondFoldSets)
        -> crate::p8_structure::kuna_condfold::CondFoldSets
    {
        crate::p8_structure::kuna_condfold::CondFoldSets {
            prefix: all.prefix.iter().copied().filter(|block| self.contains(block) && *block != self.blocks[0]).collect(),
            shape: all.shape.iter().filter(|(block, _)| self.contains(block) && **block != self.blocks[0])
                .map(|(&block, &shape)| (block, shape)).collect(),
        }
    }
}

/// Pin proved native lifetimes before either structurer folds their interiors.
pub(crate) fn seed_stack_scope_regions(data: &mut Funcdata) -> KunaResult<Vec<StackScopeRegion>> {
    let sroot = data.sblocks_root();
    let mut scopes = Vec::with_capacity(data.kuna_stack_scopes.len());
    for index in 0..data.kuna_stack_scopes.len() {
        let (allocation, end) = data.kuna_stack_scopes[index];
        if data.obank().get(allocation).is_none_or(|op| op.is_dead()) {
            continue;
        }
        let body = crate::p3_dataflow::kuna_stackalloc::scoped_region(data, allocation, end)
            .map_err(KunaError::lowlevel)?;
        // There is one continuing exit target, not necessarily one edge:
        // native block cleanup can leave several paths to the same boundary.
        // identify_internal deduplicates those edges when it groups the body.
        if body[0] == end {
            return Err(KunaError::lowlevel("Native stack lifetime boundary merged into its body"));
        }
        scopes.push(body);
    }
    // A lifetime nested in another is a node of the outer region.
    scopes.sort_by_key(Vec::len);
    let mut regions: Vec<StackScopeRegion> = Vec::with_capacity(scopes.len());
    for body in scopes {
        let mut region = StackScopeRegion { graph: sroot, blocks: body };
        let mut nodes = Vec::with_capacity(region.blocks.len());
        let mut first = 0;
        let mut held = 0;
        for &node in data.sblocks_ref().block(sroot).get_list() {
            let inner = regions.iter().find(|inner| inner.graph == node);
            let (head, size) = match (inner, data.sblocks_ref().block(node).get_copy()) {
                (Some(inner), _) if inner.blocks.iter().all(|block| region.contains(block)) => (inner.blocks[0], inner.blocks.len()),
                (None, Some(native)) if region.contains(&native) => (native, 1),
                _ => continue,
            };
            if head == region.blocks[0] {
                first = nodes.len();
            }
            nodes.push(node);
            held += size;
        }
        if held != region.blocks.len() {
            return Err(KunaError::lowlevel("Native stack lifetime region has no intact block mirror"));
        }
        nodes.swap(0, first);
        region.graph = data.sblocks_mut().new_stack_scope_region(sroot, &nodes);
        regions.push(region);
    }
    Ok(regions)
}

#[cfg(test)]
mod tests;
