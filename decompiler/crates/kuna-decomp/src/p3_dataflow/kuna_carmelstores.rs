//! Rotate the retirement of a delayed DATA write onto the edge that produced it.
//! The first visit must skip the write. Every further visit and the loop exit
//! must begin with exactly the same stores, in order, after substituting the
//! values carried by the back edge. Never cross a memory access or a call.

use std::collections::BTreeSet;

use crate::action::{ActionGroupList, Rule};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::universalaction::RuleRow;
use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode::{self, *};

pub(crate) const RULE: RuleRow = RuleRow {
    name: "carmelstores",
    group: "analysis",
    ctor: || Box::new(Rotate),
};

struct Rotate;

fn constant(fd: &Funcdata, id: VarnodeId) -> Option<u64> {
    let v = fd.vbank().get(id)?;
    if v.is_constant() { return Some(v.get_offset()); }
    let op = fd.obank().get(v.get_def()?)?;
    if op.code() != CPUI_COPY { return None; }
    let input = fd.vbank().get(op.get_in(0)?)?;
    input.is_constant().then(|| input.get_offset())
}

fn ops(fd: &Funcdata, block: BlockId) -> impl Iterator<Item = OpId> + '_ {
    std::iter::successors(fd.bb_op_head(block), |&id| fd.obank().get(id)?.basic_neighbours().1)
}

fn private(fd: &Funcdata, id: VarnodeId) -> bool {
    fd.vbank().get(id).is_some_and(|v| !v.is_volatile() && (v.is_constant()
        || v.get_space().get_type() == spacetype::IPTR_INTERNAL || v.get_space().get_name() == "register"))
}

/// No addressable storage, traps or user operations on either way to retirement.
fn transparent(fd: &Funcdata, id: OpId) -> bool {
    let Some(op) = fd.obank().get(id) else { return false };
    if !matches!(op.code(), CPUI_COPY | CPUI_MULTIEQUAL | CPUI_INT_ADD | CPUI_INT_AND |
        CPUI_INT_OR | CPUI_INT_ZEXT | CPUI_INT_LEFT | CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL |
        CPUI_INT_LESS | CPUI_BOOL_NEGATE | CPUI_BRANCH | CPUI_CBRANCH) { return false; }
    let first = i32::from(op.is_branch());
    (first..op.num_input()).filter_map(|i| op.get_in(i)).chain(op.get_out()).all(|id| private(fd, id))
}

struct Header {
    block: BlockId,
    back: i32,
}

impl Header {
    fn carried(&self, fd: &Funcdata, id: VarnodeId, slot: i32) -> Option<VarnodeId> {
        let v = fd.vbank().get(id)?;
        if v.is_constant() || v.is_input() { return Some(id); }
        let op = fd.obank().get(v.get_def()?)?;
        let block = op.get_parent()?;
        if block == self.block {
            if op.code() != CPUI_MULTIEQUAL { return None; }
            op.get_in(slot)
        } else {
            fd.bblocks_ref().dominates(block, Some(self.block)).then_some(id)
        }
    }

    fn edge(&self, fd: &Funcdata, branch: OpId, slot: i32) -> Option<BlockId> {
        let cb = fd.obank().get(branch)?;
        if cb.code() != CPUI_CBRANCH { return None; }
        let flag = cb.get_in(1)?;
        let read = |v| constant(fd, self.carried(fd, v, slot)?);
        let taken = if let Some(value) = read(flag) { value != 0 } else {
            let cmp = fd.obank().get(fd.vbank().get(flag)?.get_def()?)?;
            if !matches!(cmp.code(), CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL) { return None; }
            (read(cmp.get_in(0)?)? == read(cmp.get_in(1)?)?) == (cmp.code() == CPUI_INT_EQUAL)
        };
        let b = fd.bblocks_ref().block(cb.get_parent()?);
        (b.size_out() == 2).then(|| b.get_out(i32::from(taken != cb.is_boolean_flip())))
    }

