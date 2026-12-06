//! (kuna `tailmerge`) Merge the copies of a tail call an optimizing compiler
//! made for each path that reaches it.
//!
//! gcc `-O2` duplicates a function's final call into every block that reaches
//! it: the source `if (a) f(); else g(); unlock(p);` compiles to two blocks that
//! each end in `jmp unlock`. Structuring kept one call per path, so the
//! function printed `if (a) { f(); unlock(p); return; } g(); unlock(p);` and
//! lost the shape the source has.
//!
//! [`ActionTailMerge`] runs once on the raw p-code, before heritage and before
//! `ActionFuncLink` gives a call its trials. A tail call there is a block ending
//! in a direct `CALL` whose one successor holds only the `RETURN` the flow
//! planted at the same address. Two of them to the same callee run the same
//! instruction on whatever machine state reaches them, so one `CALL`/`RETURN`
//! block reached from each former site computes the same program; heritage then
//! joins the differing argument registers with MULTIEQUALs.
//!
//! A source that passes different arguments on each path usually wrote a call
//! in each branch, so under `on` [`ActionTailMergeSplit`] checks each merged
//! call once prototype recovery has settled it. When an argument still reads a
//! MULTIEQUAL of the join, the function is decompiled again with that callee's
//! copies left apart, exactly as under `off`. An argument that is, path by path, the value
//! of a global whose own MULTIEQUAL sits in the join reads the global instead
//! and stays merged (`if (!g) g = make(); use(g);`). A join too wide to check
//! is kept apart too: a merge stays only where every path passes the same
//! arguments. `all` keeps every merge.

use std::collections::BTreeMap;

use kuna_base::error::{KunaError, KunaResult};
use kuna_num::opcodes::OpCode;

use kuna_base::address::Address;
use kuna_base::types::int4;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// One tail-call site: the block ending in its `CALL`, and the block holding
/// only the `RETURN` the flow planted after it.
#[derive(Clone, Copy)]
struct Site {
    block: BlockId,
    call: OpId,
    retblock: BlockId,
    ret: OpId,
}

/// The tail-call site `call` heads: a direct call that ends its block, whose
/// one successor holds only a `RETURN` at the call's address and is entered
/// only from it.
fn tail_site(data: &Funcdata, call: OpId) -> Option<Site> {
    let op = data.obank().get(call)?;
    if op.code() != OpCode::CPUI_CALL || op.num_input() != 1 || op.get_out().is_some() {
        return None;
    }
    let block = op.get_parent()?;
    let g = data.bblocks_ref();
    if data.bb_op_tail(block) != Some(call) || g.block(block).size_out() != 1 {
        return None;
    }
    let retblock = g.block(block).get_out(0);
    if retblock == block || g.block(retblock).size_in() != 1 || g.block(retblock).size_out() != 0 {
        return None;
    }
    let ret = data.bb_op_head(retblock)?;
    if data.bb_op_tail(retblock) != Some(ret) {
        return None;
    }
    let rop = data.obank().get(ret)?;
    if rop.code() != OpCode::CPUI_RETURN || rop.get_addr() != op.get_addr() || rop.get_halt_type() != 0 {
        return None;
    }
    Some(Site { block, call, retblock, ret })
}

/// The `RETURN`'s inputs, which must all be constants: `(size, value)` each.
fn return_key(data: &Funcdata, ret: OpId) -> Option<Vec<(i32, u64)>> {
    let op = data.obank().get(ret)?;
    (0..op.num_input())
        .map(|i| {
            let vn = data.vbank().get(op.get_in(i)?)?;
            vn.is_constant().then(|| (vn.get_size(), vn.get_offset()))
        })
        .collect()
}

/// Merge each set of tail calls to one callee into one block (`option tailmerge`).
pub struct ActionTailMerge {
    base: ActionBase,
}

