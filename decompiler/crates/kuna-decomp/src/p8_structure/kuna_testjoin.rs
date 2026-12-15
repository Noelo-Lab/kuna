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
//!
//! `testjoin entry` (the default) also gives a loop the compiler enters at its
//! test one entry.  A rotated loop has a copy of its test `G` in front of it and
//! the test proper `L` at the bottom of its body; a path that skips earlier work
//! jumps straight to `L`, so `L` is a second way into the loop.  When the join
//! empties `L` (every op of `L` is in its run), `L` lies on a cycle, `G` is not
//! reachable from `L` and the function reaches `L` past neither target, two
//! loads whose addresses are values of one register join too (the merged address
//! is that register's own value), and each copy left with nothing but
//! MULTIEQUALs is removed, so every entry reaches the one test.  When an earlier
//! join took only the branch (the upstream node join), the test's two
//! predecessors fall into it and still each end in the load: [`find_sink`] moves
//! the ops of the copy in front of the loop into the test and removes the copy
//! in the loop, which they emptied.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_latchjoin::{
    bb_ops, execute, match_copies, match_copies_with, pure, same_register, same_storage, shape, storage_matters, Plan,
};

/// Parse `testjoin off|on|entry`: whether to join, and whether to give a loop the
/// compiler enters at its test one entry.
pub fn parse_test_join(value: &str) -> KunaResult<(bool, bool, String)> {
    let (join, entry) = match value {
        "off" => (false, false),
        "" | "on" => (true, false),
        "entry" => (true, true),
        other => return Err(KunaError::parse(format!("Unknown testjoin value: {other} (expected off|on|entry)"))),
    };
    Ok((join, entry, format!("Duplicated conditional test join set to {value}")))
}

/// Ops of the copy in front of the loop that the tail match steps over.
const MAX_SINK_SKIPS: usize = 2;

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
        let entry = data.get_arch().test_join_entry;
        let mut joins = 0;
        while joins < MAX_JOINS {
            let (j, copies) = match find_plan(data, entry) {
                Some((plan, copies)) => {
                    execute(data, &plan);
                    let Some(j) = data.kuna_latch_blocks.pop() else { break };
                    (j, copies)
                }
                None if entry => {
                    let Some(s) = find_sink(data) else { break };
                    execute_sink(data, &s);
                    (s.j, Some((s.e, s.g)))
                }
                None => break,
            };
            data.kuna_test_blocks.push(j);
            for c in copies.map(|(e, g)| [e, g]).into_iter().flatten() {
                if emptied(data, c, j) {
                    data.remove_do_nothing_block(c).expect("testjoin: remove an emptied copy");
                }
            }
            joins += 1;
        }
        data.kuna_latch_joins += joins as u32;
        data.kuna_test_joins += joins as u32;
        self.base_mut().count += joins as i32;
        0
    }
}

/// A copy whose whole block moved into `j`: only MULTIEQUALs are left and it falls
/// into `j` alone, and no block that reaches it already branches to `j`.
fn emptied(data: &Funcdata, c: BlockId, j: BlockId) -> bool {
    let g = data.bblocks_ref();
    let b = g.block(c);
    if b.size_out() != 1 || b.get_out(0) != j || b.size_in() == 0 || b.is_entry_point() {
        return false;
    }
    if (0..b.size_in()).any(|i| {
        let p = b.get_in(i);
        p == c || (0..g.block(p).size_out()).any(|k| g.block(p).get_out(k) == j)
    }) {
        return false;
    }
    let mut op = data.bb_op_head(c);
    while let Some(o) = op {
        op = data.bb_op_next(o);
        if !matches!(data.obank().get(o).unwrap().code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_BRANCH) {
            return false;
        }
    }
    true
}

/// The ops of `bl` but its MULTIEQUALs and its BRANCH, in execution order.
fn body_ops(data: &Funcdata, bl: BlockId) -> Vec<OpId> {
    bb_ops(data, bl)
        .into_iter()
        .filter(|&o| !matches!(data.obank().get(o).unwrap().code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_BRANCH))
        .collect()
}

/// A loop entered at its test after an earlier join took only the test's branch:
/// the test `j` has two predecessors that fall into it, `e` on a cycle through `j`
/// and `g` in front of that loop, and every op of `e` is a copy of one of the last
/// ops of `g`.  `ops_g[k]` and `ops_e[k]` correspond, in execution order.
struct Sink {
    j: BlockId,
    e: BlockId,
    g: BlockId,
    ops_g: Vec<OpId>,
    ops_e: Vec<OpId>,
}

