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
//! and stays merged (`if (!g) g = make(); use(g);`). A join the check cannot
//! read is kept apart too: a merge stays only where every path passes the
//! same arguments. [`keep_apart_dropped_trials`] does the same, before
//! `ActionActiveParam` scores them, for a trial that one path fills with an
//! argument and another leaves unrealistic, as one verdict over the join
//! would drop it for every path. A path that leaves the function's own input
//! in place drops nothing, since that verdict takes it as an argument. `all`
//! keeps every merge.

use std::collections::BTreeMap;

use kuna_base::error::{KunaError, KunaResult};
use kuna_num::opcodes::OpCode;

use kuna_base::address::Address;
use kuna_base::space::spacetype;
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
/// Most ops of the join the argument check follows back from the call; a
/// longer chain is kept apart.
const MAX_SPLIT_OPS: usize = 48;
/// Deepest chain of ops the argument check follows back from the call.
const MAX_SPLIT_DEPTH: u32 = 4;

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
        keep_apart(data, apart);
        self.base.count += 1;
        0
    }
}

/// Decompile the function again with the copies of each of `callees` apart.
fn keep_apart(data: &mut Funcdata, callees: Vec<Address>) {
    for callee in callees {
        data.get_override_mut().set_tail_merge_apart(callee);
    }
    data.set_restart_pending(true);
    data.kuna_set_restart_now();
}

/// Before `ActionActiveParam` scores the input trials of the merged calls
/// (`option tailmerge on`): keep apart each callee one of whose trials reads a
/// MULTIEQUAL of the join that some path fills with a value its own call would
/// pass and another path leaves unrealistic (clobbered by an earlier call).
/// Scored once over the join, such a trial is dropped for every path, so an
/// argument only some paths pass would vanish without leaving a merged input
/// for [`ActionTailMergeSplit`] to see.
pub(crate) fn keep_apart_dropped_trials(data: &mut Funcdata) {
    if !data.get_arch().tail_merge_split || data.kuna_tailmerge_calls.is_empty() {
        return;
    }
    let mut apart: Vec<Address> = Vec::new();
    for call in data.kuna_tailmerge_calls.clone() {
        let Some(idx) = data.get_call_specs_index(call) else { continue };
        if !data.get_call_specs(idx).is_input_active() {
            continue;
        }
        let callee = data.get_call_specs(idx).get_entry_address().clone();
        if apart.contains(&callee) {
            continue;
        }
        let Some(b) = data.obank().get(call).filter(|o| !o.is_dead()).and_then(|o| o.get_parent()) else { continue };
        let trials = data.get_call_specs(idx).active_input().get_num_trials();
        for t in 0..trials {
            let trial = data.get_call_specs(idx).active_input().get_trial(t).clone();
            if trial.is_checked() {
                continue;
            }
            let Some(vn) = data.obank().get(call).and_then(|o| o.get_in(trial.get_slot())) else { continue };
            let Some(m) = merge_def(data, b, vn) else { continue };
            if data.vbank().get(vn).is_some_and(|v| v.is_persist()) {
                continue;
            }
            if paths_disagree(data, call, m, &trial) {
                apart.push(callee);
                break;
            }
        }
    }
    if !apart.is_empty() {
        keep_apart(data, apart);
    }
}

/// Does some path into the join MULTIEQUAL `m` hand `call` a value its own
/// call would take for `trial`, while another path's value is unrealistic?
/// Only a trial the one walk over the join fails can be lost.
fn paths_disagree(data: &mut Funcdata, call: OpId, m: OpId, trial: &crate::fspec::ParamTrial) -> bool {
    let maxancestor = data.get_arch().trim_recurse_max;
    let stack = data
        .obank()
        .get(call)
        .and_then(|o| o.get_in(trial.get_slot()))
        .and_then(|v| data.vbank().get(v))
        .is_some_and(|v| v.get_space().get_type() == spacetype::IPTR_SPACEBASE);
    let mut whole = crate::funcdata_varnode::AncestorRealistic::new();
    let (realistic, solid) =
        whole.execute(data, call, trial.get_slot(), trial.get_size(), false, trial.is_killed_by_call(), false);
    if realistic || solid {
        return false;
    }
    let dotdotdot =
        data.get_call_specs_index(call).is_some_and(|x| data.get_call_specs(x).is_dotdotdot());
    let n = data.obank().get(m).map(|o| o.num_input()).unwrap_or(0);
    let (mut passes, mut drops) = (false, false);
    for i in 0..n {
        // A path that leaves the function's own input in place drops nothing:
        // the walk over the join takes it as realistic. A variadic copy passes
        // it when `ancestorOpUse` accepts it as declared (`varargforward`).
        let input = data
            .obank()
            .get(m)
            .and_then(|o| o.get_in(i))
            .filter(|&v| data.vbank().get(v).is_some_and(|x| x.is_input()));
        if let Some(v) = input {
            let mut t = trial.clone();
            passes |= dotdotdot && data.ancestor_op_use(maxancestor, v, call, &mut t, 0, 0);
            continue;
        }
        let mut walk = crate::funcdata_varnode::AncestorRealistic::new();
        walk.read_for(call);
        let (realistic, solid) =
            walk.execute(data, m, i, trial.get_size(), false, trial.is_killed_by_call(), !stack);
        if !(realistic || solid) {
            drops = true;
            continue;
        }
        let Some(v) = data.obank().get(m).and_then(|o| o.get_in(i)) else { continue };
        let mut t = trial.clone();
        passes |= data.ancestor_op_use(maxancestor, v, call, &mut t, 0, 0);
    }
    passes && drops
}

