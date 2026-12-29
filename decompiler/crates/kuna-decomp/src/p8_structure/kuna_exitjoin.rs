//! (kuna `exitjoin`) Give a loop's exits one return block.
//!
//! A loop whose exits all reach the same `return` structures as a loop with a
//! condition or a `break`, followed by the return.  When an exit reaches a return
//! block of its own -- one the compiler emitted itself (gcc duplicates a small
//! epilogue per path at -O2), or one `returndup`, `earlyreturn`, `switchreturn` or
//! the return shapes split off -- the structurer folds that private return into the
//! loop as `if (c) return;`, and the loop prints as `while( true )` with no exit of
//! its own; a rotated loop's guard skip path no longer meets its exit either, so
//! `looptest` cannot drop the guard.
//!
//! Only loops whose exits all end the function count: a strongly connected
//! component of the block graph with a cycle and no edge to a block that has a
//! successor.  The loop group of a return block `R` is its in-edges that leave
//! one such loop plus the edges of that loop's guards (a two-way block outside
//! every loop whose other arm runs into the loop through blocks of one entry and
//! one exit that neither call nor store, at a block that does not itself return
//! what the guard returns), restricted to the largest set that returns the same
//! value.  `keep` leaves such a group of two or more edges on one block when the
//! return duplicators split `R` ([`kept_preds`]).  `on` also joins, once per
//! function before the return duplicators run, the return blocks such edges reach
//! when they are the same code: a RETURN over the same values after only COPYs
//! into the same storage, with no predecessor in common ([`ActionExitJoin`]).  A
//! COPY whose input differs between the two (heritage's `glob = glob` return
//! copies of a global the paths last wrote differently) reads a MULTIEQUAL of the
//! two inputs.  Every predecessor still runs the same COPYs and reaches a RETURN
//! of the same values: a value defined outside both blocks dominates every
//! predecessor of either, and the MULTIEQUAL gives each edge the input its path
//! copied before.

use std::collections::BTreeMap;

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::block::block_flags;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::p8_structure::kuna_volatileshape as vs;
use kuna_base::address::Address;
use crate::funcdata::Funcdata;

/// The `exitjoin` option value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ExitJoin {
    /// The return duplicators split every edge as before.
    #[default]
    Off,
    /// Keep a loop's exit edges to one return block together.
    Keep,
    /// `keep`, and join the identical return blocks a loop's exits reach.
    On,
}

/// The `exitjoin off|keep|on` option.
pub struct OptionExitJoin;

impl OptionExitJoin {
    pub const NAME: &'static str = "exitjoin";

    pub fn apply(&self, p1: &str) -> KunaResult<(ExitJoin, String)> {
        let (mode, prop) = match p1 {
            "off" => (ExitJoin::Off, "off"),
            "keep" => (ExitJoin::Keep, "keep (shared returns keep a loop's exits together)"),
            "on" | "" => (ExitJoin::On, "on"),
            _ => return Err(KunaError::parse("exitjoin takes off, keep or on")),
        };
        Ok((mode, format!("Loop exit return join turned {prop}")))
    }
}

/// The cyclic strongly connected components of the block graph, by block index.
pub(crate) struct Loops {
    comp: Vec<usize>,
    cyclic: Vec<bool>,
    /// Per component: an edge leaves it for a block with a successor.
    open: Vec<bool>,
}

const UNSEEN: usize = usize::MAX;

