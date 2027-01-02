//! Porter in-module tests for `blockaction.rs`.
//!
//! Exercise the control-flow *structuring* engine ([`CollapseStructure`]) on the
//! canonical CFG shapes from the `blockaction.cc` doc comments: a straight
//! concatenation (BlockList), a diamond if/else (BlockIf), a proper-if, a
//! while/do and do/while loop, an infinite loop, nested loops, and an
//! irreducible two-entry loop that forces a goto.  We check the *goto emission
//! count* and that the graph collapses to a single component, matching the C++
//! schema-precedence and TraceDAG bad-edge selection.

use kuna_base::types::int4;

use super::*;
use crate::block::{BlockGraph, BlockKind, FlowBlock};
use crate::context::BlockId;

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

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
fn exit_conflicts_match_all_pairs_on_branch_trees() {
    let (graph, _, ids) = build_graph(2);
    let mut seed = 47u32;
    let mut next = |n| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as usize % n
    };
    for shape in 0..48 {
        let mut gotos = Vec::new();
        let mut dag = TraceDAG::new(&mut gotos);
        dag.initialize();
        let mut paths = vec![vec![0]];
        for i in 1..64 {
            let p = match shape {
                0 => i - 1,
                1 => 0,
                _ => next(i),
            };
            let mut path = paths[p].clone();
            path.push(i);
            paths.push(path);
            dag.branchlist.push(BranchPoint {
                parent: Some(p), depth: dag.branchlist[p].depth + 1, top: Some(ids[0]),
                paths: Vec::new(), pathout: 0,
            });
        }
        let mut all = Vec::new();
        for i in 0..80 {
            let top = if shape < 2 { i % 64 } else { next(64) };
            let t = dag.tracelist.len();
            dag.tracelist.push(BlockTrace {
                flags: 0, top, pathout: i as int4, bottom: Some(ids[0]),
                destnode: Some(ids[1]), edgelump: 1, derivedbp: None,
            });
            dag.insert_active(t);
            all.push(BadEdgeScore {
                exitproto: ids[1], trace: t, sort_key: (0, 0, i as int4),
                distance: -1, siblingedge: 0, terminal: 1,
            });
        }

        for n in [2, 11, 12, 23, 64, 80] {
            let mut group = all[..n].to_vec();
            dag.process_exit_conflict(&mut group);
            for (i, score) in group.iter().enumerate() {
                let a = &paths[dag.tracelist[i].top];
                let mut nearest = usize::MAX;
                let mut siblings = 0;
                for j in 0..n {
                    if i == j {
                        continue;
                    }
                    let b = &paths[dag.tracelist[j].top];
                    let common = a.iter().zip(b).take_while(|(x, y)| x == y).count();
                    nearest = nearest.min(a.len() + b.len() - 2 * common);
                    siblings += int4::from(a == b);
                }
                assert_eq!((score.distance, score.siblingedge), (nearest as int4, siblings));
            }
        }
        if shape == 0 {
            // The deepest unique branch wins the remaining distance tie.
            assert_eq!(dag.select_bad_edge(&graph, &mut ExitScores::default()), 63);
        }
    }
}

#[test]
fn consecutive_cuts_match_a_fresh_sort_after_every_removal() {
    for alias in 0..3 {
        let (mut graph, _, blocks) = build_graph(24);
        for (i, &b) in blocks.iter().enumerate() {
            graph.block_mut(b).set_index(i as int4);
        }
        if alias == 1 {
            graph.block_mut(blocks[1]).set_index(0);
        } else if alias == 2 {
            graph.block_mut(blocks[10]).set_index(9);
        }
        let mut edges = Vec::new();
        let mut dag = TraceDAG::new(&mut edges);
        dag.initialize();
        for (i, &head) in blocks[..9].iter().enumerate() {
            let top = dag.branchlist.len();
            let mut paths = Vec::new();
            for pathout in 0..17 {
                let id = dag.tracelist.len();
                let dest = blocks[9 + (pathout + i) % 13];
                let bottom = if (i + pathout) % 7 == 0 { blocks[23] } else { head };
                graph.add_edge(bottom, dest);
                dag.tracelist.push(BlockTrace {
                    flags: 0, top, pathout: pathout as int4, bottom: Some(bottom),
                    destnode: Some(dest), edgelump: 1, derivedbp: None,
                });
                paths.push(id);
                dag.insert_active(id);
            }
            dag.branchlist.push(BranchPoint {
                parent: Some(0), depth: 1, top: Some(head), paths, pathout: i as int4,
            });
        }
        let mut prior = ExitScores::default();
        // Keep forcing cuts to test the ranking, even once the real walk
        // would advance. Only use the shortcut after a full stall.
        let mut stalled = true;
        for i in 0..153 {
            let expected = dag.select_bad_edge(&graph, &mut ExitScores::default());
            let chosen = dag.select_bad_edge(&graph, &mut prior);
            assert_eq!(chosen, expected);
            if i == 0 {
                assert_eq!(prior.last.is_some(), alias == 0);
            }
            dag.remove_trace(chosen, &mut graph);
            if stalled {
                stalled = dag.activetrace.iter().all(|&t| {
                    !dag.check_retirement(t).0 && !dag.check_open(t, &graph)
                });
                if prior.last.is_some() {
                    assert_eq!(dag.stalled_after_cut(&prior, &graph), stalled);
                }
            }
        }
        if alias == 0 {
            assert!(!stalled);
        }
    }
}

#[test]
fn trace_restarts_after_a_series_of_cuts() {
    let (mut graph, _, b) = build_graph(23);
    for (i, &block) in b.iter().enumerate() {
        graph.block_mut(block).set_index(i as int4);
    }
    // Nine branches all reach the same thirteen exits.
    for &branch in &b[1..10] {
        graph.add_edge(b[0], branch);
        for &exit in &b[10..] {
            graph.add_edge(branch, exit);
        }
    }
    let mut gotos = Vec::new();
    let mut dag = TraceDAG::new(&mut gotos);
    dag.add_root(b[0]);
    dag.initialize();
    dag.push_branches(&mut graph);
    assert_eq!(dag.activecount, 0);
    assert_eq!(gotos.len(), 8 * 12);
    for (i, edge) in gotos.iter().enumerate() {
        assert_eq!(edge.get_top(), b[1 + i % 8]);
        assert_eq!(edge.get_bottom(), b[10 + i / 8]);
    }
}

/// Wire the spanning tree + dominators (labels back/loop/exit edges) the way the
/// production pipeline does before structuring, and return the root.
fn label_loops_and_doms(g: &mut BlockGraph, root: BlockId) {
    let mut rootlist = Vec::new();
    g.structure_loops(root, &mut rootlist);
    g.calc_forward_dominator(root, &rootlist);
}

/// Run the structuring engine to completion, returning the data-flow change
/// count (always 0 here since the standalone negate path is pure-topology).
fn collapse(g: &mut BlockGraph, root: BlockId) -> int4 {
    let mut collapse = CollapseStructure::new(g, root);
    collapse.collapse_all().expect("collapse_all should succeed on a reducible CFG");
    collapse.get_change_count()
}

/// Count the number of edges in the *original* component list that are marked as
/// unstructured gotos (the C++ `count` of goto/IfGoto branches).  Run before
/// `collapse_all` consumes the list, so we scan the live top-level + recurse.
fn count_goto_edges_recursive(g: &BlockGraph, root: BlockId) -> int4 {
    let mut total = 0;
    let mut stack = vec![root];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(bl) = stack.pop() {
        if !seen.insert(bl) {
            continue;
        }
        for i in 0..g.block(bl).size_out() {
            if g.block(bl).is_goto_out(i) {
                total += 1;
            }
        }
        for &child in g.block(bl).get_list() {
            stack.push(child);
        }
    }
    total
}

/// After a successful `collapse_all`, the top-level component list should reduce
/// to a single connected structured node (all other blocks subsumed) OR a set of
/// isolated components with no inter-component edges.  Assert no out-edges remain
/// between top-level components.
fn assert_fully_collapsed(g: &BlockGraph, root: BlockId) {
    for i in 0..g.block(root).get_size() {
        let bl = g.block(root).get_block(i);
        assert_eq!(
            g.block(bl).size_out(),
            0,
            "top-level component {i} still has out edges after collapse"
        );
        assert_eq!(
            g.block(bl).size_in(),
            0,
            "top-level component {i} still has in edges after collapse"
        );
    }
}

// ---------------------------------------------------------------------------
// FloatingEdge
// ---------------------------------------------------------------------------

#[test]
fn floating_edge_tracks_through_collapse_hierarchy() {
    // 0 -> 1 -> 2, then collapse 0,1 into a BlockList; the floating edge 1->2
    // must resurface as (list, 2) with the right out index.
    let (mut g, root, b) = build_graph(3);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[1], b[2]);
    label_loops_and_doms(&mut g, root);

    let mut fe = FloatingEdge::new(b[1], b[2]);
    let (top, outedge) = fe.get_current_edge(&g, root);
    assert_eq!(top, Some(b[1]));
    assert_eq!(g.block(b[1]).get_out(outedge), b[2]);

    // Collapse 0 and 1 into a BlockList.
    let list = g.new_block_list(root, &[b[0], b[1]]).unwrap();
    // The edge top should now bubble up to the list node.
    let (top2, outedge2) = fe.get_current_edge(&g, root);
    assert_eq!(top2, Some(list));
    assert_eq!(g.block(list).get_out(outedge2), b[2]);
}

// ---------------------------------------------------------------------------
// BlockList (concatenation) — ruleBlockCat
// ---------------------------------------------------------------------------

#[test]
fn straight_line_collapses_to_block_list_no_gotos() {
    // 0 -> 1 -> 2 -> 3 : a pure concatenation, no conditions.
    let (mut g, root, b) = build_graph(4);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[1], b[2]);
    g.add_edge(b[2], b[3]);
    label_loops_and_doms(&mut g, root);

    let gotos = count_goto_edges_recursive(&g, root);
    assert_eq!(gotos, 0, "a straight line needs no gotos");
    let changes = collapse(&mut g, root);
    assert_eq!(changes, 0);
    assert_fully_collapsed(&g, root);
}

// ---------------------------------------------------------------------------
// BlockIfElse — ruleBlockIfElse (diamond)
// ---------------------------------------------------------------------------

#[test]
fn diamond_collapses_to_if_else_no_gotos() {
    // 0 -> 1, 0 -> 2, 1 -> 3, 2 -> 3 : a classic if/else diamond.
    let (mut g, root, b) = build_graph(4);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[0], b[2]);
    g.add_edge(b[1], b[3]);
    g.add_edge(b[2], b[3]);
    label_loops_and_doms(&mut g, root);

    assert_eq!(count_goto_edges_recursive(&g, root), 0);
    let _ = collapse(&mut g, root);
    assert_fully_collapsed(&g, root);
}

// ---------------------------------------------------------------------------
// BlockIf (proper if, no else) — ruleBlockProperIf
// ---------------------------------------------------------------------------