enum Verdict {
    /// The call is gone or no longer a merged tail call.
    Gone,
    /// Every path passes the same arguments.
    Keep,
    /// Prototype recovery has not settled the call's inputs yet.
    Later,
    /// Keep the copies of the call to this callee apart.
    Split(Address),
}

/// Is `call` a merge to keep, or which callee's copies to keep apart? Only a
/// join shown to pass the same arguments on every path stays merged: one the
/// check cannot read (too wide, another call or branch, a chain too deep or
/// long to follow, a value not yet in SSA form) is kept apart, as a merged
/// variadic call there can drop the arguments only some paths pass.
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
    if data.get_call_specs(i).is_input_active() || unheritaged_input(data, call) {
        return Verdict::Later;
    }
    let mut globals = Vec::new();
    let mut cur = data.bb_op_head(b);
    while let Some(o) = cur {
        let Some(od) = data.obank().get(o) else { return apart };
        if (od.is_branch() && od.code() != OpCode::CPUI_RETURN) || od.is_call() && o != call {
            return apart;
        }
        let persist = od.get_out().and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_persist());
        if od.code() == OpCode::CPUI_MULTIEQUAL && persist {
            globals.push(o);
        }
        cur = od.basic_neighbours().1;
    }
    read_globals(data, b, &globals, call);
    let mut budget = MAX_SPLIT_OPS;
    if reads_local_merge(data, b, call, 0, &mut budget) {
        return apart;
    }
    Verdict::Keep
}

/// Does `call` read a Varnode of a space heritage has not reached yet?
fn unheritaged_input(data: &Funcdata, call: OpId) -> bool {
    let Some(o) = data.obank().get(call) else { return false };
    (1..o.num_input()).any(|s| {
        o.get_in(s).and_then(|v| data.vbank().get(v)).is_some_and(|v| {
            v.is_free() && !v.is_constant() && !v.is_annotation() && data.heritage_pass(v.get_addr()) < 0
        })
    })
}

/// The MULTIEQUAL in block `b` that defines `vn`, if any.
fn merge_def(data: &Funcdata, b: BlockId, vn: VarnodeId) -> Option<OpId> {
    let def = data.vbank().get(vn)?.get_def()?;
    let d = data.obank().get(def)?;
    (d.get_parent() == Some(b) && d.code() == OpCode::CPUI_MULTIEQUAL).then_some(def)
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
/// global whose own MULTIEQUAL (one of `globals`) sits in the same block `b`
/// at that MULTIEQUAL: the argument is the global's value at the join
/// (`if (!g) g = make(); use(g);`).
fn read_globals(data: &mut Funcdata, b: BlockId, globals: &[OpId], call: OpId) {
    let Some(n) = data.obank().get(call).map(|o| o.num_input()) else { return };
    for slot in 1..n {
        let Some(vn) = data.obank().get(call).and_then(|o| o.get_in(slot)) else { continue };
        let Some(m) = merge_def(data, b, vn) else { continue };
        let Some(mop) = data.obank().get(m) else { continue };
        let ins: Vec<VarnodeId> = (0..mop.num_input()).filter_map(|i| mop.get_in(i)).collect();
        let size = data.vbank().get(vn).map(|v| v.get_size()).unwrap_or(0);
        let global = globals.iter().copied().find(|&g| {
            let Some(gop) = data.obank().get(g) else { return false };
            if g == m || gop.num_input() as usize != ins.len() {
                return false;
            }
            let Some(out) = gop.get_out().and_then(|o| data.vbank().get(o)) else { return false };
            if out.get_size() != size {
                return false;
            }
            ins.iter().enumerate().all(|(i, &a)| gop.get_in(i as int4).is_some_and(|b| same_value(data, a, b)))
        });
        if let Some(g) = global.and_then(|g| data.obank().get(g)).and_then(|g| g.get_out()) {
            let _ = data.op_set_input(call, g, slot);
        }
    }
}

/// Does `op` read, within block `b`, a MULTIEQUAL that is not a global's
/// value, or a value the check cannot read: one not yet in SSA form, or one
/// whose chain of ops in `b` runs past [`MAX_SPLIT_DEPTH`] or `budget` ops?
fn reads_local_merge(data: &Funcdata, b: BlockId, op: OpId, depth: u32, budget: &mut usize) -> bool {
    let Some(o) = data.obank().get(op) else { return true };
    (0..o.num_input()).any(|slot| {
        let Some(v) = o.get_in(slot).and_then(|vn| data.vbank().get(vn)) else { return true };
        let Some(def) = v.get_def() else {
            return v.is_free() && !v.is_constant() && !v.is_annotation();
        };
        let Some(d) = data.obank().get(def) else { return true };
        if d.get_parent() != Some(b) {
            return false;
        }
        if d.code() == OpCode::CPUI_MULTIEQUAL {
            return !v.is_persist();
        }
        if depth >= MAX_SPLIT_DEPTH || *budget == 0 {
            return true;
        }
        *budget -= 1;
        reads_local_merge(data, b, def, depth + 1, budget)
    })
}
