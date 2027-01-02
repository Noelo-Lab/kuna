//! Porter in-module tests for `block.rs`.
//!
//! Exercise: graph construction + edge ops preserving C++ ordering and the
//! reverse-index mirror invariant; the Cooper/Harvey/Kennedy dominator tree on
//! straight-line / diamond / loop / irreducible graphs; the Tarjan
//! spanning-tree edge labels; and the FlowBlock encode/decode round-trip via
//! `PackedEncode`/`PackedDecode`.

use std::rc::Rc;

use kuna_base::address::{Address, RangeList};
use kuna_base::marshal::{Decoder, PackedDecode, PackedEncode};
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace};
use kuna_base::types::{int4, uint4};

use super::*;

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// Build a manager with const(0) and ram(1) so basic-block covers have a space.
fn build_manager() -> AddrSpaceManager {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "ram",
        false,
        8,
        1,
        1,
        addrspace_flags::hasphysical,
        1,
        1,
    )))
    .unwrap();
    m.set_default_code_space(1).unwrap();
    m
}

fn ram(m: &AddrSpaceManager) -> Rc<AddrSpace> {
    Rc::clone(m.get_space(1).unwrap())
}

/// A graph + a root BlockGraph node holding `n` plain components.
fn build_graph(n: usize) -> (BlockGraph, BlockId, Vec<BlockId>) {
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    g.root = Some(root);
    let mut blocks = Vec::new();
    for _ in 0..n {
        blocks.push(g.new_block(root));
    }
    (g, root, blocks)
}

#[test]
fn nested_folds_keep_parent_order_and_clear_membership_marks() {
    let (mut g, root, v) = build_graph(6);
    g.add_edge(v[0], v[4]);
    g.add_edge(v[4], v[1]);
    g.add_edge(v[1], v[5]);
    g.add_edge(v[5], v[2]);
    let inner = g.new_block_list(root, &[v[4], v[1]]).unwrap();
    assert_eq!(g.block(root).get_list(), &[v[0], v[2], v[3], v[5], inner]);
    assert_eq!(g.block(inner).get_list(), &[v[4], v[1]]);
    let outer = g.new_block_list(root, &[inner, v[5]]).unwrap();
    assert_eq!(g.block(root).get_list(), &[v[0], v[2], v[3], outer]);
    assert_eq!(g.block(outer).get_list(), &[inner, v[5]]);
    assert_eq!(g.block(v[0]).get_out(0), outer);
    assert_eq!(g.block(v[2]).get_in(0), outer);
    assert!(g.arena.values().all(|b| !b.is_mark()));
    assert_edges_consistent(&g, root);
}

#[test]
fn if_folds_preserve_the_list_in_both_component_orders() {
    for cond in 0..8 {
        for body in 0..8 {
            if cond == body {
                continue;
            }
            for marks_clear in [false, true] {
                let (mut g, root, v) = build_graph(9);
                g.add_edge(v[cond], v[8]);
                g.add_edge(v[cond], v[body]);
                g.add_edge(v[body], v[8]);
                g.block_mut(v[body]).set_flag(block_flags::f_interior_gotoout);
                let merged = g.new_block_if_in_pass(root, v[cond], v[body], marks_clear);
                let mut expected = v.clone();
                expected.retain(|&id| id != v[cond] && id != v[body]);
                expected.push(merged);
                assert_eq!(g.block(root).get_list(), expected);
                assert_eq!(g.block(merged).get_list(), &[v[cond], v[body]]);
                assert!(g.block(merged).get_flags() & block_flags::f_interior_gotoout != 0);
                assert!(g.arena.values().all(|b| !b.is_mark()));
                assert_edges_consistent(&g, root);
            }
        }
    }
}

/// Verify the in/out edge mirror invariant of the whole graph: every out edge
/// has a matching in edge at its reverse_index that points back and vice versa
/// (the C++ `checkEdges` invariant).
fn assert_edges_consistent(g: &BlockGraph, root: BlockId) {
    let list: Vec<BlockId> = g.arena[root].get_list().to_vec();
    for &bl in &list {
        for i in 0..g.arena[bl].intothis.len() {
            let edge = &g.arena[bl].intothis[i];
            let rev = edge.reverse_index as usize;
            let other = edge.point.unwrap();
            let edger = &g.arena[other].outofthis[rev];
            assert_eq!(edger.point, Some(bl), "intothis mirror point");
            assert_eq!(edger.reverse_index as usize, i, "intothis mirror index");
        }
        for i in 0..g.arena[bl].outofthis.len() {
            let edge = &g.arena[bl].outofthis[i];
            let rev = edge.reverse_index as usize;
            let other = edge.point.unwrap();
            let edger = &g.arena[other].intothis[rev];
            assert_eq!(edger.point, Some(bl), "outofthis mirror point");
            assert_eq!(edger.reverse_index as usize, i, "outofthis mirror index");
        }
    }
}

// ---------------------------------------------------------------------------
// edge construction / ordering
// ---------------------------------------------------------------------------