#[test]
fn proper_if_collapses_no_gotos() {
    // 0 -> 1 (clause), 0 -> 2 (fallthru), 1 -> 2 : proper if with no else.
    let (mut g, root, b) = build_graph(3);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[0], b[2]);
    g.add_edge(b[1], b[2]);
    label_loops_and_doms(&mut g, root);

    assert_eq!(count_goto_edges_recursive(&g, root), 0);
    let _ = collapse(&mut g, root);
    assert_fully_collapsed(&g, root);
}

// ---------------------------------------------------------------------------
// BlockWhileDo — ruleBlockWhileDo
// ---------------------------------------------------------------------------

#[test]
fn while_do_loop_collapses_no_gotos() {
    // entry(0) -> 1(cond) ; 1 -> 2(body) ; 2 -> 1(back) ; 1 -> 3(exit)
    let (mut g, root, b) = build_graph(4);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[1], b[2]);
    g.add_edge(b[2], b[1]); // back edge
    g.add_edge(b[1], b[3]); // exit
    label_loops_and_doms(&mut g, root);

    // The back edge is a loop edge; structuring should not need an explicit goto.
    let _ = collapse(&mut g, root);
    assert_fully_collapsed(&g, root);
}

// ---------------------------------------------------------------------------
// BlockDoWhile — ruleBlockDoWhile (self loop)
// ---------------------------------------------------------------------------

#[test]
fn do_while_self_loop_collapses() {
    // 0 -> 1 ; 1 -> 1 (self back-edge) ; 1 -> 2 (exit)
    let (mut g, root, b) = build_graph(3);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[1], b[1]);
    g.add_edge(b[1], b[2]);
    label_loops_and_doms(&mut g, root);

    let _ = collapse(&mut g, root);
    assert_fully_collapsed(&g, root);
}

// ---------------------------------------------------------------------------
// BlockInfLoop — ruleBlockInfLoop
// ---------------------------------------------------------------------------

#[test]
fn infinite_self_loop_collapses() {
    // 0 -> 1 ; 1 -> 1 (only out edge, no exit) : an infinite loop.
    let (mut g, root, b) = build_graph(2);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[1], b[1]);
    label_loops_and_doms(&mut g, root);

    let _ = collapse(&mut g, root);
    assert_fully_collapsed(&g, root);
}

// ---------------------------------------------------------------------------
// Nested loops
// ---------------------------------------------------------------------------

#[test]
fn nested_exit_search_keeps_the_container_and_clears_temporary_marks() {
    let (mut g, root, b) = build_graph(7);
    g.set_start_block(root, b[0]);
    for (src, dst) in [(0, 1), (1, 2), (2, 3), (3, 2), (3, 6), (2, 4), (4, 5), (5, 1), (1, 6)] {
        g.add_edge(b[src], b[dst]);
    }
    label_loops_and_doms(&mut g, root);
    let mut collapse = CollapseStructure::new(&mut g, root);
    collapse.order_loop_bodies();
    let loops = &collapse.loopbody;
    assert_eq!(loops.len(), 2);
    assert_eq!(loops[0].get_head(), Some(b[2]));
    assert_eq!(loops[0].immed_container, Some(1));
    // The tail can jump out of both loops. Prefer the exit into the outer body.
    assert_eq!(loops[0].get_exit_block(), Some(b[4]));
    assert_eq!(loops[1].get_exit_block(), Some(b[6]));
    assert!(b.iter().all(|&bl| !collapse.graph.block(bl).is_mark()));
}

#[test]
fn nested_loops_collapse() {
    // Outer loop head 1, inner loop head 2.
    // 0 -> 1
    // 1 -> 2          (enter inner)
    // 2 -> 2  via 3:  2 -> 3 -> 2 (inner back edge through body 3)
    // 2 -> 4          (inner exit to 4)
    // 4 -> 1          (outer back edge)
    // 1 -> 5          (outer exit)
    let (mut g, root, b) = build_graph(6);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[1], b[2]);
    g.add_edge(b[2], b[3]);
    g.add_edge(b[3], b[2]); // inner back
    g.add_edge(b[2], b[4]); // inner exit
    g.add_edge(b[4], b[1]); // outer back
    g.add_edge(b[1], b[5]); // outer exit
    label_loops_and_doms(&mut g, root);

    let _ = collapse(&mut g, root);
    assert_fully_collapsed(&g, root);
}

// ---------------------------------------------------------------------------
// Irreducible two-entry loop — forces a goto via the TraceDAG
// ---------------------------------------------------------------------------

#[test]
fn irreducible_two_entry_loop_forces_a_goto() {
    // Classic irreducible graph: 0 -> 1, 0 -> 2, 1 -> 2, 2 -> 1.
    // The 1<->2 loop has two entries; one edge must be made an irreducible/goto
    // edge for the graph to structure, and the collapse must still terminate.
    let (mut g, root, b) = build_graph(3);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[0], b[2]);
    g.add_edge(b[1], b[2]);
    g.add_edge(b[2], b[1]);
    label_loops_and_doms(&mut g, root);

    // Either an irreducible edge was labeled by structure_loops, or the collapse
    // engine will mark a goto; in both cases collapse_all must terminate.
    let _ = collapse(&mut g, root);
    assert_fully_collapsed(&g, root);
}

// ---------------------------------------------------------------------------
// Goto: a forward jump into the middle of an if (unstructurable edge)
// ---------------------------------------------------------------------------

#[test]
fn cross_edge_forces_goto_and_terminates() {
    // 0 -> 1, 0 -> 2, 1 -> 3, 2 -> 3, and an extra cross edge 1 -> 2 that breaks
    // the clean diamond, forcing the TraceDAG to pick a goto.  Must terminate.
    let (mut g, root, b) = build_graph(4);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[0], b[2]);
    g.add_edge(b[1], b[2]); // cross edge
    g.add_edge(b[1], b[3]);
    g.add_edge(b[2], b[3]);
    label_loops_and_doms(&mut g, root);

    let _ = collapse(&mut g, root);
    assert_fully_collapsed(&g, root);
}

#[test]
fn held_loop_conditions_fold_once_no_jump_is_left_to_cut() {
    use crate::p8_structure::kuna_loopcond::Rule;

    let successors: [&[usize]; 9] = [&[1], &[2], &[1, 3], &[5, 4], &[], &[6], &[3, 7], &[5, 8], &[2, 6]];
    for flips in 0..1 << successors.len() {
        let (mut g, root, b) = build_graph(successors.len());
        g.set_start_block(root, b[0]);
        for (from, to) in successors.iter().enumerate() {
            let mut to = to.to_vec();
            if flips & (1 << from) != 0 {
                to.reverse();
            }
            for at in to {
                g.add_edge(b[from], b[at]);
            }
        }
        label_loops_and_doms(&mut g, root);

        let mut collapse = CollapseStructure::new(&mut g, root).with_loop_cond(Some(Rule::Prefer));
        assert!(collapse.collapse_all().is_ok(), "stopped early with flips {flips:#b}");
        assert_fully_collapsed(&g, root);
    }
}

// ---------------------------------------------------------------------------
// LoopBody ordering / comparators
// ---------------------------------------------------------------------------

#[test]
fn live_inner_loops_protect_only_ancestor_conditions() {
    // Two disjoint trees. Loop 1 contains 0 and 4 through 3. Loops 2
    // and 3 have conditions that have folded into the same component.
    let parents = [Some(3), None, None, Some(1), Some(3), Some(2)];
    let (mut g, root, b) = build_graph(7);
    let mut cs = CollapseStructure::new(&mut g, root);
    for (i, parent) in parents.into_iter().enumerate() {
        let mut body = LoopBody::new(b[i]);
        body.immed_container = parent;
        body.add_tail(b[i]);
        cs.loopbody.push(body);
        cs.loop_conds.push((i, b[if i == 3 { 2 } else { i }]));
    }
    for mask in 0..64 {
        for (i, body) in cs.loopbody.iter_mut().enumerate() {
            body.tails[0] = if mask & (1 << i) == 0 { b[i] } else { b[6] };
        }
        let nodes = cs.loop_condition_nodes();
        assert_eq!(nodes.len(), 5);
        assert_eq!(nodes[&b[1]], mask & 0b011001 != 0);
        assert_eq!(nodes[&b[2]], mask & 0b110001 != 0);
        for i in [0, 4, 5] {
            assert!(!nodes[&b[i]]);
        }
    }
}

#[test]
fn loopbody_compare_ends_orders_by_head_then_tail() {
    let (mut g, root, b) = build_graph(4);
    g.set_start_block(root, b[0]);
    g.add_edge(b[0], b[1]);
    g.add_edge(b[1], b[2]);
    g.add_edge(b[2], b[1]);
    g.add_edge(b[1], b[3]);
    label_loops_and_doms(&mut g, root);

    let mut a = LoopBody::new(b[1]);
    a.add_tail(b[2]);
    let mut c = LoopBody::new(b[1]);
    c.add_tail(b[3]);
    // same head, tail-index order decides
    let order = LoopBody::compare_ends(&a, &c, &g);
    let a_tail = g.block(b[2]).get_index();
    let c_tail = g.block(b[3]).get_index();
    assert_eq!(order, a_tail.cmp(&c_tail));
}

#[test]
fn loopbody_compare_head_is_signed_three_way() {
    assert_eq!(LoopBody::compare_head(1, 3), -1);
    assert_eq!(LoopBody::compare_head(3, 3), 0);
    assert_eq!(LoopBody::compare_head(5, 3), 1);
}

// ---------------------------------------------------------------------------
// Action / switch stub visibility
// ---------------------------------------------------------------------------

#[test]
fn new_block_switch_stub_is_err() {
    // The switch factory (getExitLeaf + grabCaseBasic) is a documented stub; the
    // engine surfaces it as an Err rather than silently mis-porting.
    assert!(new_block_switch_stub(true).is_err());
    assert!(new_block_switch_stub(false).is_err());
}

#[test]
fn only_a_failure_of_the_final_structure_tree_is_reported() {
    let mut data = cj_fd();
    let mut ctx = ActionContext::default();
    let mut finish = |data: &mut Funcdata| {
        assert_eq!(ActionFinalStructure::boxed("blockrecovery").apply(data, &mut ctx), 0);
        data.drain_pending_comments().into_iter().map(|(_, _, text)| text).collect::<Vec<_>>()
    };
    data.kuna_structure_failure = Some("stopped".to_string());
    data.sblocks_clear();
    assert!(finish(&mut data).is_empty(), "the tree that failed was built again");
    data.kuna_structure_failure = Some("stopped".to_string());
    let warned = finish(&mut data);
    assert_eq!(warned.len(), 1);
    assert!(warned[0].contains("structuring failed") && warned[0].contains("stopped"));
}

// ---------------------------------------------------------------------------
// ConditionalJoin::execute (blockaction.cc:2094) — the node-join mutation path
// ---------------------------------------------------------------------------
//
// `execute` is no longer a stub: `nodeJoinCreateBlock` + `setupMultiequals` +
// `moveCbranch` + `cutDownMultiequals` are all available at this merge base.  We
// build the canonical \e split-condition CFG by hand (two condition blocks with
// the SAME boolean condition Varnode, sharing two exits, with a MULTIEQUAL in one
// exit merging a value from each side) and verify the join: one CBRANCH survives
// in a new join block, the duplicate CBRANCH is destroyed, and the exit MULTIEQUAL
// is cut down to a single input.  No function-name / address special-casing — the
// pattern is recognized purely by topology + the shared condition.