    fn stores(&self, fd: &Funcdata, branch: OpId) -> Option<Vec<OpId>> {
        let join = self.edge(fd, branch, 1 - self.back)?;
        let mut arm = self.edge(fd, branch, self.back)?;
        if arm == join { return None; }
        for id in ops(fd, self.block) {
            let op = fd.obank().get(id)?;
            if !transparent(fd, id) && (op.code() != CPUI_MULTIEQUAL
                || fd.vbank().get(op.get_out()?)?.get_space().get_name() != "DATA") { return None; }
        }
        let mut stores = Vec::new();
        while arm != join {
            let b = fd.bblocks_ref().block(arm);
            if b.size_in() != 1 || b.is_entry_point() || stores.len() == 2 { return None; }
            let mut store = None;
            for id in ops(fd, arm) {
                match fd.obank().get(id)?.code() {
                    CPUI_INDIRECT if store.is_none() => {
                        let next = fd.obank().get(id)?.basic_neighbours().1?;
                        if !matches!(fd.obank().get(next)?.code(), CPUI_INDIRECT | CPUI_STORE) { return None; }
                    }
                    CPUI_STORE if store.is_none() => store = Some(id),
                    _ if transparent(fd, id) => (),
                    _ => return None,
                }
            }
            stores.push(store?);
            arm = match b.size_out() {
                1 => b.get_out(0),
                2 => self.edge(fd, fd.bb_op_tail(arm)?, self.back)?,
                _ => return None,
            };
        }
        Some(stores)
    }
}

/// Until either the back edge or the first exit store, require an acyclic
/// region with no outside entries. A loop-stack restore can fan out and rejoin.
fn exit_store(fd: &Funcdata, fork: BlockId, header: BlockId) -> Option<OpId> {
    let graph = fd.bblocks_ref();
    let mut work = vec![fork];
    let mut seen = BTreeSet::new();
    let mut store = None;
    let mut back = false;
    while let Some(block) = work.pop() {
        if block == header { back = true; continue; }
        if seen.contains(&block) { continue; }
        let b = graph.block(block);
        if block != fork && (0..b.size_in()).any(|i| !seen.contains(&b.get_in(i))) { continue; }
        if b.is_entry_point() || seen.len() == 64 { return None; }
        seen.insert(block);
        if block != fork {
            if let Some(id) = ops(fd, block).find(|&id| !transparent(fd, id)) {
                let mut at = id;
                while fd.obank().get(at)?.code() == CPUI_INDIRECT { at = fd.obank().get(at)?.basic_neighbours().1?; }
                if fd.obank().get(at)?.code() != CPUI_STORE || store.replace(at).is_some() { return None; }
                continue;
            }
        }
        if !(1..=2).contains(&b.size_out()) { return None; }
        for i in 0..b.size_out() {
            if seen.contains(&b.get_out(i)) { return None; }
            work.push(b.get_out(i));
        }
    }
    let store = store?;
    let end = fd.obank().get(store)?.get_parent()?;
    if !back || seen.iter().any(|&block| {
        let b = graph.block(block);
        block != end && (0..b.size_out()).any(|i| b.get_out(i) != header && !seen.contains(&b.get_out(i)))
    }) { return None; }
    Some(store)
}

/// Keep a global's alias version with the store that defines it. Never take
/// a stack effect, a partial effect or a marker belonging to another writer.
fn effects(fd: &Funcdata, store: OpId) -> Option<Vec<OpId>> {
    let mut result = Vec::new();
    let mut prev = fd.op_previous_op(store);
    while let Some(id) = prev {
        let op = fd.obank().get(id)?;
        if op.code() != CPUI_INDIRECT { break; }
        let iop = fd.vbank().get(op.get_in(1)?)?;
        let old = fd.vbank().get(op.get_in(0)?)?;
        let new = fd.vbank().get(op.get_out()?)?;
        if iop.get_space().get_type() != spacetype::IPTR_IOP || crate::funcdata_varnode::op_iop_decode(iop.get_offset()) != store
            || op.is_indirect_creation() || old.is_volatile() || new.is_volatile()
            || new.get_space().get_name() != "DATA" || old.get_addr() != new.get_addr()
            || old.get_size() != new.get_size() { return None; }
        result.push(id);
        prev = fd.op_previous_op(id);
    }
    // Heritage can share one iop between several markers or create a new
    // one for each. Count all references, including those outside the run.
    let space = fd.get_arch().manage().get_iop_space()?;
    let at = Address::new(space.clone(), crate::funcdata_varnode::op_iop_encode(store));
    let mut uses = 0;
    for id in fd.vbank().iter_loc_addr_range(&at, &(&at + 1)) {
        uses += fd.vbank().get(id)?.num_descend();
    }
    if uses != result.len() { return None; }
    result.reverse();
    Some(result)
}