/// The first test that a [`Sink`] makes the one entry of its loop.
fn find_sink(data: &Funcdata) -> Option<Sink> {
    let graph = data.bblocks_ref();
    let root = graph.root?;
    let n = graph.block(root).get_size();
    for i in 0..n {
        let g = data.bblocks_ref();
        let j = g.block(root).get_block(i);
        let jb = g.block(j);
        if jb.size_in() != 2 || jb.size_out() != 2 {
            continue;
        }
        if data.bb_op_tail(j).and_then(|t| data.obank().get(t)).map(|o| o.code()) != Some(OpCode::CPUI_CBRANCH) {
            continue;
        }
        let (p, q) = (jb.get_in(0), jb.get_in(1));
        if p == q || p == j || q == j {
            continue;
        }
        for (e, before) in [(p, q), (q, p)] {
            // `e` is entered from inside the loop and from outside it.
            let eb = g.block(e);
            if eb.size_out() != 1 || g.block(before).size_out() != 1 || eb.is_entry_point() || eb.size_in() < 2 {
                continue;
            }
            // `e` must go once its ops move: none of its predecessors already branches to `j`.
            if (0..eb.size_in()).any(|k| {
                let pr = eb.get_in(k);
                pr == e || (0..g.block(pr).size_out()).any(|m| g.block(pr).get_out(m) == j)
            }) {
                continue;
            }
            let Some(s) = match_tails(data, j, e, before) else { continue };
            // `e` is a second way into the loop: the function reaches it without `j`.
            if reaches(data, e, e) && !reaches(data, e, before) && entered_outside(data, e, &[j]) {
                return Some(s);
            }
        }
    }
    None
}

/// Pair every op of `e` with one of the last ops of `g` (up to [`MAX_SINK_SKIPS`]
/// side-effect-free ops of `g` stepped over), with [`match_copies`]'s identity rule.
fn match_tails(data: &Funcdata, j: BlockId, e: BlockId, g: BlockId) -> Option<Sink> {
    let ops_e = body_ops(data, e);
    if ops_e.is_empty() {
        return None;
    }
    let all_g = body_ops(data, g);
    let mut ig = all_g.len();
    let mut pairs: Vec<(OpId, OpId)> = Vec::new();
    let mut skipped: Vec<OpId> = Vec::new();
    for &oe in ops_e.iter().rev() {
        loop {
            if ig == 0 {
                return None;
            }
            let og = all_g[ig - 1];
            ig -= 1;
            if shape(data, og, oe, false).is_ok() {
                pairs.push((og, oe));
                break;
            }
            if skipped.len() < MAX_SINK_SKIPS && pure(data, og) {
                skipped.push(og);
                continue;
            }
            return None;
        }
    }
    pairs.reverse();
    let pos_g: BTreeMap<OpId, usize> = pairs.iter().enumerate().map(|(k, p)| (p.0, k)).collect();
    let pos_e: BTreeMap<OpId, usize> = pairs.iter().enumerate().map(|(k, p)| (p.1, k)).collect();
    let def = |v: VarnodeId, pos: &BTreeMap<OpId, usize>| data.vbank().get(v).unwrap().get_def().and_then(|d| pos.get(&d).copied());
    for &(og, oe) in &pairs {
        let (pg, pe) = (data.obank().get(og).unwrap(), data.obank().get(oe).unwrap());
        for s in 0..pg.num_input() {
            let (vg, ve) = (pg.get_in(s).unwrap(), pe.get_in(s).unwrap());
            if vg == ve {
                continue;
            }
            let (dg, de) = (def(vg, &pos_g), def(ve, &pos_e));
            if dg.is_some() || de.is_some() {
                if dg != de {
                    return None;
                }
                continue;
            }
            let (xg, xe) = (data.vbank().get(vg).unwrap(), data.vbank().get(ve).unwrap());
            if xg.is_constant() && xe.is_constant() && xg.get_offset() == xe.get_offset() && xg.get_size() == xe.get_size() {
                continue;
            }
            if xg.is_constant() || xe.is_constant() || xg.get_size() != xe.get_size() {
                return None;
            }
            if pg.code() == OpCode::CPUI_LOAD && s == 1 && !same_register(data, vg, ve) {
                return None;
            }
            if (storage_matters(data, vg) || storage_matters(data, ve)) && !(same_storage(data, vg, ve) && xg.is_free() && xe.is_free()) {
                return None;
            }
        }
    }
    // A stepped-over op stays in front of the run: it may not read the run, and the
    // run may not read storage outside SSA form.
    for &x in &skipped {
        let px = data.obank().get(x).unwrap();
        if (0..px.num_input()).any(|s| def(px.get_in(s).unwrap(), &pos_g).is_some()) {
            return None;
        }
    }
    if !skipped.is_empty()
        && pairs.iter().any(|&(og, oe)| {
            [og, oe].iter().any(|&o| {
                let p = data.obank().get(o).unwrap();
                (0..p.num_input()).any(|s| {
                    let v = data.vbank().get(p.get_in(s).unwrap()).unwrap();
                    v.is_free() && !v.is_constant() && !v.is_annotation()
                })
            })
        })
    {
        return None;
    }
    // Run outputs are read only by the run and by `j`'s MULTIEQUALs, which must
    // select the corresponding outputs of both copies.
    let jb = data.bblocks_ref().block(j);
    let (sg, se) = (jb.get_in_index(g), jb.get_in_index(e));
    for &(og, oe) in &pairs {
        for (o, pos) in [(og, &pos_g), (oe, &pos_e)] {
            let Some(w) = data.obank().get(o).unwrap().get_out() else { continue };
            for d in data.vbank().get(w).unwrap().descend_iter() {
                if pos.contains_key(&d) {
                    continue;
                }
                let dop = data.obank().get(d).unwrap();
                if dop.code() != OpCode::CPUI_MULTIEQUAL || dop.get_parent() != Some(j) {
                    return None;
                }
                let og_out = data.obank().get(og).unwrap().get_out();
                let oe_out = data.obank().get(oe).unwrap().get_out();
                if dop.get_in(sg) != og_out || dop.get_in(se) != oe_out {
                    return None;
                }
            }
        }
    }
    Some(Sink { j, e, g, ops_g: pairs.iter().map(|p| p.0).collect(), ops_e: pairs.iter().map(|p| p.1).collect() })
}