impl ActionTailMerge {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(Self {
            base: ActionBase::new(crate::action::ruleflags::rule_onceperfunc, "tailmerge", g),
        })
    }
}

impl Action for ActionTailMerge {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, groups: &ActionGroupList) -> Option<Box<dyn Action>> {
        groups
            .contains(self.get_group())
            .then(|| Box::new(Self { base: self.base.clone() }) as Box<dyn Action>)
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !enabled(data) || data.get_heritage_pass() != 0 || data.num_calls() < 2 {
            return 0;
        }
        // Group the sites by callee and RETURN shape, in call-spec order.
        let mut groups: BTreeMap<(usize, u64, Vec<(i32, u64)>), Vec<Site>> = BTreeMap::new();
        let mut order: Vec<(usize, u64, Vec<(i32, u64)>)> = Vec::new();
        for i in 0..data.num_calls() {
            let fc = data.get_call_specs(i);
            let proto = fc.proto();
            if proto.is_inline() || proto.is_no_return() || proto.get_inject_id() >= 0 {
                continue;
            }
            let entry = fc.get_entry_address();
            if entry.is_invalid() || data.get_override().is_tail_merge_apart(&entry) {
                continue;
            }
            let Some(site) = tail_site(data, fc.get_op()) else { continue };
            let Some(rkey) = return_key(data, site.ret) else { continue };
            let key = (entry.get_space().map(|s| s.get_index() as usize).unwrap_or(usize::MAX), entry.get_offset(), rkey);
            let slot = groups.entry(key.clone()).or_default();
            if slot.is_empty() {
                order.push(key);
            }
            if !slot.iter().any(|s| s.block == site.block) {
                slot.push(site);
            }
        }
        let mut merged = 0;
        for key in order {
            let sites = &groups[&key];
            if sites.len() < 2 {
                continue;
            }
            merge(data, sites);
            merged += sites.len() - 1;
        }
        if merged > 0 {
            data.structure_reset();
            // The emptied RETURN blocks have lost their one in-edge.
            let _ = data.remove_unreachable_blocks(false, true);
            self.base.count += merged as i32;
        }
        0
    }
}

/// Is the pass on for this function?
fn enabled(data: &Funcdata) -> bool {
    data.get_arch().tail_merge
}

/// Reach every site's `CALL`/`RETURN` pair through one block: the `RETURN`
/// block of the lowest-addressed site, which takes that site's `CALL`.
fn merge(data: &mut Funcdata, sites: &[Site]) {
    let addr_of = |data: &Funcdata, op: OpId| data.obank().get(op).expect("tailmerge: stale op").get_addr().clone();
    let keep = (0..sites.len()).min_by_key(|&i| addr_of(data, sites[i].call)).unwrap_or(0);
    let join = sites[keep].retblock;
    data.op_uninsert(sites[keep].call);
    data.op_insert_begin(sites[keep].call, join);
    data.kuna_tailmerge_calls.push(sites[keep].call);
    for (i, s) in sites.iter().enumerate() {
        if i == keep {
            continue;
        }
        let addr = addr_of(data, s.call);
        data.kuna_drop_tail_call_warning(&addr);
        data.kuna_forget_call_specs(s.call);
        data.op_destroy(s.call);
        data.op_destroy(s.ret);
        data.bblocks_mut().switch_edge(s.block, s.retblock, join);
    }
}

/// Parse `option tailmerge`: `(merge, split_back, message)`.
pub fn mode(p1: &str) -> KunaResult<(bool, bool, &'static str)> {
    match p1 {
        "" | "on" => Ok((true, true, "Merging of duplicated tail calls turned on for calls with the same arguments")),
        "all" => Ok((true, false, "Merging of duplicated tail calls turned on for every copy")),
        "off" => Ok((false, false, "Merging of duplicated tail calls turned off")),
        other => Err(KunaError::parse(format!("Unknown tailmerge value: {other} (expected on|all|off)"))),
    }
}