/// A guarded store advances `guarded` on the back-edge path; its exit
/// counterpart advances `exit`. After rotation only the latter chain remains.
struct Alias {
    phi: OpId,
    guarded: VarnodeId,
    exit: VarnodeId,
}

/// Moving the exit chain changes the reaching DATA versions at the header.
/// Permit only the diamond formed by the stores themselves: H -> join on
/// the empty path, H -> indirect(s) -> join on the others. No other phi
/// may capture a pre-store value and no other use may see the new versions.
fn closed_aliases(fd: &Funcdata, h: BlockId, back: i32, aliases: &[Alias], removed: &[OpId]) -> Option<()> {
    let mut count = 0;
    for id in ops(fd, h) {
        let phi = fd.obank().get(id)?;
        if phi.code() == CPUI_MULTIEQUAL && fd.vbank().get(phi.get_out()?)?.get_space().get_name() == "DATA" {
            count += 1;
        }
    }
    if count != aliases.len() { return None; }
    if aliases.is_empty() { return Some(()); }
    let width = aliases.len() + 1;
    let words = removed.len() / width;
    for (index, alias) in aliases.iter().enumerate() {
        let phi = fd.obank().get(alias.phi)?;
        let merge = fd.vbank().get(phi.get_in(back)?)?.get_def()?;
        let op = fd.obank().get(merge)?;
        if op.code() != CPUI_MULTIEQUAL || op.num_input() as usize != words + 1 { return None; }
        let join = fd.bblocks_ref().block(op.get_parent()?);
        let mut pred = h;
        let mut value = phi.get_out()?;
        for word in 0..=words {
            let slot = (0..join.size_in()).find(|&i| join.get_in(i) == pred)?;
            let v = fd.vbank().get(value)?;
            if op.get_in(slot) != Some(value) || v.num_descend() != if word < words { 2 } else { 1 } { return None; }
            if word < words {
                let effect = fd.obank().get(removed[word * width + index])?;
                if effect.get_in(0) != Some(value) { return None; }
                pred = effect.get_parent()?;
                value = effect.get_out()?;
            }
        }
    }
    Some(())
}

struct Plan {
    anchor: OpId,
    remove: Vec<OpId>,
    move_here: Vec<OpId>,
    aliases: Vec<Alias>,
    back: i32,
}