impl Loops {
    /// Tarjan's walk over the blocks reached from the first block.
    pub(crate) fn new(fd: &Funcdata) -> Option<Loops> {
        let g = fd.bblocks_ref();
        let root = g.root?;
        let n = g.block(root).get_size() as usize;
        if n == 0 {
            return None;
        }
        let blocks: Vec<BlockId> = (0..n).map(|i| g.block(root).get_block(i as int4)).collect();
        if blocks.iter().enumerate().any(|(i, &b)| g.block(b).get_index() as usize != i) {
            return None;
        }
        let succ = |v: usize, e: int4| g.block(g.block(blocks[v]).get_out(e)).get_index() as usize;
        let mut order = vec![UNSEEN; n];
        let mut low = vec![0usize; n];
        let mut comp = vec![UNSEEN; n];
        let mut cyclic = vec![false; n];
        let mut stack: Vec<usize> = Vec::new();
        let mut walk: Vec<(usize, int4)> = Vec::new();
        let mut next = 0usize;
        order[0] = next;
        low[0] = next;
        next += 1;
        stack.push(0);
        walk.push((0, 0));
        while let Some(&(v, e)) = walk.last() {
            if e < g.block(blocks[v]).size_out() {
                walk.last_mut().expect("walk top").1 += 1;
                let w = succ(v, e);
                if order[w] == UNSEEN {
                    order[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    walk.push((w, 0));
                } else if comp[w] == UNSEEN {
                    low[v] = low[v].min(order[w]);
                }
                continue;
            }
            walk.pop();
            if let Some(&(p, _)) = walk.last() {
                low[p] = low[p].min(low[v]);
            }
            if low[v] != order[v] {
                continue;
            }
            let mut members = Vec::new();
            while let Some(w) = stack.pop() {
                comp[w] = v;
                members.push(w);
                if w == v {
                    break;
                }
            }
            let mut cyc = members.len() > 1;
            if !cyc {
                cyc = (0..g.block(blocks[v]).size_out()).any(|e| succ(v, e) == v);
            }
            cyclic[v] = cyc;
        }
        let mut open = vec![false; n];
        for v in 0..n {
            let c = comp[v];
            if c == UNSEEN || !cyclic[c] {
                continue;
            }
            for e in 0..g.block(blocks[v]).size_out() {
                let w = succ(v, e);
                if comp[w] != c && g.block(blocks[w]).size_out() > 0 {
                    open[c] = true;
                }
            }
        }
        Some(Loops { comp, cyclic, open })
    }

    /// The loop (component id) block `b` lies on, if it lies on a cycle and
    /// every edge out of it reaches a block with no successor (a return or a
    /// call that does not return): a loop whose exits all end the function.
    pub(crate) fn loop_of(&self, fd: &Funcdata, b: BlockId) -> Option<usize> {
        self.cycle_of(fd, b).filter(|&c| !self.open[c])
    }

    /// The component of block `b`, if it lies on a cycle.
    pub(crate) fn cycle_of(&self, fd: &Funcdata, b: BlockId) -> Option<usize> {
        let i = fd.bblocks_ref().block(b).get_index();
        let c = *self.comp.get(usize::try_from(i).ok()?)?;
        (c != UNSEEN && self.cyclic[c]).then_some(c)
    }

    /// The closed loop edge `p -> r` leaves (true), or the closed loop `p`
    /// guards (false); `None` for any other edge.
    fn edge_loop(&self, fd: &Funcdata, p: BlockId, r: BlockId) -> Option<(usize, bool)> {
        match self.cycle_of(fd, p) {
            Some(c) => (!self.open[c]).then_some((c, true)),
            None => self.guarded_loop(fd, p, r).map(|l| (l, false)),
        }
    }

    /// The loop a guard `p` (outside every loop, two arms, one of them to `r`)
    /// enters through its other arm, past at most four blocks of one entry and
    /// one exit that neither call nor store, at a block that does not itself
    /// return what `r` returns.  A test in front of a call or a store is the
    /// source's own `if`, and a loop that tests at its head the way its guard
    /// does has no rotated test for the guard to repeat.
    fn guarded_loop(&self, fd: &Funcdata, p: BlockId, r: BlockId) -> Option<usize> {
        let g = fd.bblocks_ref();
        let pb = g.block(p);
        if pb.size_out() != 2 || pb.is_switch_out() {
            return None;
        }
        let mut cur = if pb.get_out(0) == r { pb.get_out(1) } else { pb.get_out(0) };
        if cur == r {
            return None;
        }
        for _ in 0..5 {
            let cb = g.block(cur);
            if let Some(l) = self.loop_of(fd, cur) {
                let head = (0..cb.size_out()).any(|i| same_return(fd, cb.get_out(i), r));
                return (!head).then_some(l);
            }
            if cb.size_in() != 1 || cb.size_out() != 1 || has_effect(fd, cur) {
                return None;
            }
            cur = cb.get_out(0);
        }
        None
    }
}

/// Whether block `b` calls or stores.
fn has_effect(fd: &Funcdata, b: BlockId) -> bool {
    fd.bb_ops(b).iter().any(|&o| {
        fd.obank().get(o).is_some_and(|op| {
            matches!(vs::shape_code(fd, op), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_STORE)
        })
    })
}

/// Whether blocks `a` and `b` are both returns of the same values.
fn same_return(fd: &Funcdata, a: BlockId, b: BlockId) -> bool {
    if a == b {
        return true;
    }
    let (Some(x), Some(y)) = (return_of(fd, a), return_of(fd, b)) else { return false };
    let (Some(x), Some(y)) = (fd.obank().get(x), fd.obank().get(y)) else { return false };
    x.num_input() == y.num_input()
        && (0..x.num_input()).all(|i| match (x.get_in(i), y.get_in(i)) {
            (Some(u), Some(v)) => same_value(fd, u, v),
            _ => false,
        })
}

/// The RETURN op ending block `b`, when it has no halt type.
fn return_of(fd: &Funcdata, b: BlockId) -> Option<OpId> {
    let op = fd.bb_op_tail(b)?;
    let o = fd.obank().get(op)?;
    (o.code() == OpCode::CPUI_RETURN && !o.is_dead() && o.get_halt_type() == 0).then_some(op)
}

/// Whether two varnodes are the same value: one varnode, or equal constants.
fn same_value(fd: &Funcdata, a: VarnodeId, b: VarnodeId) -> bool {
    if a == b {
        return true;
    }
    let (Some(x), Some(y)) = (fd.vbank().get(a), fd.vbank().get(b)) else { return false };
    x.is_constant() && y.is_constant() && x.get_size() == y.get_size() && x.get_offset() == y.get_offset()
}

/// The value return block `r` returns over in-edge `i`: the edge's input of a
/// MULTIEQUAL in `r` that the RETURN reads, otherwise what the RETURN reads.
/// `None` for a void return.
fn edge_value(fd: &Funcdata, r: BlockId, i: int4) -> Option<VarnodeId> {
    let ret = fd.obank().get(return_of(fd, r)?)?;
    if ret.num_input() < 2 {
        return None;
    }
    let v = ret.get_in(1)?;
    let def = fd.vbank().get(v)?.get_def().and_then(|d| fd.obank().get(d));
    match def {
        Some(d) if d.code() == OpCode::CPUI_MULTIEQUAL && d.get_parent() == Some(r) => d.get_in(i),
        _ => Some(v),
    }
}

/// The predecessors of shared return block `r` that stay on it when a return
/// duplicator splits it: the largest same-value set of edges that leave one loop
/// or enter that loop's guard, when it has two or more edges and one loop exit.
pub(crate) fn kept_preds(fd: &Funcdata, loops: &Loops, r: BlockId) -> Vec<BlockId> {
    let g = fd.bblocks_ref();
    let rb = g.block(r);
    let n = rb.size_in();
    if n < 2 || crate::p8_structure::kuna_o0returns::recorded(fd, r) {
        return Vec::new();
    }
    // Per loop: (exit edges, guard edges).
    let mut groups: BTreeMap<usize, (Vec<int4>, Vec<int4>)> = BTreeMap::new();
    for i in 0..n {
        match loops.edge_loop(fd, rb.get_in(i), r) {
            Some((l, true)) => groups.entry(l).or_default().0.push(i),
            Some((l, false)) => groups.entry(l).or_default().1.push(i),
            None => {}
        }
    }
    let mut best: Vec<int4> = Vec::new();
    for (exits, guards) in groups.values() {
        if exits.is_empty() {
            continue;
        }
        // Partition by returned value; the set must hold an exit.
        let all: Vec<int4> = exits.iter().chain(guards.iter()).copied().collect();
        let vals: Vec<Option<VarnodeId>> = all.iter().map(|&i| edge_value(fd, r, i)).collect();
        for (k, &i) in all.iter().enumerate() {
            if !exits.contains(&i) {
                continue;
            }
            let same: Vec<int4> = all
                .iter()
                .zip(vals.iter())
                .filter(|(_, v)| match (v, &vals[k]) {
                    (None, None) => true,
                    (Some(a), Some(b)) => same_value(fd, *a, *b),
                    _ => false,
                })
                .map(|(&j, _)| j)
                .collect();
            if same.len() > best.len() {
                best = same;
            }
        }
    }
    if best.len() < 2 {
        return Vec::new();
    }
    best.iter().map(|&i| rb.get_in(i)).collect()
}

/// Whether `b` is a return block the join may take: a RETURN with no halt type,
/// after COPYs only, no successor, and not the entry or a stack scope boundary.
fn bare_return(fd: &Funcdata, b: BlockId) -> bool {
    let bb = fd.bblocks_ref().block(b);
    if bb.size_out() != 0 || bb.get_flags() & block_flags::f_stack_scope_boundary != 0 || bb.is_entry_point() {
        return false;
    }
    let Some(ret) = return_of(fd, b) else { return false };
    fd.bb_ops(b).iter().all(|&o| o == ret || fd.obank().get(o).is_some_and(|op| op.code() == OpCode::CPUI_COPY))
}

/// The COPYs of bare return block `b` by output storage, when each is a copy no
/// op reads, into storage no other COPY of the block writes.
fn copies(fd: &Funcdata, b: BlockId) -> Option<BTreeMap<(Address, int4), (OpId, VarnodeId)>> {
    let mut out = BTreeMap::new();
    for o in fd.bb_ops(b) {
        let op = fd.obank().get(o)?;
        if op.code() != OpCode::CPUI_COPY {
            continue;
        }
        let w = fd.vbank().get(op.get_out()?)?;
        if !w.has_no_descend() {
            return None;
        }
        if out.insert((w.get_addr().clone(), w.get_size()), (o, op.get_in(0)?)).is_some() {
            return None;
        }
    }
    Some(out)
}

/// How bare return block `drop` joins `keep`: `Some` when both RETURN the same
/// values and write the same storage by COPY, with, per COPY whose input differs
/// (two versions of the storage the COPY writes), the COPY of `keep` and the
/// input `drop` gives it.
fn join_plan(fd: &Funcdata, keep: BlockId, drop: BlockId) -> Option<Vec<(OpId, VarnodeId)>> {
    let x = fd.obank().get(return_of(fd, keep)?)?;
    let y = fd.obank().get(return_of(fd, drop)?)?;
    if x.num_input() != y.num_input() {
        return None;
    }
    for i in 0..x.num_input() {
        if !same_value(fd, x.get_in(i)?, y.get_in(i)?) {
            return None;
        }
    }
    let (ck, cd) = (copies(fd, keep)?, copies(fd, drop)?);
    if ck.len() != cd.len() {
        return None;
    }
    let mut phis = Vec::new();
    for (key, &(kop, kin)) in &ck {
        let &(_, din) = cd.get(key)?;
        if same_value(fd, kin, din) {
            continue;
        }
        let (u, v) = (fd.vbank().get(kin)?, fd.vbank().get(din)?);
        // A volatile location (MMIO) may not be re-stored with the value it held.
        if u.is_constant()
            || v.is_constant()
            || u.is_volatile()
            || v.is_volatile()
            || *u.get_addr() != key.0
            || *v.get_addr() != key.0
            || u.get_size() != v.get_size()
        {
            return None;
        }
        phis.push((kop, din));
    }
    Some(phis)
}

/// One join: the edges of every block of `drops` move to `keep`, and each listed
/// COPY of `keep` reads a MULTIEQUAL of its own input and theirs.
struct Join {
    keep: BlockId,
    /// Each joined block with its plan: the COPYs of `keep` whose input it
    /// gives a different version of.
    drops: Vec<(BlockId, Vec<(OpId, VarnodeId)>)>,
}

/// The joins of bare return blocks one loop's exits or guards reach that are the
/// same code with no predecessor in common.
fn joins(fd: &Funcdata, loops: &Loops) -> Vec<Join> {
    let g = fd.bblocks_ref();
    let Some(root) = g.root else { return Vec::new() };
    // Per loop, the bare return blocks its exits and guards reach.
    let mut reach: BTreeMap<usize, (Vec<BlockId>, bool)> = BTreeMap::new();
    for k in 0..g.block(root).get_size() {
        let r = g.block(root).get_block(k);
        if !bare_return(fd, r) || crate::p8_structure::kuna_o0returns::recorded(fd, r) {
            continue;
        }
        let rb = g.block(r);
        for i in 0..rb.size_in() {
            let Some((l, exit)) = loops.edge_loop(fd, rb.get_in(i), r) else { continue };
            let e = reach.entry(l).or_default();
            if !e.0.contains(&r) {
                e.0.push(r);
            }
            e.1 |= exit;
        }
    }
    let mut out: Vec<Join> = Vec::new();
    let mut used: Vec<BlockId> = Vec::new();
    for (rets, has_exit) in reach.values() {
        if !has_exit || rets.len() < 2 {
            continue;
        }
        for (a, &keep) in rets.iter().enumerate() {
            if used.contains(&keep) {
                continue;
            }
            let mut drops: Vec<(BlockId, Vec<(OpId, VarnodeId)>)> = Vec::new();
            for &drop in &rets[a + 1..] {
                if used.contains(&drop) {
                    continue;
                }
                // No predecessor in common with `keep` or a block already joined
                // to it: all of them end up as in-edges of `keep`.
                let db = g.block(drop);
                let shares = |b: BlockId| (0..db.size_in()).any(|i| g.block(b).get_in_index(db.get_in(i)) >= 0);
                if shares(keep) || drops.iter().any(|&(b, _)| shares(b)) {
                    continue;
                }
                let Some(phis) = join_plan(fd, keep, drop) else { continue };
                used.push(drop);
                drops.push((drop, phis));
            }
            if !drops.is_empty() {
                used.push(keep);
                out.push(Join { keep, drops });
            }
        }
    }
    out
}

/// Move the in-edges of every block of `j.drops` to `j.keep` and merge the COPY
/// inputs that differ. One MULTIEQUAL per COPY takes an input for every in-edge
/// `keep` ends up with, whichever joined block the edge came from.
fn apply_join(fd: &mut Funcdata, j: &Join) -> KunaResult<()> {
    // The predecessors that move, with the index of the block they leave.
    let mut moved: Vec<(BlockId, usize)> = Vec::new();
    for (d, &(drop, _)) in j.drops.iter().enumerate() {
        let from: Vec<BlockId> = {
            let db = fd.bblocks_ref().block(drop);
            (0..db.size_in()).map(|i| db.get_in(i)).collect()
        };
        for p in from {
            fd.bblocks_mut().switch_edge(p, drop, j.keep);
            moved.push((p, d));
        }
    }
    let preds: Vec<BlockId> = {
        let kb = fd.bblocks_ref().block(j.keep);
        (0..kb.size_in()).map(|i| kb.get_in(i)).collect()
    };
    let mut kops: Vec<OpId> = Vec::new();
    for (_, phis) in &j.drops {
        for &(kop, _) in phis {
            if !kops.contains(&kop) {
                kops.push(kop);
            }
        }
    }
    let start = fd.bb_op_head(j.keep).and_then(|o| fd.obank().get(o)).map(|o| o.get_addr().clone());
    for kop in kops {
        let kin = fd.obank().get(kop).and_then(|o| o.get_in(0)).ok_or_else(|| KunaError::lowlevel("exitjoin: copy input"))?;
        let (addr, size) = {
            let v = fd.vbank().get(kin).ok_or_else(|| KunaError::lowlevel("exitjoin: stale input"))?;
            (v.get_addr().clone(), v.get_size())
        };
        // A joined block the plan does not list for this COPY gives it `kin`.
        let ins: Vec<VarnodeId> = preds
            .iter()
            .map(|p| {
                moved
                    .iter()
                    .find(|(m, _)| m == p)
                    .and_then(|&(_, d)| j.drops[d].1.iter().find(|&&(k, _)| k == kop))
                    .map_or(kin, |&(_, din)| din)
            })
            .collect();
        let pc = start.clone().unwrap_or_else(|| addr.clone());
        let phi = fd.new_op(ins.len() as int4, pc);
        fd.op_set_opcode(phi, crate::typeop::type_op_for(OpCode::CPUI_MULTIEQUAL));
        let out = fd.new_varnode_out(size, &addr, phi)?;
        fd.op_set_all_input(phi, &ins)?;
        fd.op_insert_begin(phi, j.keep);
        fd.op_set_input(kop, out, 0)?;
    }
    Ok(())
}

/// Join the identical return blocks a loop's exits reach (`exitjoin on`).
pub struct ActionExitJoin {
    base: ActionBase,
}

impl ActionExitJoin {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionExitJoin {
            base: ActionBase::new(crate::action::ruleflags::rule_onceperfunc, "exitjoin", g),
        })
    }
}

impl Action for ActionExitJoin {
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
        Some(Box::new(ActionExitJoin { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if data.get_arch().exit_join != ExitJoin::On {
            return 0;
        }
        let Some(loops) = Loops::new(data) else { return 0 };
        let todo = joins(data, &loops);
        if todo.is_empty() {
            return 0;
        }
        let mut joined = 0;
        for j in &todo {
            if apply_join(data, j).is_err() {
                break;
            }
            joined += j.drops.len() as i32;
        }
        data.structure_reset();
        if data.remove_unreachable_blocks(false, true).is_err() {
            return 0;
        }
        let name = data.get_name().to_string();
        data.warning_header(&format!("exitjoin: joined {joined} loop exit return(s) in {name}"));
        self.base_mut().count += joined;
        0
    }
}