/// Most paths a merged call is checked over; a wider join is kept apart.
const MAX_SPLIT_PREDS: int4 = 16;
/// Most ops of a merged call's block the check reads; a longer one is kept apart.
const MAX_SPLIT_OPS: usize = 48;

/// Keep apart the copies of a tail call whose paths pass it different
/// arguments (`option tailmerge on`): the function is decompiled again with
/// that callee's copies unmerged, so it prints exactly as under `off`. A
/// different argument that is each path's value of one global stays merged
/// and reads the global.
pub struct ActionTailMergeSplit {
    base: ActionBase,
}

impl ActionTailMergeSplit {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(Self { base: ActionBase::new(0, "tailmergesplit", g) })
    }
}

impl Action for ActionTailMergeSplit {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, groups: &ActionGroupList) -> Option<Box<dyn Action>> {
        groups
            .contains(self.get_group())
            .then(|| Box::new(Self { base: self.base.clone() }) as Box<dyn Action>)
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().tail_merge_split || data.kuna_tailmerge_calls.is_empty() {
            return 0;
        }
        let calls = std::mem::take(&mut data.kuna_tailmerge_calls);
        let mut pending = Vec::new();
        let mut apart = Vec::new();
        for call in calls {
            match settle(data, call) {
                Verdict::Gone | Verdict::Keep => {}
                Verdict::Later => pending.push(call),
                Verdict::Split(callee) => apart.push(callee),
            }
        }
        if apart.is_empty() {
            data.kuna_tailmerge_calls = pending;
            return 0;
        }
        // Decompile again with these copies apart, exactly as the binary lays
        // them out: every callee settled now in one restart, as each restart
        // spends the function's shared budget.
        for callee in apart {
            data.get_override_mut().set_tail_merge_apart(callee);
        }
        data.set_restart_pending(true);
        data.kuna_set_restart_now();
        self.base.count += 1;
        0
    }
}

enum Verdict {
    /// The call is gone or no longer a merged tail call.
    Gone,
    /// Every path passes the same arguments.
    Keep,
    /// Prototype recovery has not settled the call yet.
    Later,
    /// Keep the copies of the call to this callee apart.
    Split(Address),
}

fn block_ops(data: &Funcdata, b: BlockId) -> Vec<OpId> {
    let mut ops = Vec::new();
    let mut cur = data.bb_op_head(b);
    while let Some(op) = cur {
        ops.push(op);
        cur = data.obank().get(op).and_then(|o| o.basic_neighbours().1);
    }
    ops
}

/// Is `call` a merge to keep, or which callee's copies to keep apart? Only a
/// join shown to pass the same arguments on every path stays merged: one the
/// check cannot read (too wide, too long, another call or branch) is kept
/// apart, as a merged variadic call there can drop the arguments only some
/// paths pass.
fn settle(data: &mut Funcdata, call: OpId) -> Verdict {
    let Some(op) = data.obank().get(call) else { return Verdict::Gone };
    if op.is_dead() || op.code() != OpCode::CPUI_CALL {
        return Verdict::Gone;
    }
    let Some(b) = op.get_parent() else { return Verdict::Gone };
    let blk = data.bblocks_ref().block(b);
    if blk.size_out() != 0 || blk.size_in() < 2 {
        return Verdict::Gone;
    }
    let Some(i) = data.get_call_specs_index(call) else { return Verdict::Gone };
    let apart = Verdict::Split(data.get_call_specs(i).get_entry_address().clone());
    if blk.size_in() > MAX_SPLIT_PREDS {
        return apart;
    }
    let ops = block_ops(data, b);
    if ops.len() > MAX_SPLIT_OPS {
        return apart;
    }
    let mut calls = 0;
    for &o in &ops {
        let Some(od) = data.obank().get(o) else { return apart };
        if od.is_indirect_creation() {
            return Verdict::Later;
        }
        if (od.is_branch() && od.code() != OpCode::CPUI_RETURN) || od.is_call() && o != call {
            return apart;
        }
        calls += od.is_call() as u32;
        let free_input = (0..od.num_input())
            .any(|s| od.get_in(s).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_free() && !v.is_constant() && !v.is_annotation()));
        if free_input {
            return Verdict::Later;
        }
    }
    if calls != 1 {
        return apart;
    }
    read_globals(data, &ops, call);
    if !reads_local_merge(data, &ops, call, 0) {
        return Verdict::Keep;
    }
    apart
}