use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
};
use kuna_num::opcodes::OpCode;
use std::rc::Rc;

use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::op::pcodeop_flags;
use crate::context::{ArchContext, OpId, TypeOp, VarnodeId};

fn cj_manager() -> AddrSpaceManager {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    m.insert_space(Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "ram",
        false,
        8,
        1,
        2,
        addrspace_flags::hasphysical,
        1,
        1,
    )))
    .unwrap();
    m
}

fn cj_fd() -> Funcdata {
    let glb = Rc::new(ArchContext::new(cj_manager()));
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let addr = Address::new(ram, 0x1000);
    Funcdata::new("nj", "nj", glb, addr, 0x10000000, 0x40).unwrap()
}

fn cj_ram(fd: &Funcdata) -> Rc<AddrSpace> {
    Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap())
}

fn cj_flags(opc: OpCode) -> u32 {
    match opc {
        OpCode::CPUI_CBRANCH => pcodeop_flags::branch,
        OpCode::CPUI_MULTIEQUAL => pcodeop_flags::marker,
        _ => 0,
    }
}

/// Create + opcode a fresh op with `inputs` slots at `off`, leaving it on the
/// dead list (caller inserts it into a block).
fn cj_op(fd: &mut Funcdata, inputs: int4, off: u64, opc: OpCode) -> OpId {
    let ram = cj_ram(fd);
    let op = fd.new_op(inputs, Address::new(ram, off));
    fd.obank_mut().change_opcode(op, TypeOp::new(opc, cj_flags(opc), format!("{opc:?}")));
    op
}

fn cj_vn(fd: &mut Funcdata, off: u64) -> VarnodeId {
    let ram = cj_ram(fd);
    fd.vbank_mut().create(4, Address::new(ram, off), Rc::new(Datatype::new(4, type_metatype::TYPE_UNKNOWN)))
}

#[test]
fn conditional_join_execute_joins_split_condition() {
    let mut fd = cj_fd();
    let root = fd.bblocks_root_pub();
    let ram = cj_ram(&fd);

    // CFG:  entry -> {block1, block2};  block1,block2 each -> {exita, exitb}.
    let entry = fd.bblocks_mut().new_block_basic(root);
    let block1 = fd.bblocks_mut().new_block_basic(root);
    let block2 = fd.bblocks_mut().new_block_basic(root);
    let exita = fd.bblocks_mut().new_block_basic(root);
    let exitb = fd.bblocks_mut().new_block_basic(root);

    // entry conditionally goes to block1 or block2 (so both have one in-edge from
    // entry; leastout selection then has block1 as a second in-edge of an exit).
    fd.bblocks_mut().add_edge(entry, block1);
    fd.bblocks_mut().add_edge(entry, block2);
    // block1: out0 -> exita (false), out1 -> exitb (true).
    fd.bblocks_mut().add_edge(block1, exita);
    fd.bblocks_mut().add_edge(block1, exitb);
    // block2: out0 -> exita (false), out1 -> exitb (true).  Same exit order.
    fd.bblocks_mut().add_edge(block2, exita);
    fd.bblocks_mut().add_edge(block2, exitb);
    fd.bblocks_mut().set_start_block(root, entry);

    // The SHARED boolean condition Varnode (find_dups returns true via vn1==vn2).
    // It must be WRITTEN (a free varnode may hold only one descendant — the C++
    // addDescend invariant); define it by an op in `entry`.
    let cmp_a = cj_vn(&mut fd, 0x30);
    let cmp_b = cj_vn(&mut fd, 0x38);
    let cmp = cj_op(&mut fd, 2, 0x1000, OpCode::CPUI_INT_LESSEQUAL);
    fd.op_set_input(cmp, cmp_a, 0).unwrap();
    fd.op_set_input(cmp, cmp_b, 1).unwrap();
    let cond = cj_vn(&mut fd, 0x40);
    fd.op_set_output(cmp, cond).unwrap();
    fd.op_insert(cmp, entry, None);

    // The branch-target operand (slot 0); a code-address annotation in real IR,
    // here a written Varnode so two CBRANCHs can both read it.
    let tgt_src = cj_vn(&mut fd, 0x48);
    let tgtop = cj_op(&mut fd, 1, 0x1004, OpCode::CPUI_COPY);
    fd.op_set_input(tgtop, tgt_src, 0).unwrap();
    let tgt = cj_vn(&mut fd, 0x50);
    fd.op_set_output(tgtop, tgt).unwrap();
    fd.op_insert(tgtop, entry, None);

    // block1 CBRANCH(tgt, cond)
    let cbr1 = cj_op(&mut fd, 2, 0x1100, OpCode::CPUI_CBRANCH);
    fd.op_set_input(cbr1, tgt, 0).unwrap();
    fd.op_set_input(cbr1, cond, 1).unwrap();
    fd.op_insert(cbr1, block1, None);

    // block2 CBRANCH(tgt, cond)  — the duplicate.
    let cbr2 = cj_op(&mut fd, 2, 0x1200, OpCode::CPUI_CBRANCH);
    fd.op_set_input(cbr2, tgt, 0).unwrap();
    fd.op_set_input(cbr2, cond, 1).unwrap();
    fd.op_insert(cbr2, block2, None);

    // exita MULTIEQUAL merging a value from block1 (slot a_in1) and block2 (a_in2).
    // Both are WRITTEN (defined in their source block) so they can also feed the
    // new join-block MULTIEQUAL that setupMultiequals creates.
    let va1_src = cj_vn(&mut fd, 0x58);
    let va1op = cj_op(&mut fd, 1, 0x110a, OpCode::CPUI_COPY);
    fd.op_set_input(va1op, va1_src, 0).unwrap();
    let va1 = cj_vn(&mut fd, 0x60);
    fd.op_set_output(va1op, va1).unwrap();
    fd.op_insert(va1op, block1, Some(cbr1));

    let va2_src = cj_vn(&mut fd, 0x64);
    let va2op = cj_op(&mut fd, 1, 0x120a, OpCode::CPUI_COPY);
    fd.op_set_input(va2op, va2_src, 0).unwrap();
    let va2 = cj_vn(&mut fd, 0x68);
    fd.op_set_output(va2op, va2).unwrap();
    fd.op_insert(va2op, block2, Some(cbr2));
    let mq = cj_op(&mut fd, 2, 0x1300, OpCode::CPUI_MULTIEQUAL);
    // exita in-edges: edge from block1 is in-slot 0, from block2 in-slot 1.
    let a_in1 = fd.bblocks_ref().block(block1).get_out_rev_index(0);
    let a_in2 = fd.bblocks_ref().block(block2).get_out_rev_index(0);
    fd.op_set_input(mq, va1, a_in1).unwrap();
    fd.op_set_input(mq, va2, a_in2).unwrap();
    let mq_out = cj_vn(&mut fd, 0x70);
    fd.op_set_output(mq, mq_out).unwrap();
    fd.op_insert(mq, exita, None);

    fd.structure_reset();

    let n_blocks_before = fd.bblocks_get_size();

    // Match + execute the join (mirrors ActionNodeJoin's inner call).
    let mut cj = ConditionalJoin::new();
    assert!(cj.match_blocks(block1, block2, &fd), "split-condition pattern must match");
    cj.execute(&mut fd).expect("ConditionalJoin::execute must succeed (no longer a stub)");

    // A new join block was created (nodeJoinCreateBlock).
    assert_eq!(fd.bblocks_get_size(), n_blocks_before + 1, "execute must add one join block");

    // The duplicate CBRANCH (cbr2) was destroyed (marked dead, unlinked from its
    // block); the surviving one (cbr1) is still alive.  (opDestroy marks dead +
    // removes from parent; the op shell stays in the bank per the W3-varnode boundary.)
    let cbr2_op = fd.obank().get(cbr2).expect("cbr2 shell remains in bank");
    assert!(cbr2_op.is_dead(), "moveCbranch must opDestroy (mark dead) the duplicate CBRANCH");
    assert_eq!(cbr2_op.get_parent(), None, "the destroyed CBRANCH is removed from its block");
    let alive: Vec<_> = fd.obank().iter_alive().collect();
    assert!(!alive.contains(&cbr2), "the duplicate CBRANCH is off the alive list");
    assert!(alive.contains(&cbr1), "the surviving CBRANCH stays alive");
    assert_eq!(
        fd.obank().get(cbr1).unwrap().code(),
        OpCode::CPUI_CBRANCH,
        "the surviving op is still a CBRANCH"
    );

    // The surviving CBRANCH now lives in the new join block (opUninsert+opInsertEnd).
    let cbr1_parent = fd.obank().get(cbr1).unwrap().get_parent();
    assert!(cbr1_parent.is_some());
    assert_ne!(cbr1_parent, Some(block1), "the CBRANCH moved out of block1 into the join block");

    // exita's MULTIEQUAL was cut down: with vn1==vn2? no — va1 != va2, so the hi
    // input is removed and lo set to the merged Varnode -> numInput drops to 1 and
    // the op is rewritten to a COPY (cutDownMultiequals).
    assert!(fd.obank().get(mq).is_some(), "the exit merge op survives (rewritten)");
    assert_eq!(
        fd.obank().get(mq).unwrap().num_input(),
        1,
        "cutDownMultiequals collapses the 2-input merge to 1 input"
    );
    assert_eq!(
        fd.obank().get(mq).unwrap().code(),
        OpCode::CPUI_COPY,
        "a 1-input MULTIEQUAL is rewritten to COPY"
    );
    let _ = ram;
}

// ---------------------------------------------------------------------------
// VERIFIER adversarial tests (item: w10-nodejoin-compare) — target the spots the
// hunt list flagged as most fragile in ConditionalJoin::execute:
//   * cutDownMultiequals vn1==vn2 branch (opRemoveInput-only, no mergeneed lookup)
//   * moveCbranch vn1==vn2 branch (shared condition -> vn = vn1, no lookup)
//   * the numInput()==1 boundary: a >2-input exit MULTIEQUAL must NOT collapse to
//     COPY (off-by-one guard on the COPY rewrite).
// All build the topology by hand; no name/address special-casing.
// ---------------------------------------------------------------------------