#[test]
fn add_edge_orders_in_out_and_sets_reverse_index() {
    let (mut g, root, b) = build_graph(3);
    // 0 -> 1, 0 -> 2 : out edges of 0 are [1,2] in insertion order
    g.add_edge(b[0], b[1]);
    g.add_edge(b[0], b[2]);
    assert_eq!(g.arena[b[0]].size_out(), 2);
    assert_eq!(g.arena[b[0]].get_out(0), b[1]);
    assert_eq!(g.arena[b[0]].get_out(1), b[2]);
    // 1 and 2 each have one in edge from 0
    assert_eq!(g.arena[b[1]].size_in(), 1);
    assert_eq!(g.arena[b[1]].get_in(0), b[0]);
    // reverse indices: 0's out[0] mirrors 1's in[0]
    assert_eq!(g.arena[b[0]].get_out_rev_index(0), 0);
    assert_eq!(g.arena[b[0]].get_out_rev_index(1), 0);
    assert_edges_consistent(&g, root);
}

#[test]
fn remove_edge_shifts_and_corrects_reverse_indices() {
    let (mut g, root, b) = build_graph(4);
    // 0 has three out edges to 1,2,3
    g.add_edge(b[0], b[1]);
    g.add_edge(b[0], b[2]);
    g.add_edge(b[0], b[3]);
    // remove the middle edge 0->2; remaining out edges slide to [1,3]
    g.remove_edge(b[0], b[2]);
    assert_eq!(g.arena[b[0]].size_out(), 2);
    assert_eq!(g.arena[b[0]].get_out(0), b[1]);
    assert_eq!(g.arena[b[0]].get_out(1), b[3]);
    assert_eq!(g.arena[b[2]].size_in(), 0);
    assert_edges_consistent(&g, root);
}

#[test]
fn swap_edges_flips_out_order_and_flip_path_flag() {
    let (mut g, root, b) = build_graph(3);
    g.add_edge(b[0], b[1]); // false out
    g.add_edge(b[0], b[2]); // true out
    assert!(!g.arena[b[0]].get_flip_path());
    g.swap_edges(b[0]);
    assert_eq!(g.arena[b[0]].get_out(0), b[2]);
    assert_eq!(g.arena[b[0]].get_out(1), b[1]);
    assert!(g.arena[b[0]].get_flip_path());
    assert_edges_consistent(&g, root);
}

#[test]
fn switch_edge_replaces_target_in_place() {
    let (mut g, root, b) = build_graph(4);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[0], b[2]);
    // move the 0->1 edge to 0->3, preserving slot 0
    g.switch_edge(b[0], b[1], b[3]);
    assert_eq!(g.arena[b[0]].get_out(0), b[3]);
    assert_eq!(g.arena[b[0]].get_out(1), b[2]);
    assert_eq!(g.arena[b[1]].size_in(), 0);
    assert_eq!(g.arena[b[3]].size_in(), 1);
    assert_edges_consistent(&g, root);
}

#[test]
fn out_edge_flag_mirrors_to_in_edge() {
    let (mut g, _root, b) = build_graph(2);
    g.add_edge(b[0], b[1]);
    g.set_out_edge_flag(b[0], 0, edge_flags::f_loop_edge);
    assert!(g.arena[b[0]].is_loop_out(0));
    assert!(g.arena[b[1]].is_loop_in(0));
    g.clear_out_edge_flag(b[0], 0, edge_flags::f_loop_edge);
    assert!(!g.arena[b[0]].is_loop_out(0));
    assert!(!g.arena[b[1]].is_loop_in(0));
}

// ---------------------------------------------------------------------------
// spanning tree (Tarjan)
// ---------------------------------------------------------------------------

#[test]
fn spanning_tree_labels_back_edge_on_simple_loop() {
    // entry(0) -> 1 -> 2 -> 1(back) ; 1 -> 3 (exit)
    let (mut g, root, b) = build_graph(4);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[1], b[2]);
    g.add_edge(b[2], b[1]); // back edge
    g.add_edge(b[1], b[3]);

    let mut preorder = Vec::new();
    let mut rootlist = Vec::new();
    g.find_spanning_tree(root, &mut preorder, &mut rootlist);

    // the 2 -> 1 edge must be labeled a back edge (and loop edge)
    // find block 2 in the (now reordered) graph and check its out edge to 1
    let two = b[2];
    let one = b[1];
    let slot = g.arena[two].get_out_index(one);
    assert!(slot >= 0, "2 must still have an out edge to 1");
    assert!(g.arena[two].is_back_edge_out(slot), "2->1 is a back edge");
    assert!(g.arena[two].is_loop_out(slot), "2->1 is also a loop edge");
}

// ---------------------------------------------------------------------------
// dominators (Cooper/Harvey/Kennedy)
// ---------------------------------------------------------------------------

/// Run spanning tree + forward dominators on a graph already wired with edges,
/// returning the immediate-dominator index of each original block.
fn run_dominators(g: &mut BlockGraph, root: BlockId, b: &[BlockId]) -> Vec<Option<int4>> {
    let mut rootlist = Vec::new();
    g.structure_loops(root, &mut rootlist);
    g.calc_forward_dominator(root, &rootlist);
    b.iter()
        .map(|&blk| g.arena[blk].get_immed_dom().map(|d| g.arena[d].get_index()))
        .collect()
}

