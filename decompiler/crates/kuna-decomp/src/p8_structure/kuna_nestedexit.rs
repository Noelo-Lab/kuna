//! (kuna `nestedexit`) Which exit a nested loop keeps when one of its exits is
//! the enclosing loop's head.
//!
//! An optimizing compiler threads a test that follows an inner loop into the
//! loop's exits when the outcome is known there.  In
//!
//! ```c
//! while (getline(&line, &n, fp) != -1) {
//!   start = line;
//!   while (*start && isspace(*start)) start++;
//!   if (!*start) continue;
//!   ...
//! }
//! ```
//!
//! the `*start == 0` exit of the inner loop jumps straight to the outer loop's
//! head, and the `!isspace` exit goes on to the rest of the body.  Upstream's
//! `LoopBody::findExit` takes the first exit edge of a tail that stays inside
//! the enclosing loop, here the edge to the enclosing loop's head.  The inner
//! loop then ends the outer body, and the rest of that body is reached only by
//! `goto`s and prints after the loops.
//!
//! [`other_exit`] names the inner loop's other exit inside the enclosing loop.
//! `ActionBlockStructure` structures the function a second time taking it,
//! for every nested loop that has one, and keeps that structuring only when it
//! prints fewer `goto`s than the first.  Both are structurings of the same
//! block graph: an exit that is not the loop's own prints as a `break`,
//! `continue` or `goto` to the block it reaches, so the program is the same;
//! only which edges print as jumps changes.

use crate::block::BlockGraph;
use crate::context::BlockId;
use crate::p8_structure::blockaction::LoopBody;

/// The exit of `lb` other than its enclosing loop's head, when `exit`, the exit
/// the structurer chose, is that head and the enclosing loop offers another.
pub(crate) fn other_exit(
    lb: &LoopBody,
    body: &[BlockId],
    graph: &mut BlockGraph,
    looporder: &[LoopBody],
    cond: Option<BlockId>,
    exit: Option<BlockId>,
) -> Option<BlockId> {
    let head = lb.container_head(looporder)?;
    if exit != Some(head) {
        return None;
    }
    lb.choose_exit(body, graph, looporder, cond, Some(head)).filter(|&other| other != head)
}
