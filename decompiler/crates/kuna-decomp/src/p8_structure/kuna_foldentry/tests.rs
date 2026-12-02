use super::*;
use crate::block::{block_flags, BlockKind, FlowBlock};

fn graph(n: usize, edges: &[(usize, usize)]) -> (BlockGraph, BlockId, Vec<BlockId>) {
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    g.root = Some(root);
    let b: Vec<BlockId> = (0..n).map(|_| g.new_block(root)).collect();
    for &(s, d) in edges {
        g.add_edge(b[s], b[d]);
    }
    (g, root, b)
}

#[test]
fn a_fold_entered_at_its_start_moves_nothing() {
    let (mut g, root, b) = graph(4, &[(0, 1), (0, 2), (1, 2), (2, 3)]);
    g.new_block_if(root, b[0], b[1]);
    g.new_block_list(root, &[b[2], b[3]]).unwrap();
    assert_eq!(g.side_entries, 0);
}

#[test]
fn a_fold_entered_after_its_start_counts_the_moved_jump() {
    let (mut g, root, b) = graph(4, &[(0, 1), (0, 2), (1, 2), (2, 3)]);
    let ls = g.new_block_list(root, &[b[1], b[2]]).unwrap();
    assert_eq!(g.side_entries, 1);
    assert_eq!((g.block(b[0]).size_out(), g.block(b[0]).get_out(0)), (1, ls));
}

#[test]
fn every_jump_but_a_switch_edge_is_marked() {
    let (mut g, root, b) = graph(4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
    g.block_mut(b[1]).set_flag(block_flags::f_switch_out);
    mark_every_jump(&mut g, root);
    assert!(g.block(b[0]).is_goto_out(0) && g.block(b[0]).is_goto_out(1));
    assert!(!g.block(b[1]).is_goto_out(0));
    assert!(g.block(b[2]).is_goto_out(0));
}