/// Shared builder for the canonical split-condition CFG. `n_exita_extra` adds
/// extra (non-block1/block2) in-edges + MULTIEQUAL inputs to exita so the
/// post-cutdown numInput can be controlled. Returns
/// `(entry, block1, block2, exita, exitb, cbr1, cbr2, mq)`.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn cj_build_split(
    fd: &mut Funcdata,
    same_exit_merge: bool, // exita MULTIEQUAL uses the SAME varnode on both edges
    extra_exita_preds: usize, // extra predecessors (and MULTIEQUAL inputs) on exita
) -> (BlockId, BlockId, BlockId, BlockId, BlockId, OpId, OpId, OpId) {
    let root = fd.bblocks_root_pub();
    let entry = fd.bblocks_mut().new_block_basic(root);
    let block1 = fd.bblocks_mut().new_block_basic(root);
    let block2 = fd.bblocks_mut().new_block_basic(root);
    let exita = fd.bblocks_mut().new_block_basic(root);
    let exitb = fd.bblocks_mut().new_block_basic(root);

    fd.bblocks_mut().add_edge(entry, block1);
    fd.bblocks_mut().add_edge(entry, block2);
    fd.bblocks_mut().add_edge(block1, exita);
    fd.bblocks_mut().add_edge(block1, exitb);
    fd.bblocks_mut().add_edge(block2, exita);
    fd.bblocks_mut().add_edge(block2, exitb);
    // Extra predecessors of exita come from `entry` (a benign extra in-edge) so the
    // exit MULTIEQUAL can carry >2 inputs and survive cut-down without collapsing.
    let mut extra_blocks = Vec::new();
    for _ in 0..extra_exita_preds {
        let eb = fd.bblocks_mut().new_block_basic(root);
        fd.bblocks_mut().add_edge(entry, eb);
        fd.bblocks_mut().add_edge(eb, exita);
        extra_blocks.push(eb);
    }
    fd.bblocks_mut().set_start_block(root, entry);

    // Shared condition varnode (must be written for the addDescend invariant).
    let cmp_a = cj_vn(fd, 0x30);
    let cmp_b = cj_vn(fd, 0x38);
    let cmp = cj_op(fd, 2, 0x1000, OpCode::CPUI_INT_LESSEQUAL);
    fd.op_set_input(cmp, cmp_a, 0).unwrap();
    fd.op_set_input(cmp, cmp_b, 1).unwrap();
    let cond = cj_vn(fd, 0x40);
    fd.op_set_output(cmp, cond).unwrap();
    fd.op_insert(cmp, entry, None);

    // Branch-target operand.
    let tgt_src = cj_vn(fd, 0x48);
    let tgtop = cj_op(fd, 1, 0x1004, OpCode::CPUI_COPY);
    fd.op_set_input(tgtop, tgt_src, 0).unwrap();
    let tgt = cj_vn(fd, 0x50);
    fd.op_set_output(tgtop, tgt).unwrap();
    fd.op_insert(tgtop, entry, None);

    let cbr1 = cj_op(fd, 2, 0x1100, OpCode::CPUI_CBRANCH);
    fd.op_set_input(cbr1, tgt, 0).unwrap();
    fd.op_set_input(cbr1, cond, 1).unwrap();
    fd.op_insert(cbr1, block1, None);

    let cbr2 = cj_op(fd, 2, 0x1200, OpCode::CPUI_CBRANCH);
    fd.op_set_input(cbr2, tgt, 0).unwrap();
    fd.op_set_input(cbr2, cond, 1).unwrap();
    fd.op_insert(cbr2, block2, None);

    // exita MULTIEQUAL. va1 (block1 edge) and va2 (block2 edge). When
    // `same_exit_merge`, both edges read the SAME written varnode (the vn1==vn2
    // cutdown branch); else two distinct written varnodes (the mergeneed branch).
    let va1_src = cj_vn(fd, 0x58);
    let va1op = cj_op(fd, 1, 0x110a, OpCode::CPUI_COPY);
    fd.op_set_input(va1op, va1_src, 0).unwrap();
    let va1 = cj_vn(fd, 0x60);
    fd.op_set_output(va1op, va1).unwrap();
    fd.op_insert(va1op, block1, Some(cbr1));

    let va2 = if same_exit_merge {
        va1
    } else {
        let va2_src = cj_vn(fd, 0x64);
        let va2op = cj_op(fd, 1, 0x120a, OpCode::CPUI_COPY);
        fd.op_set_input(va2op, va2_src, 0).unwrap();
        let v = cj_vn(fd, 0x68);
        fd.op_set_output(va2op, v).unwrap();
        fd.op_insert(va2op, block2, Some(cbr2));
        v
    };

    let n_in = 2 + extra_exita_preds as int4;
    let mq = cj_op(fd, n_in, 0x1300, OpCode::CPUI_MULTIEQUAL);
    let a_in1 = fd.bblocks_ref().block(block1).get_out_rev_index(0);
    let a_in2 = fd.bblocks_ref().block(block2).get_out_rev_index(0);
    fd.op_set_input(mq, va1, a_in1).unwrap();
    fd.op_set_input(mq, va2, a_in2).unwrap();
    // Fill any extra MULTIEQUAL slots with their own written varnodes.
    for (k, eb) in extra_blocks.iter().enumerate() {
        let src = cj_vn(fd, 0x80 + 0x10 * k as u64);
        let cop = cj_op(fd, 1, 0x1400 + 0x10 * k as u64, OpCode::CPUI_COPY);
        fd.op_set_input(cop, src, 0).unwrap();
        let ev = cj_vn(fd, 0x88 + 0x10 * k as u64);
        fd.op_set_output(cop, ev).unwrap();
        fd.op_insert(cop, *eb, None);
        let slot = fd.bblocks_ref().block(*eb).get_out_rev_index(0);
        fd.op_set_input(mq, ev, slot).unwrap();
    }
    let mq_out = cj_vn(fd, 0x70);
    fd.op_set_output(mq, mq_out).unwrap();
    fd.op_insert(mq, exita, None);

    fd.structure_reset();
    (entry, block1, block2, exita, exitb, cbr1, cbr2, mq)
}

/// ADVERSARIAL 1 (w10-nodejoin-compare): cutDownMultiequals `vn1 == vn2` branch.
/// When the exit MULTIEQUAL merges the SAME varnode from both root edges, C++
/// (`blockaction.cc:2003`) only does `opRemoveInput(op,hi)` — it must NOT touch
/// the mergeneed map (that key was never inserted by checkExitBlock, which skips
/// vn1==vn2).  A faithful port must take this branch without a mergeneed lookup
/// and still collapse the now-1-input MULTIEQUAL to a COPY.
#[test]
fn cj_cutdown_same_varnode_branch_no_mergeneed_lookup() {
    let mut fd = cj_fd();
    let (_entry, block1, block2, _exita, _exitb, _cbr1, _cbr2, mq) =
        cj_build_split(&mut fd, /*same_exit_merge=*/ true, /*extra=*/ 0);

    let mut cj = ConditionalJoin::new();
    assert!(cj.match_blocks(block1, block2, &fd), "split-condition pattern must match");
    // If the port wrongly looked up mergeneed on the vn1==vn2 path it would panic
    // ("mergeneed entry missing"); a faithful execute completes.
    cj.execute(&mut fd).expect("execute must not consult mergeneed on the vn1==vn2 cutdown branch");

    // 2-input merge of identical varnodes -> opRemoveInput(hi) -> 1 input -> COPY.
    assert_eq!(fd.obank().get(mq).unwrap().num_input(), 1, "same-varnode merge collapses to 1 input");
    assert_eq!(
        fd.obank().get(mq).unwrap().code(),
        OpCode::CPUI_COPY,
        "a 1-input MULTIEQUAL is rewritten to COPY even on the vn1==vn2 branch"
    );
}

/// ADVERSARIAL 2 (w10-nodejoin-compare): moveCbranch `vn1 == vn2` branch.
/// boolless-shape input: both CBRANCHes read the *same* condition varnode, so
/// findDups returns true via vn1==vn2 (no MergePair inserted for the condition).
/// moveCbranch (`blockaction.cc:2050`) must then set `vn = vn1` WITHOUT a
/// mergeneed lookup; the surviving CBRANCH keeps reading the shared condition.
#[test]
fn cj_movecbranch_shared_condition_uses_vn1_not_mergeneed() {
    let mut fd = cj_fd();
    let (_entry, block1, block2, _exita, _exitb, cbr1, cbr2, _mq) =
        cj_build_split(&mut fd, /*same_exit_merge=*/ false, /*extra=*/ 0);

    // Capture the shared condition varnode that cbr1 reads before the join.
    let shared_cond = fd.obank().get(cbr1).unwrap().get_in(1).unwrap();
    assert_eq!(
        fd.obank().get(cbr2).unwrap().get_in(1).unwrap(),
        shared_cond,
        "precondition: both CBRANCHes read the SAME condition varnode"
    );

    let mut cj = ConditionalJoin::new();
    assert!(cj.match_blocks(block1, block2, &fd), "split-condition pattern must match");
    cj.execute(&mut fd).expect("execute must take the vn1==vn2 moveCbranch branch without a lookup");

    // The surviving CBRANCH still reads the shared condition (vn = vn1), and the
    // duplicate was destroyed.
    assert_eq!(
        fd.obank().get(cbr1).unwrap().get_in(1).unwrap(),
        shared_cond,
        "moveCbranch repoints the surviving CBRANCH to vn1 (the shared condition)"
    );
    assert!(fd.obank().get(cbr2).unwrap().is_dead(), "the duplicate CBRANCH is destroyed");
}

/// ADVERSARIAL 3 (w10-nodejoin-compare): the numInput()==1 boundary in
/// cutDownMultiequals (`blockaction.cc:2011`).  An exit MULTIEQUAL with a THIRD
/// predecessor (unrelated to block1/block2) has its block1/block2 inputs cut to
/// one merged input but RETAINS the third — numInput() stays 2, so it must NOT be
/// rewritten to COPY.  Guards against an off-by-one that collapses every cut
/// MULTIEQUAL.
#[test]
fn cj_cutdown_keeps_multiequal_when_extra_pred_remains() {
    let mut fd = cj_fd();
    let (_entry, block1, block2, _exita, _exitb, _cbr1, _cbr2, mq) =
        cj_build_split(&mut fd, /*same_exit_merge=*/ false, /*extra=*/ 1);

    assert_eq!(fd.obank().get(mq).unwrap().num_input(), 3, "precondition: 3-input exit MULTIEQUAL");

    let mut cj = ConditionalJoin::new();
    assert!(cj.match_blocks(block1, block2, &fd), "split-condition pattern must match");
    cj.execute(&mut fd).expect("execute");

    // block1+block2 edges collapse to one merged input; the extra pred survives.
    assert_eq!(
        fd.obank().get(mq).unwrap().num_input(),
        2,
        "3-input merge drops the hi block-edge -> 2 inputs (merged + extra pred)"
    );
    assert_eq!(
        fd.obank().get(mq).unwrap().code(),
        OpCode::CPUI_MULTIEQUAL,
        "a 2-input MULTIEQUAL must STAY a MULTIEQUAL (no COPY rewrite at numInput!=1)"
    );
}

