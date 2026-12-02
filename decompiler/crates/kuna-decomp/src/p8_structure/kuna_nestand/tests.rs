use crate::block::{block_flags, BlockGraph, BlockKind, BlockType, FlowBlock};
use crate::context::BlockId;
use kuna_num::opcodes::OpCode;

fn node(g: &mut BlockGraph, kind: BlockKind) -> BlockId {
    g.arena.insert(FlowBlock::new_kind(kind))
}

fn leaf(g: &mut BlockGraph) -> BlockId {
    node(g, BlockKind::Copy { copy: None })
}

fn plain_if(g: &mut BlockGraph) -> BlockId {
    node(g, BlockKind::If { gototype: block_flags::f_goto_goto, gototarget: None })
}

/// `root: [if (a) { if (b) body; gap }]`, the inner `if` in a list with a
/// leaf beside it.
fn nest() -> (BlockGraph, [BlockId; 8]) {
    let mut g = BlockGraph::new();
    let root = node(&mut g, BlockKind::Graph);
    g.root = Some(root);
    let (a, b, body, gap) = (leaf(&mut g), leaf(&mut g), leaf(&mut g), leaf(&mut g));
    let (outer, inner) = (plain_if(&mut g), plain_if(&mut g));
    let wrap = node(&mut g, BlockKind::Ls);
    g.kuna_set_components(inner, vec![b, body]);
    g.kuna_set_components(wrap, vec![inner, gap]);
    g.kuna_set_components(outer, vec![a, wrap]);
    g.kuna_set_components(root, vec![outer]);
    (g, [root, outer, a, wrap, inner, b, body, gap])
}

#[test]
fn the_outer_if_takes_an_and_of_both_tests_and_the_inner_body() {
    let (mut g, [root, outer, a, wrap, inner, b, body, gap]) = nest();
    let cond = g.kuna_join_nested_if(outer, inner, &[wrap, gap]);
    assert_eq!(g.block(root).get_list(), &[outer]);
    assert_eq!(g.block(outer).get_list(), &[cond, body]);
    assert_eq!(g.block(cond).get_type(), BlockType::Condition);
    assert_eq!(g.block(cond).get_condition_opcode(), Some(OpCode::CPUI_BOOL_AND));
    assert_eq!(g.block(cond).get_list(), &[a, b]);
    for (child, parent) in [(cond, outer), (body, outer), (a, cond), (b, cond)] {
        assert_eq!(g.block(child).get_parent(), Some(parent));
    }
    for gone in [inner, wrap, gap] {
        assert!(!g.arena.contains_key(gone), "{gone:?} should leave the tree");
    }
}

#[test]
fn a_chain_folds_into_one_condition_outer_pair_first() {
    let (mut g, [_, outer, a, wrap, inner, b, _, gap]) = nest();
    let deeper = plain_if(&mut g);
    let c = leaf(&mut g);
    let s = leaf(&mut g);
    g.kuna_set_components(deeper, vec![c, s]);
    g.kuna_set_components(inner, vec![b, deeper]);
    let first = g.kuna_join_nested_if(outer, inner, &[wrap, gap]);
    assert_eq!(g.block(outer).get_list(), &[first, deeper]);
    let second = g.kuna_join_nested_if(outer, deeper, &[]);
    assert_eq!(g.block(outer).get_list(), &[second, s]);
    assert_eq!(g.block(second).get_list(), &[first, c]);
    assert_eq!(g.block(first).get_list(), &[a, b]);
    assert!(!g.arena.contains_key(deeper));
}