#[test]
fn dominator_deep_joins_match_iterative_solver() {
    // Two chains with shared exits. Vary predecessor order, depth, and arity,
    // with an extra block above the split so the LCA isn't always the root.
    for seed in [0, 1, 7, 37] {
        let n = 160;
        let (mut g, root, b) = build_graph(3 * n + 2);
        g.set_start_block(root, b[0]);
        g.add_edge(b[0], b[1]);
        for i in 0..n {
            let left = 2 + i;
            let right = left + n;
            let exit = b[right + n];
            g.add_edge(b[left - 1], b[left]);
            g.add_edge(if i == 0 { b[1] } else { b[right - 1] }, b[right]);
            let other = if seed == 0 { right } else { 2 + n + i * seed % n };
            if i % 2 == 0 {
                g.add_edge(b[other], exit);
            }
            g.add_edge(b[left], exit);
            if i % 2 != 0 {
                g.add_edge(b[other], exit);
            }
            if seed != 0 && i % 3 == 0 {
                g.add_edge(b[2 + i / 2], exit);
            }
            if seed != 0 && i % 11 == 0 {
                g.add_edge(b[0], exit);
            }
        }
        let mut roots = Vec::new();
        g.structure_loops(root, &mut roots);
        g.calc_forward_dominator_iterative(root, &roots);
        let expected: Vec<_> = b.iter().map(|&id| g.arena[id].immed_dom).collect();
        for &id in &b {
            g.arena[id].immed_dom = Some(id);
        }
        assert!(kuna_dag_dominators::calculate(&mut g, root, &roots));
        for (&id, parent) in b.iter().zip(expected) {
            assert_eq!(g.arena[id].immed_dom, parent, "seed {seed}, block {id:?}");
        }

        assert!(!kuna_dag_dominators::calculate(&mut g, root, &[b[0], b[1]]));
        g.add_edge(b[n + 1], b[2]);
        assert!(!kuna_dag_dominators::calculate(&mut g, root, &roots));
        assert_eq!(g.arena[b[2]].immed_dom, Some(b[1]));
    }
}

#[test]
fn dominator_local_diamonds_skip_ancestor_table() {
    let (mut g, root, b) = build_graph(301);
    g.set_start_block(root, b[0]);
    for i in (0..300).step_by(3) {
        g.add_edge(b[i], b[i + 1]);
        g.add_edge(b[i], b[i + 2]);
        g.add_edge(b[i + 1], b[i + 3]);
        g.add_edge(b[i + 2], b[i + 3]);
    }
    let mut roots = Vec::new();
    g.structure_loops(root, &mut roots);
    assert!(!kuna_dag_dominators::calculate(&mut g, root, &roots));
    g.calc_forward_dominator(root, &roots);
    assert_eq!(g.arena[b[300]].immed_dom, Some(b[297]));
}

#[test]
fn dominator_straight_line() {
    // 0 -> 1 -> 2
    let (mut g, root, b) = build_graph(3);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[1], b[2]);
    let _ = run_dominators(&mut g, root, &b);
    // entry's idom is null; each other block's idom is its unique predecessor.
    assert_eq!(g.arena[b[0]].get_immed_dom(), None);
    assert_eq!(g.arena[b[1]].get_immed_dom(), Some(b[0]));
    assert_eq!(g.arena[b[2]].get_immed_dom(), Some(b[1]));
    // reverse-post-order: entry index 0, strictly increasing along flow.
    assert_eq!(g.arena[b[0]].get_index(), 0);
    assert!(g.arena[b[1]].get_index() < g.arena[b[2]].get_index());
}

#[test]
fn dominator_diamond() {
    // 0 -> 1, 0 -> 2, 1 -> 3, 2 -> 3.  idom(1)=idom(2)=0, idom(3)=0.
    let (mut g, root, b) = build_graph(4);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[0], b[2]);
    g.add_edge(b[1], b[3]);
    g.add_edge(b[2], b[3]);
    let _ = run_dominators(&mut g, root, &b);
    assert_eq!(g.arena[b[0]].get_immed_dom(), None);
    assert_eq!(g.arena[b[1]].get_immed_dom(), Some(b[0]));
    assert_eq!(g.arena[b[2]].get_immed_dom(), Some(b[0]));
    // the merge point is dominated by the split, not by either arm
    assert_eq!(g.arena[b[3]].get_immed_dom(), Some(b[0]));
    // and dominates() agrees: 0 dominates everything, 1 does not dominate 3
    assert!(g.dominates(b[0], Some(b[3])));
    assert!(!g.dominates(b[1], Some(b[3])));
}

#[test]
fn dominator_self_loop_and_exit() {
    // 0 -> 1 ; 1 -> 1 (self loop) ; 1 -> 2 (exit)
    let (mut g, root, b) = build_graph(3);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[1], b[1]);
    g.add_edge(b[1], b[2]);
    let _ = run_dominators(&mut g, root, &b);
    assert_eq!(g.arena[b[0]].get_immed_dom(), None);
    assert_eq!(g.arena[b[1]].get_immed_dom(), Some(b[0]));
    assert_eq!(g.arena[b[2]].get_immed_dom(), Some(b[1]));
    // the self edge is a back/loop edge
    let slot = g.arena[b[1]].get_out_index(b[1]);
    assert!(slot >= 0);
    assert!(g.arena[b[1]].is_loop_out(slot));
}