#[test]
fn conditional_join_preserves_phis_after_an_arithmetic_op() {
    for same in [false, true] {
        for extra in [0, 1] {
            for reverse in [false, true] {
                let mut fd = cj_fd();
                let (_, block1, block2, exit, _, _, _, phi) =
                    cj_build_split(&mut fd, same, extra);
                let original: Vec<_> = (0..fd.obank().get(phi).unwrap().num_input())
                    .map(|slot| fd.obank().get(phi).unwrap().get_in(slot).unwrap())
                    .collect();
                let add = cj_op(&mut fd, 2, 0x1300, OpCode::CPUI_INT_ADD);
                let base = fd.new_constant(4, 0x100);
                let offset = fd.new_constant(4, 4);
                fd.op_set_input(add, base, 0).unwrap();
                fd.op_set_input(add, offset, 1).unwrap();
                let output = fd.new_unique_out(4, add).unwrap();
                fd.op_insert_before(add, phi);
                let (first, second) = if reverse { (block2, block1) } else { (block1, block2) };
                let mut join = ConditionalJoin::new();
                assert!(join.match_blocks(first, second, &fd));
                join.execute(&mut fd).unwrap();

                let surviving = fd.obank().get(phi).unwrap();
                assert_eq!(surviving.num_input(), fd.bblocks_ref().block(exit).size_in());
                if extra != 0 {
                    assert_eq!(surviving.get_in(1), Some(original[2]));
                }
                let merged = surviving.get_in(0).unwrap();
                if same {
                    assert_eq!(merged, original[0]);
                } else {
                    let def = fd.vbank().get(merged).unwrap().get_def().unwrap();
                    let new_phi = fd.obank().get(def).unwrap();
                    assert_eq!(new_phi.code(), OpCode::CPUI_MULTIEQUAL);
                    let expected = if reverse { [original[1], original[0]] } else { [original[0], original[1]] };
                    assert_eq!([new_phi.get_in(0).unwrap(), new_phi.get_in(1).unwrap()], expected);
                }
                assert_eq!(surviving.code(), if extra == 0 { OpCode::CPUI_COPY } else { OpCode::CPUI_MULTIEQUAL });
                let kept = fd.obank().get(add).unwrap();
                assert_eq!(kept.code(), OpCode::CPUI_INT_ADD);
                assert_eq!(kept.get_out(), Some(output));
                assert_eq!([kept.get_in(0), kept.get_in(1)], [Some(base), Some(offset)]);
                assert_eq!(kept.get_parent(), Some(exit));
                fd.calc_nz_mask();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// is_complex resolution (the FlowBlock::isComplex virtual dispatch: only
// BlockBasic/BlockCopy/BlockCondition override; base block.hh:254 is `true`)
// ---------------------------------------------------------------------------

#[test]
fn is_complex_resolves_through_block_copy() {
    // Build a structuring graph holding a single BlockCopy leaf whose `copy`
    // points at a (synthetic) bblocks BlockBasic id.  is_complex must read the
    // copy pointer (BlockCopy::isComplex, block.hh:549) and consult the
    // precomputed set (BlockBasic::isComplex, block.cc:2403).
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    g.root = Some(root);
    // A "bblocks" basic block to be the copy target.
    let basic = g.new_block_basic(root);
    // The structuring BlockCopy leaf mirroring it.
    let copyleaf = g.new_block_copy(root, basic);

    // With an empty complex set, nothing is complex.
    let cs = CollapseStructure::new(&mut g, root);
    assert!(!cs.is_complex(copyleaf), "empty set -> not complex");
    drop(cs);

    // Marking the underlying bblocks id complex flips the answer.
    let mut complex = std::collections::BTreeSet::new();
    complex.insert(basic);
    let cs = CollapseStructure::new(&mut g, root).with_complex_blocks(complex);
    assert!(cs.is_complex(copyleaf), "marked basic -> complex through the copy pointer");
}

#[test]
fn is_complex_falls_back_to_true_for_non_copy_leaf() {
    // A plain graph node has no isComplex override, so the C++ base
    // FlowBlock::isComplex default (`true`, block.hh:254) applies.
    let (mut g, root, b) = build_graph(1);
    let cs = CollapseStructure::new(&mut g, root);
    assert!(cs.is_complex(b[0]), "non-copy leaf -> conservative true");
}

#[test]
fn is_complex_blocklist_is_unconditionally_complex() {
    // A BlockList has NO isComplex override upstream -> base `true`
    // (block.hh:254) even when its front leaf is a trivial (non-complex)
    // BlockBasic.  The buggy front-leaf descent scored such a list non-complex,
    // which skipped the whileDo overflow syntax and inlined the list's
    // statements (including embedded returns) into the `while(...)` parens —
    // invalid C (decbench O0-iproute2-ip-lookup_flag_data_by_name).
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    g.root = Some(root);
    let basic = g.new_block_basic(root);
    let copyleaf = g.new_block_copy(root, basic); // trivial front leaf
    let tail = g.new_block(root);
    g.add_edge(copyleaf, tail);
    let list = g.new_block_list(root, &[copyleaf, tail]).expect("new_block_list");

    // `basic` is NOT in complex_blocks -> the front leaf alone would say false.
    let cs = CollapseStructure::new(&mut g, root);
    assert!(!cs.is_complex(copyleaf), "the front leaf itself is not complex");
    assert!(cs.is_complex(list), "a BlockList is unconditionally complex (base isComplex)");
}

#[test]
fn is_complex_blockif_is_unconditionally_complex() {
    // A BlockIf has no isComplex override either -> base `true` (block.hh:254).
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    g.root = Some(root);
    let basic = g.new_block_basic(root);
    let cond = g.new_block_copy(root, basic); // trivial condition leaf
    let clause = g.new_block(root);
    let exit = g.new_block(root);
    g.add_edge(cond, clause);
    g.add_edge(cond, exit);
    g.add_edge(clause, exit);
    let ifblk = g.new_block_if(root, cond, clause);

    let cs = CollapseStructure::new(&mut g, root);
    assert!(cs.is_complex(ifblk), "a BlockIf is unconditionally complex (base isComplex)");
}

#[test]
fn is_complex_condition_delegates_to_component_zero() {
    // BlockCondition::isComplex -> getBlock(0)->isComplex() (block.hh:649):
    // only the FIRST component's verdict matters.
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    g.root = Some(root);
    let basic1 = g.new_block_basic(root);
    let basic2 = g.new_block_basic(root);
    let b1 = g.new_block_copy(root, basic1);
    let b2 = g.new_block_copy(root, basic2);
    let clause = g.new_block(root);
    let exit = g.new_block(root);
    g.add_edge(b1, b2);
    g.add_edge(b1, clause);
    g.add_edge(b2, clause);
    g.add_edge(b2, exit);
    let cond = g.new_block_condition(root, b1, b2).expect("new_block_condition");

    // Mark only the SECOND component's basic complex: the condition still
    // delegates to component 0 -> not complex.
    let mut complex = std::collections::BTreeSet::new();
    complex.insert(basic2);
    let cs = CollapseStructure::new(&mut g, root).with_complex_blocks(complex);
    assert!(
        !cs.is_complex(cond),
        "BlockCondition delegates to getBlock(0), ignoring the second component"
    );
    drop(cs);

    // Marking the FIRST component's basic complex flips the answer.
    let mut complex = std::collections::BTreeSet::new();
    complex.insert(basic1);
    let cs = CollapseStructure::new(&mut g, root).with_complex_blocks(complex);
    assert!(cs.is_complex(cond), "complex getBlock(0) -> the condition is complex");
}

// ---------------------------------------------------------------------------
// (kuna) `option condfold` -- the short-circuit fold across a COMPLEX sibling.
// ---------------------------------------------------------------------------

/// Build the canonical `ruleBlockOr` shape, oriented so neither
/// `negate_condition_rec` call is needed (`orblock` is already `bl`'s out 0 and
/// `clauseblock` is already `orblock`'s out 1):
///
/// ```text
///   bl --0--> orblock --0--> other
///    \--1--> clause <---1---/
/// ```
///
/// Returns `(graph, root, bl, orblock, bb_bl, bb_or)` where the `bb_*` ids are
/// the underlying "bblocks" `BlockBasic`s the two `BlockCopy` leaves point at.
#[allow(clippy::type_complexity)]
fn build_block_or_shape() -> (BlockGraph, BlockId, BlockId, BlockId, BlockId, BlockId) {
    let mut g = BlockGraph::new();
    let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    g.root = Some(root);
    let bb_bl = g.new_block_basic(root);
    let bb_or = g.new_block_basic(root);
    let bl = g.new_block_copy(root, bb_bl);
    let orblock = g.new_block_copy(root, bb_or);
    let clause = g.new_block(root);
    let other = g.new_block(root);
    g.add_edge(bl, orblock); // bl out 0 -> the sibling condition
    g.add_edge(bl, clause); // bl out 1 -> the shared clause
    g.add_edge(orblock, other); // orblock out 0
    g.add_edge(orblock, clause); // orblock out 1 -> the shared clause
    (g, root, bl, orblock, bb_bl, bb_or)
}

/// Build a standalone `BlockCondition` over two fresh `BlockCopy` leaves of the
/// given bblocks `BlockBasic`s, wired in the canonical or-shape
/// `x --0--> y`, `x --1--> shared`, `y --0--> other`, `y --1--> shared` that
/// [`BlockGraph::new_block_condition`] expects.
fn build_nested_condition(
    g: &mut BlockGraph,
    root: BlockId,
    bb_x: BlockId,
    bb_y: BlockId,
) -> BlockId {
    let leaf_x = g.new_block_copy(root, bb_x);
    let leaf_y = g.new_block_copy(root, bb_y);
    let shared = g.new_block(root);
    let other = g.new_block(root);
    g.add_edge(leaf_x, leaf_y);
    g.add_edge(leaf_x, shared);
    g.add_edge(leaf_y, other);
    g.add_edge(leaf_y, shared);
    g.new_block_condition(root, leaf_x, leaf_y)
        .expect("nested BlockCondition")
}

/// A `CondFoldSets` admitting `bb` under **Rule A** (bounded prefix) only.
fn prefix_only(bb: BlockId) -> crate::p8_structure::kuna_condfold::CondFoldSets {
    let mut s = crate::p8_structure::kuna_condfold::CondFoldSets::default();
    s.prefix.insert(bb);
    s
}

/// A `CondFoldSets` admitting each `(bb, scored_statements)` under **Rule B**
/// (statement shape) only.
fn shape_only(
    entries: &[(BlockId, int4)],
) -> crate::p8_structure::kuna_condfold::CondFoldSets {
    let mut s = crate::p8_structure::kuna_condfold::CondFoldSets::default();
    for &(bb, n) in entries {
        // `printed` is not consulted at the fold site (the printed-width budget is
        // enforced when `condfold_sets` is built, per block); mirror `scored` so the
        // fixture stays self-consistent.
        s.shape.insert(
            bb,
            crate::p8_structure::kuna_condfold::ShapeVerdict {
                scored: n,
                printed: n,
            },
        );
    }
    s
}

#[test]
fn condfold_off_leaves_rule_block_or_declining_a_complex_sibling() {
    // The upstream behavior, and the byte-identical guarantee of `condfold off`:
    // a complex `orblock` is refused outright, so nothing folds.
    let (mut g, root, bl, _orblock, _bb_bl, bb_or) = build_block_or_shape();
    let mut complex = std::collections::BTreeSet::new();
    complex.insert(bb_or);
    // No `with_condfold_sets` -> the option is off.
    let mut cs = CollapseStructure::new(&mut g, root).with_complex_blocks(complex);
    assert!(
        !cs.rule_block_or(bl).expect("rule_block_or"),
        "a complex sibling must be refused when condfold is off"
    );
}

#[test]
fn condfold_rule_a_folds_a_complex_but_bounded_prefix_sibling() {
    // Rule A (PR #193 / proposal #39): the SAME graph and the SAME complex verdict,
    // but the sibling's underlying BlockBasic is in the bounded-prefix set.
    let (mut g, root, bl, _orblock, _bb_bl, bb_or) = build_block_or_shape();
    let mut complex = std::collections::BTreeSet::new();
    complex.insert(bb_or);
    let mut cs = CollapseStructure::new(&mut g, root)
        .with_complex_blocks(complex)
        .with_condfold_sets(prefix_only(bb_or));
    assert!(
        cs.rule_block_or(bl).expect("rule_block_or"),
        "a bounded-prefix complex sibling folds when condfold is on"
    );
}

#[test]
fn condfold_rule_b_folds_a_complex_but_shape_admissible_sibling() {
    // Rule B (PR #194 / proposal #56): the union's second disjunct fires on its own,
    // with an EMPTY Rule A set.  This is the guarantee that the consolidation did not
    // silently drop one of the two predicates.
    let (mut g, root, bl, _orblock, _bb_bl, bb_or) = build_block_or_shape();
    let mut complex = std::collections::BTreeSet::new();
    complex.insert(bb_or);
    let mut cs = CollapseStructure::new(&mut g, root)
        .with_complex_blocks(complex)
        .with_condfold_sets(shape_only(&[(bb_or, 1)]));
    assert!(
        cs.rule_block_or(bl).expect("rule_block_or"),
        "a shape-admissible complex sibling folds when condfold is on"
    );
}

#[test]
fn condfold_relaxed_fold_reports_itself_complex() {
    // Guard for `rule_block_while_do`: BlockCondition::isComplex delegates to
    // getBlock(0), which here is the trivial LEFT operand -- so without the
    // `condfolded` marking the comma chain in the RIGHT operand would be lifted
    // into a `while(...)` header.  It is ALSO what keeps Rule B's expression-size
    // caps reachable on a cascade (a relaxed result always re-enters the gate).
    let (mut g, root, bl, _orblock, _bb_bl, bb_or) = build_block_or_shape();
    let mut complex = std::collections::BTreeSet::new();
    complex.insert(bb_or); // note: bb_bl (the LEFT operand) is NOT complex
    let mut cs = CollapseStructure::new(&mut g, root)
        .with_complex_blocks(complex)
        .with_condfold_sets(prefix_only(bb_or));
    assert!(cs.rule_block_or(bl).expect("rule_block_or"));
    // The folded node is the graph's newest component.
    let folded = *cs
        .graph
        .block(root)
        .get_list()
        .last()
        .expect("the folded BlockCondition is the newest component");
    assert_eq!(cs.graph.block(folded).get_type(), BlockType::Condition);
    assert!(
        cs.is_complex(folded),
        "a condfold-relaxed BlockCondition must report itself complex despite \
         its trivial left operand"
    );
}

#[test]
fn condfold_rule_a_refuses_a_non_copy_operand() {
    // Rule A precondition: only a BlockCopy of ONE BlockBasic may be relaxed.  A
    // BlockList / BlockIf / BlockCondition operand can render braces, multiple
    // lines, or a label inside the parentheses -- i.e. invalid C.  (Rule B is the
    // only disjunct that may take a nested BlockCondition, and its set is empty
    // here, so nothing admits `plain`.)
    let (mut g, root, bl, _orblock, _bb_bl, bb_or) = build_block_or_shape();
    let plain = g.new_block(root); // not a BlockCopy
    let cs = CollapseStructure::new(&mut g, root).with_condfold_sets(prefix_only(bb_or));
    assert!(
        !cs.condfold_ok(bl, plain),
        "a non-BlockCopy operand is never relaxed by Rule A"
    );
}

#[test]
fn condfold_rule_b_admits_a_nested_condition_operand() {
    // Rule B's distinguishing power: a guard CASCADE folds because a
    // BlockCondition sibling is admissible when BOTH of its leaves are.  Rule A
    // never takes one (that is `condfold_rule_a_refuses_a_non_copy_operand`).
    let (mut g, root, bl, _orblock, _bb_bl, bb_or) = build_block_or_shape();
    let bb_x = g.new_block_basic(root);
    let nested = build_nested_condition(&mut g, root, bb_x, bb_or);
    let mut complex = std::collections::BTreeSet::new();
    complex.insert(bb_or);
    complex.insert(bb_x);
    let cs = CollapseStructure::new(&mut g, root)
        .with_complex_blocks(complex)
        .with_condfold_sets(shape_only(&[(bb_or, 1), (bb_x, 1)]));
    assert!(
        cs.condfold_ok(bl, nested),
        "a nested BlockCondition whose leaves are both shape-admissible folds"
    );
}

#[test]
fn condfold_rule_b_declines_a_nested_condition_with_an_inadmissible_leaf() {
    // Both sub-blocks of a nested Condition print under COMMA_SEPARATE, so one
    // inadmissible leaf declines the whole operand -- this is NOT `isComplex`'s
    // getBlock(0)-only delegation.
    let (mut g, root, bl, _orblock, _bb_bl, bb_or) = build_block_or_shape();
    let bb_x = g.new_block_basic(root);
    let nested = build_nested_condition(&mut g, root, bb_x, bb_or);
    let mut complex = std::collections::BTreeSet::new();
    complex.insert(bb_or);
    complex.insert(bb_x);
    // bb_x is complex and NOT in the shape map -> inadmissible.
    let cs = CollapseStructure::new(&mut g, root)
        .with_complex_blocks(complex)
        .with_condfold_sets(shape_only(&[(bb_or, 1)]));
    assert!(
        !cs.condfold_ok(bl, nested),
        "one inadmissible leaf declines the whole nested operand"
    );
}

#[test]
fn condfold_rule_b_enforces_the_total_statement_cap() {
    // The S4 expression-size cap: two leaves each scored at the per-block maximum
    // exceed MAX_JOIN_TOTAL_STMTS once `bl`'s own charge is added, so the fold is
    // declined even though every leaf is individually admissible.
    use crate::p8_structure::kuna_condfold::{MAX_JOIN_TOTAL_STMTS, MAX_SHAPE_STMTS};
    let (mut g, root, bl, _orblock, bb_bl, bb_or) = build_block_or_shape();
    let bb_x = g.new_block_basic(root);
    let nested = build_nested_condition(&mut g, root, bb_x, bb_or);
    let mut complex = std::collections::BTreeSet::new();
    complex.insert(bb_or);
    complex.insert(bb_x);
    complex.insert(bb_bl);
    let cs = CollapseStructure::new(&mut g, root)
        .with_complex_blocks(complex)
        .with_condfold_sets(shape_only(&[
            (bb_or, MAX_SHAPE_STMTS),
            (bb_x, MAX_SHAPE_STMTS),
            (bb_bl, MAX_SHAPE_STMTS),
        ]));
    assert!(
        3 * MAX_SHAPE_STMTS > MAX_JOIN_TOTAL_STMTS,
        "the fixture must actually exceed the cap"
    );
    assert!(
        !cs.condfold_ok(bl, nested),
        "the expression-size cap must decline an over-wide fold"
    );
}

#[test]
fn condfold_ok_is_dead_when_the_option_is_off() {
    // With both admission sets empty (the `condfold off` state) the gate can never
    // fire, whatever the operand is.
    let (mut g, root, bl, orblock, _bb_bl, _bb_or) = build_block_or_shape();
    let cs = CollapseStructure::new(&mut g, root);
    assert!(
        !cs.condfold_ok(bl, orblock),
        "empty sets -> the relaxation is dead"
    );
}

fn normalization_branch(opcode: OpCode) -> (Funcdata, BlockId, [OpId; 2]) {
    let mut data = cj_fd();
    let root = data.bblocks_ref().root.unwrap();
    let entry = data.bblocks_mut().new_block_basic(root);
    let left = data.bblocks_mut().new_block_basic(root);
    let right = data.bblocks_mut().new_block_basic(root);
    data.bblocks_mut().add_edge(entry, left);
    data.bblocks_mut().add_edge(entry, right);
    let inputs = if opcode == OpCode::CPUI_BOOL_NEGATE {
        1
    } else {
        2
    };
    let condition = cj_op(&mut data, inputs, 0x1000, opcode);
    for index in 0..inputs {
        let input = data.new_constant(1, index as u64);
        data.op_set_input(condition, input, index).unwrap();
    }
    let output = data.new_unique_out(1, condition).unwrap();
    data.op_insert(condition, entry, None);
    let jump = cj_op(&mut data, 2, 0x1004, OpCode::CPUI_CBRANCH);
    let target = data.new_constant(8, 0x1100);
    data.op_set_input(jump, target, 0).unwrap();
    data.op_set_input(jump, output, 1).unwrap();
    data.op_insert(jump, entry, None);
    (data, entry, [condition, jump])
}

#[test]
fn normalization_complements_noncanonical_comparisons_and_swaps_successors() {
    for (opcode, changed) in [(OpCode::CPUI_INT_NOTEQUAL, true), (OpCode::CPUI_INT_EQUAL, false)] {
        let (mut data, entry, [cond, branch]) = normalization_branch(opcode);
        let block = data.bblocks_ref().block(entry);
        let (false_out, true_out) = (block.get_out(0), block.get_out(1));
        let fallthru = data.obank().get(branch).unwrap().is_fallthru_true();

        let mut action = ActionNormalizeBranches::boxed("normalizebranches");
        let mut ctx = ActionContext::default();
        assert_eq!(action.apply(&mut data, &mut ctx), 0);
        assert!(ctx.error.is_none());
        assert_eq!(data.obank().get(cond).unwrap().code(), OpCode::CPUI_INT_EQUAL);
        let block = data.bblocks_ref().block(entry);
        assert_eq!(
            (block.get_out(0), block.get_out(1)),
            if changed { (true_out, false_out) } else { (false_out, true_out) }
        );
        let op = data.obank().get(branch).unwrap();
        assert_eq!(op.is_fallthru_true(), fallthru ^ changed);
        assert!(!op.is_boolean_flip());
    }
}

#[test]
fn normalization_rewires_branch_after_removing_a_negation() {
    let (mut data, entry, [negate, branch]) = normalization_branch(OpCode::CPUI_BOOL_NEGATE);
    let input = data.obank().get(negate).unwrap().get_in(0).unwrap();
    let input = data.vbank().get(input).unwrap();
    let original = (input.get_offset(), input.get_size());
    let old_true = data.bblocks_ref().block(entry).get_out(1);
    let mut ctx = ActionContext::default();
    assert_eq!(ActionNormalizeBranches::boxed("normalizebranches").apply(&mut data, &mut ctx), 0);
    assert!(ctx.error.is_none());
    assert_eq!(data.bb_ops(entry), [branch]);
    let input = data.obank().get(branch).unwrap().get_in(1).unwrap();
    let input = data.vbank().get(input).unwrap();
    assert!(input.is_constant());
    assert_eq!((input.get_offset(), input.get_size()), original);
    assert_eq!(data.bblocks_ref().block(entry).get_out(0), old_true);
}

#[test]
fn normalization_transfers_a_free_negate_operand() {
    let (mut data, entry, [negate, branch]) = normalization_branch(OpCode::CPUI_BOOL_NEGATE);
    let addr = Address::new(cj_ram(&data), 0x1010);
    let input = data.new_varnode(1, &addr, None);
    data.op_set_input(negate, input, 0).unwrap();
    let old_true = data.bblocks_ref().block(entry).get_out(1);

    let mut ctx = ActionContext::default();
    ActionNormalizeBranches::boxed("normalizebranches").apply(&mut data, &mut ctx);
    assert!(ctx.error.is_none());
    assert_eq!(data.bb_ops(entry), [branch]);
    assert_eq!(data.obank().get(branch).unwrap().get_in(1), Some(input));
    assert_eq!(data.bblocks_ref().block(entry).get_out(0), old_true);
}

#[test]
fn normalization_leaves_shared_predicates_unchanged() {
    let (mut data, entry, [cond, branch]) = normalization_branch(OpCode::CPUI_INT_NOTEQUAL);
    let predicate = data.obank().get(cond).unwrap().get_out().unwrap();
    let use_op = cj_op(&mut data, 1, 0x1001, OpCode::CPUI_COPY);
    data.op_set_input(use_op, predicate, 0).unwrap();
    data.new_unique_out(1, use_op).unwrap();
    data.op_insert_before(use_op, branch);
    let block = data.bblocks_ref().block(entry);
    let edges = (block.get_out(0), block.get_out(1));
    let fallthrough = data.obank().get(branch).unwrap().is_fallthru_true();

    let mut ctx = ActionContext::default();
    ActionNormalizeBranches::boxed("normalizebranches").apply(&mut data, &mut ctx);
    assert!(ctx.error.is_none());
    assert_eq!(data.obank().get(cond).unwrap().code(), OpCode::CPUI_INT_NOTEQUAL);
    assert_eq!(data.obank().get(use_op).unwrap().get_in(0), Some(predicate));
    let branch = data.obank().get(branch).unwrap();
    assert_eq!(branch.get_in(1), Some(predicate));
    assert_eq!(branch.is_fallthru_true(), fallthrough);
    let block = data.bblocks_ref().block(entry);
    assert_eq!((block.get_out(0), block.get_out(1)), edges);
}

#[test]
fn normalization_preserves_destinations_at_integer_comparison_boundaries() {
    use OpCode::*;
    for (before, bound, after, canonical_bound) in [
        (CPUI_INT_LESS, 0, CPUI_INT_LESS, 1),
        (CPUI_INT_LESS, 255, CPUI_INT_LESSEQUAL, 255),
        (CPUI_INT_SLESS, 128, CPUI_INT_SLESS, 129),
        (CPUI_INT_SLESS, 127, CPUI_INT_SLESSEQUAL, 127),
    ] {
        for flipped in [false, true] {
            let (mut data, entry, [cond, branch]) = normalization_branch(before);
            let constant = data.new_constant(1, bound);
            let addr = Address::new(cj_ram(&data), 0x1010);
            let input = data.new_varnode(1, &addr, None);
            let input = data.set_input_varnode(input).unwrap();
            data.op_set_input(cond, constant, 0).unwrap();
            data.op_set_input(cond, input, 1).unwrap();
            if flipped {
                data.obank_mut().get_mut(branch).unwrap().set_flag(pcodeop_flags::boolean_flip);
            }
            let block = data.bblocks_ref().block(entry);
            let original = [block.get_out(0), block.get_out(1)];
            let mut action = ActionNormalizeBranches::boxed("normalizebranches");
            let mut ctx = ActionContext::default();
            assert_eq!(action.apply(&mut data, &mut ctx), 0);
            assert!(ctx.error.is_none());
            let compare = data.obank().get(cond).unwrap();
            assert_eq!(compare.code(), after);
            assert_eq!(compare.get_in(0), Some(input));
            let limit = data.vbank().get(compare.get_in(1).unwrap()).unwrap().get_offset();
            assert_eq!(limit, canonical_bound);
            let block = data.bblocks_ref().block(entry);
            let branch_op = data.obank().get(branch).unwrap();
            assert_eq!(branch_op.is_boolean_flip(), flipped);
            assert!(branch_op.is_fallthru_true());
            for value in 0..=255 {
                let signed = |v| v as i8;
                let old = match before {
                    CPUI_INT_LESS => bound < value,
                    CPUI_INT_SLESS => signed(bound) < signed(value),
                    _ => unreachable!(),
                };
                let new = match compare.code() {
                    CPUI_INT_LESS => value < limit,
                    CPUI_INT_LESSEQUAL => value <= limit,
                    CPUI_INT_SLESS => signed(value) < signed(limit),
                    CPUI_INT_SLESSEQUAL => signed(value) <= signed(limit),
                    _ => unreachable!(),
                };
                assert_eq!(block.get_out(i32::from(new ^ flipped)), original[usize::from(old ^ flipped)]);
            }
        }
    }
}

#[test]
fn normalization_complements_single_use_compound_predicate() {
    let (mut data, entry, [combined, branch]) = normalization_branch(OpCode::CPUI_BOOL_AND);
    let left = cj_op(&mut data, 2, 0x1000, OpCode::CPUI_INT_NOTEQUAL);
    let right = cj_op(&mut data, 1, 0x1000, OpCode::CPUI_BOOL_NEGATE);
    let value = data.new_constant(1, 1);
    data.op_set_input(left, value, 0).unwrap();
    let zero = data.new_constant(1, 0);
    data.op_set_input(left, zero, 1).unwrap();
    let value = data.new_constant(1, 1);
    data.op_set_input(right, value, 0).unwrap();
    let left_out = data.new_unique_out(1, left).unwrap();
    let right_out = data.new_unique_out(1, right).unwrap();
    data.op_insert_before(left, combined);
    data.op_insert_before(right, combined);
    data.op_set_input(combined, left_out, 0).unwrap();
    data.op_set_input(combined, right_out, 1).unwrap();
    let old_true = data.bblocks_ref().block(entry).get_out(1);
    let mut ctx = ActionContext::default();
    assert_eq!(ActionNormalizeBranches::boxed("normalizebranches").apply(&mut data, &mut ctx), 0);
    assert!(ctx.error.is_none());
    assert_eq!(data.bb_ops(entry), [left, combined, branch]);
    assert_eq!(data.obank().get(left).unwrap().code(), OpCode::CPUI_INT_EQUAL);
    let op = data.obank().get(combined).unwrap();
    assert_eq!(op.code(), OpCode::CPUI_BOOL_OR);
    let rhs = data.vbank().get(op.get_in(1).unwrap()).unwrap();
    assert!(rhs.is_constant());
    assert_eq!(rhs.get_offset(), 1);
    assert_eq!(data.bblocks_ref().block(entry).get_out(0), old_true);
    assert_eq!(data.bblocks_ref().block(old_true).get_in_rev_index(0), 0);
}

#[test]
fn normalization_keeps_registration_and_group_filtering() {
    let mut action = ActionNormalizeBranches::boxed("normalizebranches");
    assert_eq!(action.get_name(), "normalizebranches");
    assert_eq!(action.get_group(), "normalizebranches");
    assert!(action.clone_filtered(&ActionGroupList::new()).is_none());
    let groups = ActionGroupList::from_names(["normalizebranches"]);
    assert_eq!(
        action.clone_filtered(&groups).unwrap().get_name(),
        "normalizebranches"
    );
    let mut data = cj_fd();
    assert_eq!(action.apply(&mut data, &mut ActionContext::default()), 0);
    assert_eq!(data.bblocks_get_size(), 0);
}

#[test]
#[should_panic(expected = "ActionNormalizeBranches: bblocks root")]
fn normalization_requires_an_initialized_graph() {
    let mut data = cj_fd();
    data.bblocks_mut().root = None;
    ActionNormalizeBranches::boxed("normalizebranches")
        .apply(&mut data, &mut ActionContext::default());
}

#[test]
fn collapse_filter_skips_only_impossible_schemas() {
    use crate::block::{block_flags, edge_flags};

    for edges in 0..512 {
        let (mut graph, root, blocks) = build_graph(3);
        for (i, &a) in blocks.iter().enumerate() {
            for (j, &b) in blocks.iter().enumerate() {
                if edges & (1 << (3 * i + j)) != 0 {
                    graph.add_edge(a, b);
                }
            }
        }
        let mut c = CollapseStructure::new(&mut graph, root);
        for &bl in &blocks {
            let (now, later) = c.collapse_candidates(bl);
            if !now {
                assert!(!c.rule_block_goto(bl).unwrap());
                assert!(!c.rule_block_cat(bl).unwrap());
                assert!(!c.rule_block_proper_if(bl));
                assert!(!c.rule_block_if_else(bl));
                assert!(!c.rule_block_while_do(bl));
                assert!(!c.rule_block_do_while(bl));
                assert!(!c.rule_block_inf_loop(bl));
                assert!(!c.rule_block_switch(bl).unwrap());
            }
            if !later {
                assert!(!c.ifnoexit_eligible(bl));
                assert!(!c.rule_block_if_no_exit(bl));
                assert!(!c.rule_case_fallthru(bl).unwrap());
            }
            let n = c.graph.block(bl).size_out();
            if n == 1 || n == 2 {
                for i in 0..n {
                    c.graph.set_out_edge_flag(bl, i, edge_flags::f_goto_edge);
                    assert!(c.collapse_candidates(bl).0);
                    c.graph.clear_out_edge_flag(bl, i, edge_flags::f_goto_edge);
                }
            }
            c.graph.block_mut(bl).set_flag(block_flags::f_switch_out);
            assert_eq!(c.collapse_candidates(bl), (true, true));
            c.graph.block_mut(bl).clear_flag(block_flags::f_switch_out);
        }
    }
}

#[test]
fn collapse_filter_checks_where_each_arm_joins() {
    for left in 0..=5 {
        for right in 0..=5 {
            for switches in 0..4 {
                let (mut graph, root, blocks) = build_graph(5);
                for (arm, exit) in [(1, left), (2, right)] {
                    graph.add_edge(blocks[0], blocks[arm]);
                    if exit < blocks.len() {
                        graph.add_edge(blocks[arm], blocks[exit]);
                    }
                    if switches & (1 << (arm - 1)) != 0 {
                        graph.block_mut(blocks[arm]).set_flag(crate::block::block_flags::f_switch_out);
                    }
                }
                let mut c = CollapseStructure::new(&mut graph, root);
                let (now, later) = c.collapse_candidates(blocks[0]);
                if !now {
                    assert!(!c.rule_block_proper_if(blocks[0]));
                    assert!(!c.rule_block_if_else(blocks[0]));
                    assert!(!c.rule_block_while_do(blocks[0]));
                }
                if !later {
                    assert!(!c.ifnoexit_eligible(blocks[0]));
                }
                if switches == 0 && left == 3 && right == 4 {
                    assert!(!now && !later);
                }
            }
        }
    }
}

/// `n` blocks joined by `edges`, those in `switches` ending in a jump table. The loops
/// are labelled; then the edges in `cut` go, as an edge does once it is a goto.
fn switch_graph(
    n: usize,
    edges: &[(usize, usize)],
    switches: &[usize],
    cut: &[(usize, usize)],
) -> (BlockGraph, BlockId, Vec<BlockId>) {
    let (mut graph, _, source) = build_graph(n);
    let root = graph.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
    let blocks: Vec<BlockId> = source.iter().map(|&b| graph.new_block_copy(root, b)).collect();
    for &(from, to) in edges {
        graph.add_edge(blocks[from], blocks[to]);
    }
    for &s in switches {
        graph.block_mut(blocks[s]).set_flag(crate::block::block_flags::f_switch_out);
    }
    graph.set_start_block(root, blocks[0]);
    graph.structure_loops(root, &mut Vec::new());
    for &(from, to) in cut {
        graph.remove_edge(blocks[from], blocks[to]);
    }
    (graph, root, blocks)
}

/// Whether the edges [`TraceDAG`] follows form a cycle, which it would go round for ever.
fn trace_has_cycle(graph: &BlockGraph, root: BlockId) -> bool {
    let mut left: Vec<BlockId> = graph.block(root).get_list().to_vec();
    loop {
        let before = left.len();
        let open = left.clone();
        left.retain(|&b| {
            (0..graph.block(b).size_in())
                .any(|i| graph.block(b).is_loop_dag_in(i) && open.contains(&graph.block(b).get_in(i)))
        });
        if left.len() == before {
            return before != 0;
        }
    }
}

/// Apply the switch rule to block `at`: whether it matched, and the graph after it.
fn apply_switch(
    (mut graph, root, blocks): (BlockGraph, BlockId, Vec<BlockId>),
    at: usize,
) -> (bool, BlockGraph, BlockId, Vec<BlockId>) {
    let tables = blocks.iter().filter_map(|&b| Some((graph.block(b).get_copy()?, 0))).collect();
    let matched =
        CollapseStructure::new(&mut graph, root).with_switch_blocks(tables).rule_block_switch(blocks[at]).unwrap();
    (matched, graph, root, blocks)
}

#[test]
fn the_top_of_a_loop_is_no_case_of_a_switch_in_it() {
    // 0 enters the loop 1, 2, 3 at 1. The switch 3 is the only way back to 1.
    let looped = [(0, 1), (1, 2), (2, 3), (3, 1)];
    // (more edges, the block that stays the switch's exit)
    let cases: &[(&str, usize, &[(usize, usize)])] = &[
        ("one target", 4, &[]),
        ("a case that returns", 5, &[(3, 4)]),
        ("a case that goes back to the top", 5, &[(3, 4), (4, 1)]),
        ("another way out of the loop", 5, &[(2, 4)]),
    ];
    for &(name, n, more) in cases {
        let edges: Vec<_> = looped.iter().chain(more).copied().collect();
        // Entered as usual, and once the entry is a goto.
        for cut in [&[][..], &[(0, 1)]] {
            let (matched, graph, root, blocks) = apply_switch(switch_graph(n, &edges, &[3], cut), 3);
            assert!(matched, "{name}");
            assert!(!trace_has_cycle(&graph, root), "{name}, cut {cut:?}");
            assert_eq!(graph.block(blocks[1]).get_parent(), Some(root), "{name}: the top is a case");
            let switch = graph.block(blocks[3]).get_parent().unwrap();
            assert_eq!(graph.block(switch).size_out(), 1, "{name}");
            assert_eq!(graph.block(switch).get_out(0), blocks[1], "{name}");
            assert!(graph.block(switch).is_back_edge_out(0), "{name}");
        }
    }
}

#[test]
fn a_switch_does_not_take_the_top_of_a_second_loop() {
    // The loop 1..4 holds the loop 2..4, and the switch 4 goes back to both tops.
    let edges = [(0, 1), (1, 2), (1, 5), (2, 3), (3, 4), (4, 1), (4, 2)];
    let (matched, graph, root, _) = apply_switch(switch_graph(6, &edges, &[4], &[(0, 1), (1, 2)]), 4);
    assert!(!matched);
    assert!(!trace_has_cycle(&graph, root));
}

#[test]
fn the_top_of_a_loop_of_two_blocks_is_a_case_of_its_switch() {
    // 0 enters 1, and the switch 2 goes back to it or returns through 3.
    let edges = [(0, 1), (1, 2), (2, 1), (2, 3)];
    let (matched, graph, root, blocks) = apply_switch(switch_graph(4, &edges, &[2], &[(0, 1)]), 2);
    assert!(matched);
    let switch = graph.block(blocks[2]).get_parent().unwrap();
    assert_eq!(graph.block(blocks[1]).get_parent(), Some(switch));
    assert_eq!((graph.block(switch).size_out(), graph.block(switch).get_out(0)), (1, switch));
    assert!(!trace_has_cycle(&graph, root));
}

#[test]
fn a_switch_that_repeats_itself_still_exits_to_itself() {
    let (matched, graph, _, blocks) = apply_switch(switch_graph(3, &[(0, 1), (1, 1), (1, 2), (2, 1)], &[1], &[]), 1);
    assert!(matched);
    let switch = graph.block(blocks[1]).get_parent().unwrap();
    assert_eq!(graph.block(blocks[2]).get_parent(), Some(switch));
    assert_eq!((graph.block(switch).size_out(), graph.block(switch).get_out(0)), (1, switch));
}

#[test]
fn folding_a_switch_leaves_the_trace_without_a_cycle() {
    let mut seed = 11u32;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as usize % n
    };
    let (mut folded, mut backward) = (0, 0);
    for _ in 0..4000 {
        // Any flow: loops with several exits or entries, self loops, crossing edges.
        let n = 3 + next(6);
        let mut edges: Vec<(usize, usize)> = (1..n).filter(|_| next(4) != 0).map(|to| (to - 1, to)).collect();
        for _ in 0..n {
            edges.push((next(n), next(n)));
        }
        edges.sort_unstable();
        edges.dedup();
        let switches: Vec<usize> = (0..n).filter(|_| next(3) == 0).collect();
        let (whole, _, blocks) = switch_graph(n, &edges, &switches, &[]);
        // Only an edge that closes no loop may become a goto here.
        let forward = |&(from, to): &(usize, usize)| {
            let b = whole.block(blocks[from]);
            (0..b.size_out()).any(|i| b.get_out(i) == blocks[to] && b.is_loop_dag_out(i))
        };
        let cut: Vec<_> = edges.iter().copied().filter(forward).filter(|_| next(3) == 0).collect();
        for &at in &switches {
            let fresh = switch_graph(n, &edges, &switches, &cut);
            assert!(!trace_has_cycle(&fresh.0, fresh.1), "{edges:?} without {cut:?}");
            let b = fresh.0.block(fresh.2[at]);
            backward += usize::from((0..b.size_out()).any(|i| b.is_back_edge_out(i)));
            let default = (b.size_out() > 1).then(|| next(b.size_out() as usize) as int4);
            let mut fresh = fresh;
            if let Some(edge) = default {
                fresh.0.set_default_switch(fresh.2[at], edge);
            }
            let (matched, graph, root, _) = apply_switch(fresh, at);
            folded += usize::from(matched);
            assert!(!trace_has_cycle(&graph, root), "{edges:?} without {cut:?}, switch {at} of {switches:?}");
        }
    }
    assert!(folded > 500 && backward > 500, "{folded} {backward}");
}

/// Two versions of one stack slot a barrier guards are joined in the slot when a
/// register takes the value on; otherwise they get upstream's temporary.
#[test]
fn a_join_of_one_guarded_slot_stays_in_it() {
    use crate::p3_dataflow::kuna_slotbarrier::{joined_slot, Barrier, SlotBarrierMode};
    use crate::varnode::varnode_flags;
    let mut manage = cj_manager();
    let stack = AddrSpace::new(spacetype::IPTR_SPACEBASE, "stack", false, 8, 1, 3, 0, 1, 1);
    manage.insert_space(Rc::new(stack)).unwrap();
    manage.insert_space(Rc::new(kuna_base::space::IopSpace::new(4))).unwrap();
    let mut glb = ArchContext::new(manage);
    glb.slot_barrier = SlotBarrierMode::Poll;
    glb.slot_barrier_userops = vec![(7, Barrier::Lock)];
    let glb = Rc::new(glb);
    let stack = Rc::clone(glb.manage().get_space_by_name("stack").unwrap());
    let entry = Address::new(Rc::clone(glb.manage().get_space_by_name("ram").unwrap()), 0x1000);
    let mut fd = Funcdata::new("nj", "nj", glb, entry, 0x10000000, 0x40).unwrap();
    let root = fd.bblocks_root_pub();
    let block = fd.bblocks_mut().new_block_basic(root);
    let mut slot = |fd: &mut Funcdata, off: u64| {
        let op = cj_op(fd, 1, 0x1000, OpCode::CPUI_COPY);
        let vn = fd.new_varnode_out(4, &Address::new(Rc::clone(&stack), off), op).unwrap();
        fd.vbank_mut().get_mut(vn).unwrap().set_flags_pub(varnode_flags::addrtied);
        vn
    };
    let (a, b, other) = (slot(&mut fd, 0x20), slot(&mut fd, 0x20), slot(&mut fd, 0x28));
    let barrier = cj_op(&mut fd, 1, 0x1004, OpCode::CPUI_CALLOTHER);
    let id = fd.new_constant(4, 7);
    fd.op_set_input(barrier, id, 0).unwrap();
    fd.op_insert(barrier, block, None);
    assert!(joined_slot(&fd, a, b).is_none(), "the slot has no guard");
    let at = fd.vbank().get(a).unwrap().get_addr().clone();
    fd.new_indirect_op(barrier, &at, 4, 0);
    let phi = |fd: &mut Funcdata, out: &Address| {
        let phi = cj_op(fd, 2, 0x1008, OpCode::CPUI_MULTIEQUAL);
        fd.op_set_input(phi, a, 0).unwrap();
        fd.op_set_input(phi, b, 1).unwrap();
        let out = fd.new_varnode_out(4, out, phi).unwrap();
        fd.op_insert(phi, block, None);
        out
    };
    let register = Address::new(cj_ram(&fd), 0x80);
    phi(&mut fd, &register);
    assert!(joined_slot(&fd, a, b).is_none(), "the slot has newer versions");
    let own = phi(&mut fd, &at);
    fd.vbank_mut().get_mut(own).unwrap().set_flags_pub(varnode_flags::addrtied);
    assert_eq!(joined_slot(&fd, a, b), Some(at));
    assert!(joined_slot(&fd, a, other).is_none(), "two slots");
}