/// Move `g`'s run to the top of `j`, behind a new MULTIEQUAL for each input the
/// copies differ in; `j`'s MULTIEQUALs of the two copies' outputs read the moved
/// op instead; `e`'s run is deleted.
fn execute_sink(data: &mut Funcdata, s: &Sink) {
    let (sg, se) = {
        let jb = data.bblocks_ref().block(s.j);
        (jb.get_in_index(s.g), jb.get_in_index(s.e))
    };
    let pos_g: BTreeMap<OpId, usize> = s.ops_g.iter().enumerate().map(|(k, &o)| (o, k)).collect();
    let addr = data.obank().get(s.ops_g[0]).unwrap().get_addr().clone();
    let mut merged: BTreeMap<(VarnodeId, VarnodeId), VarnodeId> = BTreeMap::new();
    for (&og, &oe) in s.ops_g.iter().zip(s.ops_e.iter()) {
        let n = data.obank().get(og).unwrap().num_input();
        for slot in 0..n {
            let vg = data.obank().get(og).unwrap().get_in(slot).unwrap();
            let ve = data.obank().get(oe).unwrap().get_in(slot).unwrap();
            let in_run = data.vbank().get(vg).unwrap().get_def().is_some_and(|d| pos_g.contains_key(&d));
            let consts = data.vbank().get(vg).unwrap().is_constant() && data.vbank().get(ve).unwrap().is_constant();
            if vg == ve || in_run || consts {
                continue;
            }
            // A MULTIEQUAL of `j` that already selects the two values is the merge.
            let existing = bb_ops(data, s.j).into_iter().find_map(|o| {
                let p = data.obank().get(o).unwrap();
                (p.code() == OpCode::CPUI_MULTIEQUAL && p.get_in(sg) == Some(vg) && p.get_in(se) == Some(ve))
                    .then(|| p.get_out())
                    .flatten()
            });
            let v = match merged.get(&(vg, ve)).copied().or(existing) {
                Some(v) => v,
                None => {
                    let multi = data.new_op(2, addr.clone());
                    data.op_set_opcode(multi, crate::typeop::type_op_for(OpCode::CPUI_MULTIEQUAL));
                    let (size, saddr, keep) = {
                        let (xg, xe) = (data.vbank().get(vg).unwrap(), data.vbank().get(ve).unwrap());
                        let same = xg.get_addr() == xe.get_addr() && xg.get_size() == xe.get_size();
                        let internal = xg.get_space().get_type() == spacetype::IPTR_INTERNAL;
                        (xg.get_size(), xg.get_addr().clone(), same && !internal)
                    };
                    let out = if keep {
                        data.new_varnode_out(size, &saddr, multi).expect("testjoin: newVarnodeOut")
                    } else {
                        data.new_unique_out(size, multi).expect("testjoin: newUniqueOut")
                    };
                    data.op_set_input(multi, vg, sg).expect("testjoin: opSetInput");
                    data.op_set_input(multi, ve, se).expect("testjoin: opSetInput");
                    data.op_insert_begin(multi, s.j);
                    merged.insert((vg, ve), out);
                    out
                }
            };
            data.op_set_input(og, v, slot).expect("testjoin: opSetInput");
        }
    }
    let mut prev: Option<OpId> = None;
    for &og in &s.ops_g {
        data.op_uninsert(og);
        match prev {
            None => data.op_insert_begin(og, s.j),
            Some(p) => data.op_insert_after(og, p),
        }
        prev = Some(og);
    }
    let phis: Vec<(OpId, VarnodeId)> = bb_ops(data, s.j)
        .into_iter()
        .filter_map(|o| {
            let p = data.obank().get(o).unwrap();
            if p.code() != OpCode::CPUI_MULTIEQUAL {
                return None;
            }
            let vg = p.get_in(sg)?;
            data.vbank().get(vg).unwrap().get_def().filter(|d| pos_g.contains_key(d)).map(|_| (o, vg))
        })
        .collect();
    for (phi, vg) in phis {
        let out = data.obank().get(phi).unwrap().get_out().unwrap();
        data.total_replace(out, vg).expect("testjoin: totalReplace");
        data.op_destroy(phi);
    }
    for &oe in s.ops_e.iter().rev() {
        data.op_destroy(oe);
    }
}