#[test]
fn dominates_memo_answers_as_dominates() {
    // Pseudo-random graphs: a spine 0 -> 1 -> ... with extra forward, back and
    // cross edges, so the dominator tree has chains, joins, loops and
    // irreducible parts, and only a few extra edges on the longest spines so
    // their chains outrun the plain walk.  One memo per dominator answers every
    // block, asked in two orders, the same as `dominates`.  A walk bounded by
    // `steps` answers the same or gives up, and always answers when the bound
    // is the number of blocks.
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = |m: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % m
    };
    let (mut kept, mut gave_up) = (false, false);
    for (n, extra) in [(2usize, 2usize), (5, 5), (9, 9), (17, 17), (40, 40), (64, 0), (90, 6)] {
        let (mut g, root, b) = build_graph(n);
        g.set_start_block(root, b[0]);
        for i in 0..n - 1 {
            g.add_edge(b[i], b[i + 1]);
        }
        for _ in 0..extra {
            let (from, to) = (next(n), next(n));
            if to != 0 && g.arena[b[from]].get_out_index(b[to]) < 0 {
                g.add_edge(b[from], b[to]);
            }
        }
        let _ = run_dominators(&mut g, root, &b);
        for &top in &b {
            let mut memo = DominatesMemo::new(top);
            for &sub in b.iter().chain(b.iter().rev()) {
                let want = g.dominates(top, Some(sub));
                assert_eq!(g.dominates_memo(&mut memo, Some(sub)), want);
                for steps in [0, 1, DOMINATES_SHORT_WALK] {
                    let got = g.dominates_within(top, Some(sub), steps);
                    assert!(got.is_none_or(|a| a == want));
                    gave_up |= got.is_none();
                }
                assert_eq!(g.dominates_within(top, Some(sub), n), Some(want));
            }
            assert!(!g.dominates_memo(&mut memo, None));
            assert_eq!(g.dominates_within(top, None, 0), Some(false));
            kept |= !memo.known.is_empty();
        }
    }
    assert!(kept && gave_up);
}

#[test]
fn dominator_irreducible_two_entry_loop() {
    // Classic irreducible graph: 0 -> 1, 0 -> 2, 1 -> 2, 2 -> 1.
    // The 1<->2 loop has two entries (from 0 directly to each), so it is
    // irreducible; findIrreducible must label an irreducible edge and the run
    // must still terminate with a valid dominator tree.
    let (mut g, root, b) = build_graph(3);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[0], b[2]);
    g.add_edge(b[1], b[2]);
    g.add_edge(b[2], b[1]);
    let _ = run_dominators(&mut g, root, &b);
    // 0 dominates all; 1 and 2 are each dominated directly by 0 (neither
    // dominates the other, since each can be entered from 0).
    assert_eq!(g.arena[b[0]].get_immed_dom(), None);
    assert_eq!(g.arena[b[1]].get_immed_dom(), Some(b[0]));
    assert_eq!(g.arena[b[2]].get_immed_dom(), Some(b[0]));
    // The graph is irreducible (the 1<->2 loop is entered both at its header
    // and at its body), so structureLoops must have labeled at least one
    // irreducible edge somewhere in the graph.
    let mut has_irr = false;
    for &blk in &b {
        for i in 0..g.arena[blk].size_out() {
            if g.arena[blk].is_irreducible_out(i) {
                has_irr = true;
            }
        }
    }
    assert!(has_irr, "an irreducible edge should be labeled");
}

#[test]
fn dom_tree_and_depth_diamond() {
    let (mut g, root, b) = build_graph(4);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[0], b[2]);
    g.add_edge(b[1], b[3]);
    g.add_edge(b[2], b[3]);
    let _ = run_dominators(&mut g, root, &b);

    // buildDomTree: child[index_of(0)] should contain 1, 2, and 3 (all
    // immediately dominated by entry).
    let child = g.build_dom_tree(root);
    let entry_idx = g.arena[b[0]].get_index() as usize;
    let mut kids: Vec<int4> =
        child[entry_idx].iter().map(|&c| g.arena[c].get_index()).collect();
    kids.sort_unstable();
    let mut expect: Vec<int4> =
        [b[1], b[2], b[3]].iter().map(|&c| g.arena[c].get_index()).collect();
    expect.sort_unstable();
    assert_eq!(kids, expect);

    // buildDomDepth: entry depth 1, its children depth 2, max depth 2.
    let (depth, max) = g.build_dom_depth(root);
    assert_eq!(max, 2);
    assert_eq!(depth[g.arena[b[0]].get_index() as usize], 1);
    assert_eq!(depth[g.arena[b[3]].get_index() as usize], 2);
}