/// The MULTIEQUAL in `ops` that defines `vn`, if any.
fn merge_def(data: &Funcdata, ops: &[OpId], vn: VarnodeId) -> Option<OpId> {
    let def = data.vbank().get(vn)?.get_def()?;
    (ops.contains(&def) && data.obank().get(def)?.code() == OpCode::CPUI_MULTIEQUAL).then_some(def)
}

/// Does `a` hold the same value as `b`: the same Varnode, or one a COPY of the other?
fn same_value(data: &Funcdata, a: VarnodeId, b: VarnodeId) -> bool {
    let copy_of = |x: VarnodeId, y: VarnodeId| {
        data.vbank()
            .get(x)
            .and_then(|v| v.get_def())
            .and_then(|d| data.obank().get(d))
            .is_some_and(|d| d.code() == OpCode::CPUI_COPY && d.get_in(0) == Some(y))
    };
    a == b || copy_of(a, b) || copy_of(b, a)
}

/// Point each argument of `call` that merges, path by path, the values of a
/// global whose own MULTIEQUAL sits in the same block at that MULTIEQUAL: the
/// argument is the global's value at the join (`if (!g) g = make(); use(g);`).
fn read_globals(data: &mut Funcdata, ops: &[OpId], call: OpId) {
    let Some(n) = data.obank().get(call).map(|o| o.num_input()) else { return };
    for slot in 1..n {
        let Some(vn) = data.obank().get(call).and_then(|o| o.get_in(slot)) else { continue };
        let Some(m) = merge_def(data, ops, vn) else { continue };
        let Some(mop) = data.obank().get(m) else { continue };
        let ins: Vec<VarnodeId> = (0..mop.num_input()).filter_map(|i| mop.get_in(i)).collect();
        let size = data.vbank().get(vn).map(|v| v.get_size()).unwrap_or(0);
        let global = ops.iter().copied().find(|&g| {
            let Some(gop) = data.obank().get(g) else { return false };
            if g == m || gop.code() != OpCode::CPUI_MULTIEQUAL || gop.num_input() as usize != ins.len() {
                return false;
            }
            let Some(out) = gop.get_out().and_then(|o| data.vbank().get(o)) else { return false };
            if !out.is_persist() || out.get_size() != size {
                return false;
            }
            ins.iter().enumerate().all(|(i, &a)| gop.get_in(i as int4).is_some_and(|b| same_value(data, a, b)))
        });
        if let Some(g) = global.and_then(|g| data.obank().get(g)).and_then(|g| g.get_out()) {
            let _ = data.op_set_input(call, g, slot);
        }
    }
}

/// Does `op` read, within `ops`, a MULTIEQUAL that is not a global's value?
fn reads_local_merge(data: &Funcdata, ops: &[OpId], op: OpId, depth: u32) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    (0..o.num_input()).any(|slot| {
        let Some(vn) = o.get_in(slot) else { return false };
        let Some(def) = data.vbank().get(vn).and_then(|v| v.get_def()) else { return false };
        if !ops.contains(&def) {
            return false;
        }
        let Some(d) = data.obank().get(def) else { return false };
        if d.code() == OpCode::CPUI_MULTIEQUAL {
            return !data.vbank().get(vn).is_some_and(|v| v.is_persist());
        }
        depth < 4 && reads_local_merge(data, ops, def, depth + 1)
    })
}