fn plan(fd: &Funcdata, branch: OpId) -> Option<Plan> {
    let graph = fd.bblocks_ref();
    let block = fd.obank().get(branch)?.get_parent()?;
    let h = graph.block(block);
    if h.size_in() != 2 || h.size_out() != 2 || h.is_entry_point() { return None; }
    let back = (0..2).find(|&i| graph.dominates(block, Some(h.get_in(i))))?;
    let header = Header { block, back };
    let stores = header.stores(fd, branch)?;
    let mut fork = h.get_in(back);
    let mut exit = None;
    for _ in 0..3 {
        exit = exit_store(fd, fork, block);
        if exit.is_some() { break; }
        let b = graph.block(fork);
        // A repeat may also exit early on its enable and end-address tests.
        if b.size_in() != 1 || b.is_entry_point() { return None; }
        fork = b.get_in(0);
    }
    let anchor = fd.bb_op_tail(fork)?;
    if fd.obank().get(anchor)?.code() != CPUI_CBRANCH { return None; }
    let data = fd.get_arch().manage().get_space_by_name("DATA")?.get_index() as u64;
    let mut plan = Plan { anchor, remove: Vec::new(), move_here: Vec::new(), aliases: Vec::new(), back };
    for (word, guarded) in stores.into_iter().enumerate() {
        let target = exit?;
        let old = fd.obank().get(guarded)?;
        let new = fd.obank().get(target)?;
        if new.code() != CPUI_STORE || constant(fd, old.get_in(0)?)? != data || constant(fd, new.get_in(0)?)? != data { return None; }
        for i in 1..=2 {
            let operand = old.get_in(i)?;
            let before = header.carried(fd, operand, back)?;
            let after = new.get_in(i)?;
            if ![operand, before, after].into_iter().all(|id| private(fd, id)
                && fd.vbank().get(id).is_some_and(|v| v.get_size() == 2)) { return None; }
            if before != after && constant(fd, before)? != constant(fd, after)? { return None; }
            if let Some(def) = fd.vbank().get(after)?.get_def() {
                if !graph.dominates(fd.obank().get(def)?.get_parent()?, Some(fork)) { return None; }
            }
        }
        let removed = effects(fd, guarded)?;
        let moved = effects(fd, target)?;
        if removed.len() != moved.len() || (word != 0 && moved.len() != plan.aliases.len()) { return None; }
        for (index, (&a, &b)) in removed.iter().zip(&moved).enumerate() {
            let left = fd.obank().get(a)?;
            let right = fd.obank().get(b)?;
            let (guarded, exit) = (left.get_out()?, right.get_out()?);
            if word == 0 {
                // The header's memory phi feeds the guarded chain. Its old
                // back-edge input must be exactly what the exit store saw.
                let old = fd.vbank().get(guarded)?;
                let new = fd.vbank().get(exit)?;
                if old.get_addr() != new.get_addr() || old.get_size() != new.get_size() { return None; }
                let phi = fd.vbank().get(left.get_in(0)?)?.get_def()?;
                let join = fd.obank().get(phi)?;
                let input = right.get_in(0)?;
                let def = fd.vbank().get(input)?.get_def()?;
                if join.code() != CPUI_MULTIEQUAL || join.get_parent() != Some(block) || join.get_in(back) != Some(input)
                    || !graph.dominates(fd.obank().get(def)?.get_parent()?, Some(fork)) { return None; }
                plan.aliases.push(Alias { phi, guarded, exit });
            } else {
                let alias = &mut plan.aliases[index];
                if left.get_in(0) != Some(alias.guarded) || right.get_in(0) != Some(alias.exit) { return None; }
                alias.guarded = guarded;
                alias.exit = exit;
            }
        }
        plan.remove.extend(removed);
        plan.remove.push(guarded);
        plan.move_here.extend(moved);
        plan.move_here.push(target);
        exit = new.basic_neighbours().1;
        while let Some(id) = exit {
            if fd.obank().get(id)?.code() != CPUI_INDIRECT { break; }
            exit = fd.obank().get(id)?.basic_neighbours().1;
        }
    }
    closed_aliases(fd, block, back, &plan.aliases, &plan.remove)?;
    Some(plan)
}

impl Rule for Rotate {
    fn get_op_list(&self) -> Vec<OpCode> { vec![CPUI_CBRANCH] }
    fn clone_rule(&self, groups: &ActionGroupList) -> Option<Box<dyn Rule>> {
        groups.contains(RULE.group).then_some(Box::new(Rotate))
    }
    fn walks_far(&self) -> bool { true }
    fn apply_op(&mut self, branch: OpId, fd: &mut Funcdata) -> i32 {
        let Some(plan) = plan(fd, branch) else { return 0 };
        for id in plan.move_here {
            fd.op_uninsert(id);
            fd.op_insert_before(id, plan.anchor);
        }
        for alias in plan.aliases {
            fd.op_set_input(alias.phi, alias.exit, plan.back).expect("back edge");
        }
        for id in plan.remove {
            let op = fd.obank().get(id).unwrap();
            if op.code() == CPUI_INDIRECT {
                fd.total_replace(op.get_out().unwrap(), op.get_in(0).unwrap()).expect("alias input");
            }
            fd.op_destroy(id);
        }
        1
    }
}

#[cfg(test)]
mod tests;