#[test]
fn find_common_block_walks_dom_tree() {
    // diamond: common dominator of the two arms is the entry.
    let (mut g, root, b) = build_graph(4);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[0], b[2]);
    g.add_edge(b[1], b[3]);
    g.add_edge(b[2], b[3]);
    let _ = run_dominators(&mut g, root, &b);
    assert_eq!(g.find_common_block(b[1], b[2]), Some(b[0]));
    assert_eq!(g.find_common_block_set(&[b[1], b[2], b[3]]), b[0]);
    // marks must be cleared after the walk
    for &blk in &b {
        assert!(!g.arena[blk].is_mark());
    }
}

// ---------------------------------------------------------------------------
// basic block cover (getStart / getStop)
// ---------------------------------------------------------------------------

#[test]
fn basic_block_get_start_stop_from_cover() {
    let m = build_manager();
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    let bb = g.new_block_basic(root);
    let mut cover = RangeList::new();
    cover.insert_range(ram(&m), 0x1000, 0x100f);
    if let BlockKind::Basic(bd) = g.arena[bb].kind_mut() {
        bd.cover = cover;
    }
    let start = block_get_start(&g.arena, bb);
    let stop = block_get_stop(&g.arena, bb);
    assert_eq!(start, Address::new(ram(&m), 0x1000));
    assert_eq!(stop, Address::new(ram(&m), 0x100f));
    // a non-basic (graph) block yields invalid start
    assert!(block_get_start(&g.arena, root).is_invalid());
}

// ---------------------------------------------------------------------------
// type name <-> block_type
// ---------------------------------------------------------------------------

#[test]
fn type_name_roundtrip_for_decode_factory_types() {
    // Only plain/copy/graph round-trip through nameToType (per the C++ TODO).
    assert_eq!(name_to_type("graph"), BlockType::Graph);
    assert_eq!(name_to_type("copy"), BlockType::Copy);
    assert_eq!(name_to_type("plain"), BlockType::Plain);
    assert_eq!(name_to_type("anythingelse"), BlockType::Plain);
    assert_eq!(type_to_name(BlockType::If), "properif");
    assert_eq!(type_to_name(BlockType::Ls), "list");
    assert_eq!(type_to_name(BlockType::Basic), "basic");
}

// ---------------------------------------------------------------------------
// encode / decode round-trip (PackedEncode/PackedDecode)
// ---------------------------------------------------------------------------

#[test]
fn encode_decode_graph_roundtrip() {
    let m = build_manager();

    // Build a small graph: entry(0) -> 1, 0 -> 2, 1 -> 2.  Two of the three
    // blocks are plain, one is a copy (so altindex is exercised on encode).
    let mut g = BlockGraph::new();
    let top = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    let b0 = g.new_block(top);
    let b1 = g.new_block(top);
    let b2 = g.new_block(top);
    // assign indices (decode keys cross-references on index; encode writes them)
    g.arena[b0].set_index(0);
    g.arena[b1].set_index(1);
    g.arena[b2].set_index(2);
    g.add_edge(b0, b1);
    g.add_edge(b0, b2);
    g.add_edge(b1, b2);

    let mut buf = Vec::new();
    {
        let mut enc = PackedEncode::new(&mut buf);
        g.encode(top, &mut enc);
    }

    // Decode into a fresh graph.
    let mut g2 = BlockGraph::new();
    let top2 = g2.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    let mut dec = PackedDecode::new(&m);
    dec.ingest_stream(&buf).unwrap();
    g2.decode_top(top2, &mut dec).unwrap();

    // The decoded graph must mirror the original: 3 components, same indices,
    // and the same edge structure.
    assert_eq!(g2.arena[top2].get_size(), 3);
    // map decoded blocks by index
    let find = |g: &BlockGraph, idx: int4| -> BlockId {
        *g.arena[top2]
            .get_list()
            .iter()
            .find(|&&bl| g.arena[bl].get_index() == idx)
            .expect("decoded block by index")
    };
    let d0 = find(&g2, 0);
    let d1 = find(&g2, 1);
    let d2 = find(&g2, 2);
    // 0 -> 1 and 0 -> 2
    assert!(g2.arena[d0].get_out_index(d1) >= 0);
    assert!(g2.arena[d0].get_out_index(d2) >= 0);
    // 1 -> 2
    assert!(g2.arena[d1].get_out_index(d2) >= 0);
    // 2's in edges come from 0 and 1
    assert_eq!(g2.arena[d2].size_in(), 2);
    assert_edges_consistent(&g2, top2);
}

#[test]
fn block_edge_encode_decode_roundtrip() {
    let m = build_manager();
    // Two blocks with one edge; encode just the edge and decode it back through
    // a resolver populated with both block indices.
    let mut g = BlockGraph::new();
    let top = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    let a = g.new_block(top);
    let c = g.new_block(top);
    g.arena[a].set_index(7);
    g.arena[c].set_index(9);
    let edge = BlockEdge::new(c, 0, 3);

    let mut buf = Vec::new();
    {
        let mut enc = PackedEncode::new(&mut buf);
        edge.encode(&mut enc, &g.arena);
    }

    // Resolver mapping index 9 -> c (sorted + cached).
    let mut resolver = BlockMap::new();
    resolver.sortlist.push(a);
    resolver.sortlist.push(c);
    resolver.sort_list(&g.arena);

    let mut dec = PackedDecode::new(&m);
    dec.ingest_stream(&buf).unwrap();
    let mut decoded = BlockEdge::default();
    decoded.decode(&mut dec, &resolver).unwrap();
    assert_eq!(decoded.point, Some(c));
    assert_eq!(decoded.reverse_index, 3);
}