/// Whether `to` is reachable from `from` along at least one edge.
fn reaches(data: &Funcdata, from: BlockId, to: BlockId) -> bool {
    let g = data.bblocks_ref();
    let mut seen = BTreeSet::new();
    let mut work: Vec<BlockId> = (0..g.block(from).size_out()).map(|i| g.block(from).get_out(i)).collect();
    while let Some(x) = work.pop() {
        if x == to {
            return true;
        }
        if seen.insert(x) {
            work.extend((0..g.block(x).size_out()).map(|i| g.block(x).get_out(i)));
        }
    }
    false
}

/// Whether the function reaches `e` along a path through none of `avoid`.
fn entered_outside(data: &Funcdata, e: BlockId, avoid: &[BlockId]) -> bool {
    let g = data.bblocks_ref();
    let Some(root) = g.root else { return false };
    let rb = g.block(root);
    let mut seen = BTreeSet::new();
    let mut work: Vec<BlockId> =
        (0..rb.get_size()).map(|i| rb.get_block(i)).filter(|&b| g.block(b).is_entry_point() && !avoid.contains(&b)).collect();
    while let Some(x) = work.pop() {
        if x == e {
            return true;
        }
        if seen.insert(x) {
            let xb = g.block(x);
            work.extend((0..xb.size_out()).map(|i| xb.get_out(i)).filter(|o| !avoid.contains(o)));
        }
    }
    false
}

/// The copy a join enters a loop through: every op of `e` but its MULTIEQUALs is in
/// `e`'s run, so the join empties it; `e` has two or more predecessors and lies
/// on a cycle; the other copy `g` is not reachable from `e`, so `g` runs in front
/// of that loop; and the function reaches `e` without passing either target, so
/// `e` is a second way into the loop.  Returns `(e, g)`.
fn entry_copy(data: &Funcdata, plan: &Plan) -> Option<(BlockId, BlockId)> {
    for (e, g, run) in [(plan.b, plan.a, &plan.ops_b), (plan.a, plan.b, &plan.ops_a)] {
        let mut op = data.bb_op_head(e);
        let mut whole = true;
        while let Some(o) = op {
            op = data.bb_op_next(o);
            if data.obank().get(o).unwrap().code() != OpCode::CPUI_MULTIEQUAL && !run.contains(&o) {
                whole = false;
                break;
            }
        }
        let eb = data.bblocks_ref().block(e);
        let targets = [eb.get_out(0), eb.get_out(1)];
        if whole && eb.size_in() >= 2 && reaches(data, e, e) && !reaches(data, e, g) && entered_outside(data, e, &targets) {
            return Some((e, g));
        }
    }
    None
}

/// The first pair of blocks that end in a test to the same two targets and join,
/// with, under `testjoin entry`, the copy the join enters a loop through and the
/// other copy ([`entry_copy`]).  Each block `A` is paired with the other
/// predecessors of its target that has fewer in-edges.
fn find_plan(data: &Funcdata, entry: bool) -> Option<(Plan, Option<(BlockId, BlockId)>)> {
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
            // Loads through one register join only where that gives a loop one entry.
            if entry {
                if let Ok(plan) = match_copies_with(data, None, a, b, true) {
                    if let Some(copies) = entry_copy(data, &plan) {
                        return Some((plan, Some(copies)));
                    }
                }
            }
            if let Ok(plan) = match_copies(data, None, a, b) {
                let copies = if entry { entry_copy(data, &plan) } else { None };
                return Some((plan, copies));
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "kuna_testjoin/tests.rs"]
mod tests;
