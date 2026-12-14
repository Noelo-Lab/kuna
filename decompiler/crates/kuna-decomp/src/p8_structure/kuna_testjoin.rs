//! Join two copies of a conditional test the compiler duplicated (`option testjoin`).
//!
//! An optimizing compiler copies a small block that ends in a conditional branch
//! into the paths that reach it: loop rotation copies a loop's test in front of
//! the loop, block reordering copies a test block to save a jump, and a loop test
//! of the form `a || b` ends up both before the loop and at the bottom of its body.
//! The copies branch to the same two blocks.  The structurer sees a loop entered
//! in the middle or two tests where the source has one, and prints a `goto`:
//!
//! ```c
//! v2 = *v1;
//! if (v2 != ' ') goto label_2a31d;     // while (*cp == ' ' || *cp == '\t')
//! do {                                 //   cp++;
//!   do { v2 = v1[1]; v1 = &v1[1]; } while (v2 == ' ');
//! label_2a31d: ;
//! } while (v2 == '\t');
//! ```
//!
//! [`ActionTestJoin`] runs on the p-code graph next to
//! [`ActionLatchJoin`](crate::p8_structure::kuna_latchjoin::ActionLatchJoin) and joins
//! any two blocks `A` and `B` that end in a conditional branch to the same two
//! targets, with that pass's matcher
//! ([`match_copies`](crate::p8_structure::kuna_latchjoin::match_copies)): the
//! ops of the two copies are paired from the branch backwards, the longest run
//! that is operation-for-operation identical (values from before the run meet in a
//! new MULTIEQUAL) moves into a new block `J`, and both copies fall into `J`.
//! Unlike two latches of one header, a copy may branch to itself (the inner loop
//! above).  The join is exact: the run holds no call, store or user op, nothing
//! runs between the end of either copy and `J`, so each path runs the same
//! operations in the same order on the same values.  Unoptimized functions are
//! left alone, and the drive's goto check on joined loops
//! ([`joined_gotos`](crate::p8_structure::kuna_latchjoin::joined_gotos)) covers these
//! joins too.

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::BlockId;
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_latchjoin::{execute, match_copies, Plan};

/// Joins performed per apply, a bound on the restart loop.
const MAX_JOINS: usize = 16;

/// \brief Join two copies of a conditional test into one block.
pub struct ActionTestJoin {
    base: ActionBase,
}

impl ActionTestJoin {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionTestJoin { base: ActionBase::new(0, "testjoin", g) })
    }
}

impl Action for ActionTestJoin {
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
        Some(Box::new(ActionTestJoin { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().test_join
            || data.kuna_latch_join_withdrawn
            || crate::p3_dataflow::kuna_unoptimized::is_unoptimized(data)
        {
            return 0;
        }
        let mut joins = 0;
        while joins < MAX_JOINS {
            let Some(plan) = find_plan(data) else { break };
            execute(data, &plan);
            if let Some(j) = data.kuna_latch_blocks.pop() {
                data.kuna_test_blocks.push(j);
            }
            joins += 1;
        }
        data.kuna_latch_joins += joins as u32;
        data.kuna_test_joins += joins as u32;
        self.base_mut().count += joins as i32;
        0
    }
}

/// The first pair of blocks that end in a test to the same two targets and join.
/// Each block `A` is paired with the other predecessors of its target that has
/// fewer in-edges.
fn find_plan(data: &Funcdata) -> Option<Plan> {
    let graph = data.bblocks_ref();
    let root = graph.root?;
    let n = graph.block(root).get_size();
    for i in 0..n {
        let g = data.bblocks_ref();
        let a = g.block(root).get_block(i);
        let ab = g.block(a);
        if ab.size_out() != 2 {
            continue;
        }
        let targets = [ab.get_out(0), ab.get_out(1)];
        if targets[0] == targets[1] {
            continue;
        }
        let t = if g.block(targets[0]).size_in() <= g.block(targets[1]).size_in() { targets[0] } else { targets[1] };
        let tb = g.block(t);
        for j in 0..tb.size_in() {
            let b: BlockId = tb.get_in(j);
            if b == a {
                continue;
            }
            let bb = g.block(b);
            if bb.size_out() != 2 || !(targets.contains(&bb.get_out(0)) && targets.contains(&bb.get_out(1))) {
                continue;
            }
            if let Ok(plan) = match_copies(data, None, a, b) {
                return Some(plan);
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "kuna_testjoin/tests.rs"]
mod tests;