// ---------------------------------------------------------------------------
// VERIFIER adversarial tests (item: w10-structure-printbody / Round 1)
//
// Target the cross-arena `build_copy_from` (C++ `BlockGraph::buildCopy`) — the
// most fragile new construct in this item: a slotmap-arena-crossing copy whose
// edge `point` and `immed_dom` remap goes through an explicit BTreeMap instead
// of the C++ `bl->copymap` back-pointer.  The hunt-list flags this as
// iteration-order + erase/remap fragile.
// ---------------------------------------------------------------------------

/// build_copy_from must mirror EVERY source block as a `BlockCopy` whose `copy`
/// field is the *source* BlockId, in source-list order, and remap every edge
/// `point` to the corresponding *dst* BlockId (never leave a source id in a dst
/// edge).  A diamond exercises a join node with two in-edges.
#[test]
fn w10_build_copy_from_remaps_edges_cross_arena() {
    // Source graph: diamond  s0 -> s1, s0 -> s2, s1 -> s3, s2 -> s3.
    let (src, sroot, s) = build_graph(4);
    let mut src = src;
    src.add_edge(s[0], s[1]);
    src.add_edge(s[0], s[2]);
    src.add_edge(s[1], s[3]);
    src.add_edge(s[2], s[3]);
    // Give the source distinct indices + an immediate dominator chain so the
    // remap of `index`/`immed_dom` is observable.
    for (i, &bl) in s.iter().enumerate() {
        src.block_mut(bl).set_index(i as int4);
    }
    src.arena[s[1]].immed_dom = Some(s[0]);
    src.arena[s[2]].immed_dom = Some(s[0]);
    src.arena[s[3]].immed_dom = Some(s[0]);
    src.arena[s[0]].immed_dom = None;

    // Destination: empty graph (the `sblocks` analogue).
    let mut dst = BlockGraph::new();
    let droot = dst.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    dst.root = Some(droot);

    dst.build_copy_from(droot, &src, sroot);

    let dlist: Vec<BlockId> = dst.block(droot).get_list().to_vec();
    assert_eq!(dlist.len(), 4, "one dst BlockCopy per source block");

    // src id -> dst id, in list order (the copy field carries the source id).
    let mut src_to_dst = std::collections::BTreeMap::new();
    for (k, &d) in dlist.iter().enumerate() {
        assert_eq!(
            dst.block(d).get_type(),
            BlockType::Copy,
            "every seeded block is a BlockCopy"
        );
        let copied = dst.block(d).get_copy().expect("BlockCopy.copy set");
        assert_eq!(copied, s[k], "dst order mirrors source list order, copy=src id");
        assert_eq!(dst.block(d).get_index(), k as int4, "index copied verbatim");
        src_to_dst.insert(s[k], d);
    }

    // Every dst edge point is a DST id (cross-arena remap complete); no leaked
    // source ids.  Reconstruct topology and compare to the source.
    for (k, &d) in dlist.iter().enumerate() {
        let outs: Vec<BlockId> = (0..dst.block(d).size_out())
            .map(|i| dst.block(d).get_out(i))
            .collect();
        for &o in &outs {
            assert!(
                dlist.contains(&o),
                "dst out-edge must point into the dst arena (got a leaked id)"
            );
        }
        // Same out-degree as the source.
        assert_eq!(
            outs.len(),
            src.block(s[k]).size_out() as usize,
            "out-degree preserved"
        );
        // immed_dom remapped to the dst copy of s[0] (or None for the root).
        let idom = dst.block(d).get_immed_dom();
        if k == 0 {
            assert_eq!(idom, None, "root idom stays None");
        } else {
            assert_eq!(
                idom,
                Some(src_to_dst[&s[0]]),
                "immed_dom remapped cross-arena to the dst copy of the source idom"
            );
        }
    }

    // The join node (s3) keeps both in-edges, both pointing into dst.
    let djoin = src_to_dst[&s[3]];
    assert_eq!(dst.block(djoin).size_in(), 2, "join keeps 2 in-edges");
    let ins: Vec<BlockId> = (0..dst.block(djoin).size_in())
        .map(|i| dst.block(djoin).get_in(i))
        .collect();
    assert!(
        ins.contains(&src_to_dst[&s[1]]) && ins.contains(&src_to_dst[&s[2]]),
        "join in-edges remapped to the dst copies of s1 and s2"
    );

    // The dst edge mirror invariant must hold after the cross-arena remap.
    assert_edges_consistent(&dst, droot);
}

