use super::*;
use crate::block::{CaseOrder, FlowBlock};

struct Tree(BlockGraph, BlockId);

impl Tree {
    /// A root list; `after` stands behind everything else in it.
    fn new() -> (Self, BlockId) {
        let mut g = BlockGraph::new();
        let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Ls));
        g.root = Some(root);
        let after = g.arena.insert(FlowBlock::new_kind(BlockKind::Copy { copy: None }));
        (Self(g, root), after)
    }
    fn node(&mut self, kind: BlockKind, parts: &[BlockId]) -> BlockId {
        let id = self.0.arena.insert(FlowBlock::new_kind(kind));
        for &part in parts { self.0.add_block(id, part); }
        id
    }
    fn leaf(&mut self) -> BlockId { self.node(BlockKind::Copy { copy: None }, &[]) }
    fn goto(&mut self, target: BlockId) -> BlockId {
        let body = self.leaf();
        self.node(BlockKind::Goto { gototarget: Some(target), gototype: block_flags::f_goto_goto }, &[body])
    }
    fn switch(&mut self, cases: &[BlockId]) -> BlockId {
        let caseblocks = cases.iter().map(|&block| CaseOrder {
            block, basicblock: None, label: 0, depth: 0, chain: -1, outindex: 0, gototype: 0, isexit: false, isdefault: false,
        }).collect();
        let head = self.leaf();
        let mut parts = vec![head];
        parts.extend(cases);
        self.node(BlockKind::Switch { caseblocks, jt_index: 0 }, &parts)
    }
    /// Put `parts` and `after` in the root, run the pass, and read `isexit` of `switch`.
    fn exits(mut self, parts: &[BlockId], after: BlockId, switch: BlockId) -> (Vec<bool>, BlockGraph) {
        for &part in parts.iter().chain([&after]) { self.0.add_block(self.1, part); }
        kuna_scope_break(&mut self.0, self.1);
        (self.0.block(switch).switch_caseblocks().iter().map(|c| c.isexit).collect(), self.0)
    }
}

#[test]
fn a_break_from_an_inner_switch_leaves_the_outer_case_too() {
    let (mut t, after) = Tree::new();
    let (jump, stop, other) = (t.goto(after), t.leaf(), t.leaf());
    let inner = t.switch(&[jump, stop]);
    let head = t.leaf();
    let body = t.node(BlockKind::Ls, &[head, inner]);
    let outer = t.switch(&[body, other]);
    let (exits, g) = t.exits(&[outer], after, outer);
    assert_eq!(g.block(jump).get_goto_type(), block_flags::f_break_goto);
    assert_eq!(exits, [true, false]);
    assert!(g.block(inner).switch_caseblocks().iter().all(|c| !c.isexit), "the jump leaves its own case");
}

#[test]
fn a_break_from_a_loop_leaves_the_case_too() {
    let loops = [BlockKind::InfLoop, BlockKind::DoWhile];
    for kind in loops {
        let (mut t, after) = Tree::new();
        let (jump, other) = (t.goto(after), t.leaf());
        let body = t.node(kind, &[jump]);
        let outer = t.switch(&[body, other]);
        assert_eq!(t.exits(&[outer], after, outer).0, [true, false]);
    }
}

#[test]
fn a_case_that_does_not_end_behind_the_break_stays_as_it_is() {
    // A break of the switch itself, one in the last case, and one with a return behind it.
    let (mut t, after) = Tree::new();
    let (direct, other) = (t.goto(after), t.leaf());
    let outer = t.switch(&[direct, other]);
    assert_eq!(t.exits(&[outer], after, outer).0, [false, false]);

    let (mut t, after) = Tree::new();
    let (jump, other) = (t.goto(after), t.leaf());
    let body = t.node(BlockKind::InfLoop, &[jump]);
    let outer = t.switch(&[other, body]);
    assert_eq!(t.exits(&[outer], after, outer).0, [false, false]);

    let (mut t, after) = Tree::new();
    let (stop, other) = (t.leaf(), t.leaf());
    let jump = t.goto(stop);
    let body = t.node(BlockKind::InfLoop, &[jump]);
    let list = t.node(BlockKind::Ls, &[body, stop]);
    let outer = t.switch(&[list, other]);
    let (exits, g) = t.exits(&[outer], after, outer);
    assert_eq!(g.block(jump).get_goto_type(), block_flags::f_break_goto);
    assert_eq!(exits, [false, false]);
}

#[test]
fn the_break_passes_through_every_level() {
    // case { switch { case { loop { goto after } } other } } other
    let (mut t, after) = Tree::new();
    let (jump, a, b) = (t.goto(after), t.leaf(), t.leaf());
    let body = t.node(BlockKind::InfLoop, &[jump]);
    let inner = t.switch(&[body, a]);
    let outer = t.switch(&[inner, b]);
    let (exits, g) = t.exits(&[outer], after, outer);
    assert_eq!(exits, [true, false]);
    assert!(g.block(inner).switch_caseblocks()[0].isexit);
}