/// Boundary: build_copy_from on an empty source graph must produce an empty dst
/// (no panic on the empty BTreeMap / empty second pass).
#[test]
fn w10_build_copy_from_empty_source() {
    let src = BlockGraph::new();
    let mut src = src;
    let sroot = src.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    src.root = Some(sroot);

    let mut dst = BlockGraph::new();
    let droot = dst.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    dst.root = Some(droot);

    dst.build_copy_from(droot, &src, sroot);
    assert_eq!(dst.block(droot).get_list().len(), 0, "empty source -> empty dst");
}

// ---------------------------------------------------------------------------
// kuna_flatten_ifelse — the if-else-flattening print-tree splice
// (angr IfElseFlattener; p8_structure::kuna_ifelseflatten)
// ---------------------------------------------------------------------------

/// Insert a leaf and parent it under `graph`'s `list`.
fn push_leaf(g: &mut BlockGraph, parent: BlockId) -> BlockId {
    let id = g.arena.insert(FlowBlock::new_kind(BlockKind::Plain));
    g.arena[id].parent = Some(parent);
    g.arena[parent].list.push(id);
    id
}

/// Build a 3-component `BlockIf` `[cond, true, else]` parented under a
/// `BlockList` that also holds a trailing sibling, returning
/// `(graph, parent, if_id, else_clause, tail)`.  This is the exact print-tree
/// shape `ActionIfElseFlatten` edits.
fn build_ifelse_in_list() -> (BlockGraph, BlockId, BlockId, BlockId, BlockId) {
    let mut g = BlockGraph::new();
    let parent = g.arena.insert(FlowBlock::new_kind(BlockKind::Ls));
    g.root = Some(parent);

    // The 3-component BlockIf, parented under the list.
    let if_id = g.arena.insert(FlowBlock::new_kind(BlockKind::If { gototype: 0, gototarget: None }));
    g.arena[if_id].parent = Some(parent);
    g.arena[parent].list.push(if_id);

    let cond = push_leaf(&mut g, if_id);
    let true_clause = push_leaf(&mut g, if_id);
    let else_clause = push_leaf(&mut g, if_id);
    let _ = (cond, true_clause);

    // The trailing sibling after the if in the parent list.
    let tail = push_leaf(&mut g, parent);
    (g, parent, if_id, else_clause, tail)
}

#[test]
fn flatten_ifelse_drops_else_and_splices_sibling() {
    let (mut g, parent, if_id, else_clause, tail) = build_ifelse_in_list();
    assert_eq!(g.block(if_id).get_size(), 3, "starts as a 3-component if/else");
    assert_eq!(g.block(parent).get_size(), 2, "parent holds [if, tail]");

    let ok = g.kuna_flatten_ifelse(if_id);
    assert!(ok, "flatten should succeed for a 3-comp if/else under a list");

    // The `if` is now a 2-component if/then (cond + true-clause).
    assert_eq!(g.block(if_id).get_size(), 2, "if demoted to if/then");
    assert_eq!(g.block(if_id).get_type(), BlockType::If);

    // The else-clause is now the `if`'s immediate successor in the parent.
    assert_eq!(g.block(parent).get_size(), 3, "parent now holds [if, else, tail]");
    assert_eq!(g.block(parent).get_block(0), if_id);
    assert_eq!(g.block(parent).get_block(1), else_clause, "else spliced right after if");
    assert_eq!(g.block(parent).get_block(2), tail);
    assert_eq!(
        g.block(else_clause).get_parent(),
        Some(parent),
        "moved else is re-parented to the list"
    );
}

#[test]
fn flatten_ifelse_refuses_two_component_if() {
    // An if/then (2-component) is not flattenable — there is no else to drop.
    let mut g = BlockGraph::new();
    let parent = g.arena.insert(FlowBlock::new_kind(BlockKind::Ls));
    g.root = Some(parent);
    let if_id = g.arena.insert(FlowBlock::new_kind(BlockKind::If { gototype: 0, gototarget: None }));
    g.arena[if_id].parent = Some(parent);
    g.arena[parent].list.push(if_id);
    let _cond = push_leaf(&mut g, if_id);
    let _tc = push_leaf(&mut g, if_id);

    assert!(!g.kuna_flatten_ifelse(if_id), "2-component if is not flattenable");
    assert_eq!(g.block(if_id).get_size(), 2, "unchanged");
}

#[test]
fn flatten_ifelse_refuses_non_list_parent() {
    // A BlockIf whose parent is itself a BlockIf (a clause, not a list) cannot
    // host a spliced sibling, so the splice is refused (honest-partial).
    let mut g = BlockGraph::new();
    let outer = g.arena.insert(FlowBlock::new_kind(BlockKind::If { gototype: 0, gototarget: None }));
    g.root = Some(outer);
    let inner = g.arena.insert(FlowBlock::new_kind(BlockKind::If { gototype: 0, gototarget: None }));
    g.arena[inner].parent = Some(outer);
    g.arena[outer].list.push(inner);
    let _c = push_leaf(&mut g, inner);
    let _t = push_leaf(&mut g, inner);
    let _e = push_leaf(&mut g, inner);

    assert!(!g.kuna_flatten_ifelse(inner), "non-list parent cannot host the sibling");
    assert_eq!(g.block(inner).get_size(), 3, "unchanged");
}

// ---------------------------------------------------------------------------
// goto labels — mark_unstructured and the carrier census the goto-reduction
// passes clear labels against (p8_structure::kuna_gotolabel)
// ---------------------------------------------------------------------------

fn case_order(block: BlockId, gototype: uint4) -> CaseOrder {
    CaseOrder {
        block,
        basicblock: None,
        label: 0,
        depth: 0,
        chain: -1,
        outindex: 0,
        gototype,
        isexit: false,
        isdefault: false,
    }
}

/// A switch arm whose edge stayed unstructured prints its own `goto`, so its
/// target still needs a label.
#[test]
fn switch_case_goto_is_a_label_reference() {
    use crate::p8_structure::kuna_gotolabel::referenced_goto_targets;
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    g.root = Some(root);
    let target = g.new_block(root);
    let structured = g.new_block(root);
    let sw = g.arena.insert(FlowBlock::new_kind(BlockKind::Switch {
        caseblocks: vec![
            case_order(target, block_flags::f_goto_goto),
            case_order(structured, 0),
        ],
        jt_index: 0,
    }));
    g.add_block(root, sw);

    let refs = referenced_goto_targets(&g, root);
    assert!(refs.contains(&target), "an unstructured case arm references its target");
    assert!(!refs.contains(&structured), "a structured case arm prints its body, not a goto");
}

/// A `BlockMultiGoto`'s virtual edges are label references too.
#[test]
fn multigoto_edge_is_a_label_reference() {
    use crate::p8_structure::kuna_gotolabel::referenced_goto_targets;
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    g.root = Some(root);
    let target = g.new_block(root);
    let mg = g.arena.insert(FlowBlock::new_kind(BlockKind::MultiGoto {
        gotoedges: vec![target],
        defaultswitch: false,
    }));
    g.add_block(root, mg);

    assert!(referenced_goto_targets(&g, root).contains(&target));
}

/// `mark_unstructured` labels a `BlockGoto`'s target even when the target is the
/// next block in flow (`goto_prints() == false`): `emit_block_goto` prints that
/// goto all the same, and a printed goto without its label is not C.
#[test]
fn goto_to_the_next_block_still_gets_its_label() {
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    g.root = Some(root);

    let target = g.arena.insert(FlowBlock::new_kind(BlockKind::Copy { copy: None }));
    let gt = g.arena.insert(FlowBlock::new_kind(BlockKind::Goto {
        gototarget: Some(target),
        gototype: block_flags::f_goto_goto,
    }));
    g.add_block(root, gt);
    let body = g.arena.insert(FlowBlock::new_kind(BlockKind::Copy { copy: None }));
    g.add_block(gt, body);
    g.add_block(root, target);

    assert!(!g.goto_prints(gt), "the goto's target is the next block in flow");
    g.mark_unstructured(root);
    assert!(
        g.block(target).is_unstructured_target(),
        "an emitted goto's target always carries its label"
    );
}

/// A suffix hoist that shrinks an `if` arm to one component unwraps the arm and
/// frees the dropped else-arm copy.  A `goto` naming the arm then names its sole
/// component, which starts at the same leaf, and a `break` naming the dropped copy
/// names the kept one: no carrier is left holding a freed block.
#[test]
fn ite_suffix_hoist_leaves_no_branch_on_a_freed_block() {
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Ls));
    g.root = Some(root);
    let leaf = |g: &mut BlockGraph, parent: BlockId| {
        let id = g.arena.insert(FlowBlock::new_kind(BlockKind::Copy { copy: None }));
        g.add_block(parent, id);
        id
    };
    let ite = g.arena.insert(FlowBlock::new_kind(BlockKind::If { gototype: 0, gototarget: None }));
    g.add_block(root, ite);
    leaf(&mut g, ite);
    let tclause = g.arena.insert(FlowBlock::new_kind(BlockKind::Ls));
    g.add_block(ite, tclause);
    let eclause = g.arena.insert(FlowBlock::new_kind(BlockKind::Ls));
    g.add_block(ite, eclause);
    let body = leaf(&mut g, tclause);
    let kept = leaf(&mut g, tclause);
    let jump = g.arena.insert(FlowBlock::new_kind(BlockKind::If {
        gototype: block_flags::f_goto_goto,
        gototarget: Some(tclause),
    }));
    g.add_block(eclause, jump);
    leaf(&mut g, jump);
    let dropped = leaf(&mut g, eclause);
    let brk = g.arena.insert(FlowBlock::new_kind(BlockKind::Goto {
        gototarget: Some(dropped),
        gototype: block_flags::f_break_goto,
    }));
    g.add_block(root, brk);
    let front_before = g.get_front_leaf(tclause);

    assert!(g.kuna_hoist_ite_suffix(ite, &[kept], &[dropped]));
    assert!(!g.arena.contains_key(tclause) && !g.arena.contains_key(dropped));
    assert_eq!(g.block(ite).get_block(1), body);
    assert_eq!(g.block(jump).get_if_goto_target(), Some(body));
    assert_eq!(g.get_front_leaf(body), front_before);
    assert_eq!(g.block(brk).get_goto_target(), Some(kept));
    assert_eq!(g.block(root).get_list(), &[ite, kept, brk]);
}
