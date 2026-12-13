//! A dropped loop guard whose skip path delivers a value the loop would overwrite
//! (`option looptest proven`).
//!
//! `int r = K; while (c) r = f(); return r;` compiles to `if (!c) return K; do r = f();
//! while (c); return r;`, or to a join that takes `K` from the skip path and `r` from the
//! loop.  The guard can still go when the skip path's value is printed as an initial
//! assignment `r = K;` in its place: on the path that enters the loop that write is dead
//! (no read of `r` is reachable before the body writes it), and on the path that skips
//! the loop nothing between the guard and the join writes `r`, so the join reads `K`.

use std::collections::BTreeSet;

use kuna_num::opcodes::OpCode;

use super::{block_ops, GuardSite, Loop};
use crate::architecture::Architecture;
use crate::context::{BlockId, HighVariableId, OpId, VarnodeId};
use crate::p9_emit::printc::op_key;
use crate::prettyprint::{Emit, SyntaxHighlight};
use crate::printc::{tokens, PrintC};

/// `lhs = rhs;` printed where a dropped guard stood; `anchor` is the op the statement
/// stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Init {
    pub anchor: OpId,
    pub lhs: VarnodeId,
    pub rhs: VarnodeId,
}

/// The skip block returns (or stores, or passes) `K` where the exit block reads `u`,
/// for each `(op, K, u)` of `differ`: they agree once `u`'s variable starts as `K`.  The
/// assignments to print, when that is exact.
pub(super) fn return_inits(lp: &Loop, site: &GuardSite, differ: &[(OpId, VarnodeId, VarnodeId)]) -> Option<Vec<Init>> {
    let fd = lp.fd;
    if fd.bblocks_ref().block(site.skip).size_in() != 1 {
        return None;
    }
    let mut inits: Vec<Init> = Vec::new();
    let mut highs: Vec<(HighVariableId, VarnodeId)> = Vec::new();
    for &(op, k, u) in differ {
        let u = printed_as(lp, u);
        let h = carried_out(lp, u)?;
        let kv = fd.vbank().get(k)?;
        if kv.get_size() != fd.vbank().get(u)?.get_size() {
            return None;
        }
        if let Some(&(_, k0)) = highs.iter().find(|(x, _)| *x == h) {
            let konst = |v: VarnodeId| fd.vbank().get(v).filter(|v| v.is_constant()).map(|v| v.get_offset());
            if k0 != k && (konst(k0).is_none() || konst(k0) != konst(k)) {
                return None;
            }
            continue;
        }
        highs.push((h, k));
        if kv.get_high() != Some(h) {
            if !available(lp, site, k) {
                return None;
            }
            inits.push(Init { anchor: op, lhs: u, rhs: k });
        }
    }
    let zero_trip: Vec<BlockId> = site.pre.iter().copied().chain([lp.exit]).collect();
    highs.iter().all(|&(h, _)| unwritten(lp, &zero_trip, h) && dead_on_entry(lp, site, h)).then_some(inits)
}

/// Every MULTIEQUAL at the join `j` that takes a different value over the skip side
/// (from `s`, or the guard) than the zero-trip value over the exit side (from `e`, or
/// the latch) reads the same variable on both sides, the loop writes it, and the skip
/// side's value is either already held at the guard or a COPY in `s` that can run at
/// the guard: the COPYs to print there, when that is exact.
pub(super) fn join_inits(
    lp: &Loop,
    site: &GuardSite,
    j: BlockId,
    s: Option<BlockId>,
    e: Option<BlockId>,
    after: &BTreeSet<BlockId>,
    fact: Option<&(super::Expr, super::Expr)>,
) -> Option<Vec<Init>> {
    let fd = lp.fd;
    let jb = fd.bblocks_ref().block(j);
    let slot = |b: BlockId| {
        let v: Vec<i32> = (0..jb.size_in()).filter(|&i| jb.get_in(i) == b).collect();
        (v.len() == 1).then(|| v[0])
    };
    let (si, ei) = (slot(s.unwrap_or(site.block))?, slot(e.unwrap_or(lp.latch))?);
    let mut inits = Vec::new();
    let mut highs = Vec::new();
    for o in block_ops(fd, j) {
        let p = fd.obank().get(o)?;
        if p.code() != OpCode::CPUI_MULTIEQUAL {
            continue;
        }
        let (w, u) = (p.get_in(si)?, p.get_in(ei)?);
        if w == u {
            continue;
        }
        let z = lp.zero_trip(u, after, &Default::default(), fact);
        if z.is_some() && lp.skip_value(w, fact) == z {
            continue;
        }
        let h = carried_out(lp, u)?;
        let wv = fd.vbank().get(w)?;
        if wv.get_high() != Some(h) || fd.vbank().get(p.get_out()?)?.get_high() != Some(h) {
            return None;
        }
        let def = wv.get_def().and_then(|d| fd.obank().get(d).map(|x| (d, x)));
        match def {
            Some((d, c)) if s.is_some() && c.get_parent() == s => {
                let rhs = c.get_in(0)?;
                if c.code() != OpCode::CPUI_COPY
                    || wv.is_implied()
                    || fd.descend_snapshot(w) != [o]
                    || !available(lp, site, rhs)
                {
                    return None;
                }
                inits.push(Init { anchor: d, lhs: w, rhs });
            }
            // The guard's own value: live where the guard was, so already held there.
            _ if wv.is_input() || wv.get_def().is_some_and(|d| !in_region(lp, site, s, e, d)) => {}
            _ => return None,
        }
        highs.push(h);
    }
    if highs.is_empty() {
        return None;
    }
    let zero_trip: Vec<BlockId> = site.pre.iter().copied().chain(e).collect();
    for &h in &highs {
        if !unwritten(lp, &zero_trip, h) {
            return None;
        }
    }
    let written: BTreeSet<HighVariableId> = inits.iter().filter_map(|i| fd.vbank().get(i.lhs)?.get_high()).collect();
    written.iter().all(|&h| dead_on_entry(lp, site, h)).then_some(inits)
}

/// The explicit value an implied COPY chain from `u` prints as.
fn printed_as(lp: &Loop, mut u: VarnodeId) -> VarnodeId {
    let fd = lp.fd;
    for _ in 0..4 {
        let Some(v) = fd.vbank().get(u) else { break };
        let Some(d) = v.get_def().and_then(|d| fd.obank().get(d)) else { break };
        if !v.is_implied() || d.code() != OpCode::CPUI_COPY {
            break;
        }
        let Some(x) = d.get_in(0) else { break };
        u = x;
    }
    u
}

/// The variable of `u`, a value the loop body writes as a statement, that only the
/// stack frame or memory does not hold.
fn carried_out(lp: &Loop, u: VarnodeId) -> Option<HighVariableId> {
    let fd = lp.fd;
    let v = fd.vbank().get(u)?;
    if v.is_implied() || v.is_addr_tied() || v.is_persist() || !v.is_written() {
        return None;
    }
    let d = fd.obank().get(v.get_def()?)?;
    if !d.get_parent().is_some_and(|b| lp.body.contains(&b)) || d.code() == OpCode::CPUI_MULTIEQUAL {
        return None;
    }
    v.get_high()
}

/// Can `k` be read where the guard was, with the value the skip path reads: a constant,
/// an explicit local variable defined before the guard, or an expression over those that
/// reads no memory and cannot trap.
fn available(lp: &Loop, site: &GuardSite, k: VarnodeId) -> bool {
    available_at(lp, site, k, 0)
}

fn available_at(lp: &Loop, site: &GuardSite, k: VarnodeId, depth: u32) -> bool {
    let fd = lp.fd;
    let Some(v) = fd.vbank().get(k) else { return false };
    if v.is_constant() {
        return true;
    }
    if depth > 8 || v.is_addr_tied() || v.is_persist() {
        return false;
    }
    if v.is_input() {
        return true;
    }
    let Some(d) = v.get_def() else { return false };
    if !v.is_implied() {
        return !in_region(lp, site, Some(site.skip), Some(lp.exit), d);
    }
    let Some(op) = fd.obank().get(d) else { return false };
    let traps = matches!(
        op.code(),
        OpCode::CPUI_LOAD | OpCode::CPUI_INT_DIV | OpCode::CPUI_INT_SDIV | OpCode::CPUI_INT_REM | OpCode::CPUI_INT_SREM
    );
    super::pure_value_op(op.code())
        && !traps
        && !op.is_call()
        && (0..op.num_input()).all(|i| op.get_in(i).is_some_and(|x| available_at(lp, site, x, depth + 1)))
}

/// Is op `d` in the guard's skip block `s`, the exit block `e`, `pre` or the loop body?
fn in_region(lp: &Loop, site: &GuardSite, s: Option<BlockId>, e: Option<BlockId>, d: OpId) -> bool {
    let Some(b) = lp.fd.obank().get(d).and_then(|o| o.get_parent()) else { return true };
    lp.body.contains(&b) || site.pre.contains(&b) || Some(b) == s || Some(b) == e
}

fn of_high(lp: &Loop, vn: Option<VarnodeId>, h: HighVariableId) -> bool {
    vn.and_then(|v| lp.fd.vbank().get(v)).is_some_and(|v| v.get_high() == Some(h))
}

/// No op in `blocks` writes `h`.
fn unwritten(lp: &Loop, blocks: &[BlockId], h: HighVariableId) -> bool {
    let fd = lp.fd;
    blocks.iter().all(|&b| {
        block_ops(fd, b).iter().all(|&o| !of_high(lp, fd.obank().get(o).and_then(|p| p.get_out()), h))
    })
}

/// Starting where the loop is entered, every path writes `h` before it reads it.
fn dead_on_entry(lp: &Loop, site: &GuardSite, h: HighVariableId) -> bool {
    let fd = lp.fd;
    let bb = fd.bblocks_ref();
    let start = site.pre.first().copied().unwrap_or(lp.header);
    let mut stack = vec![start];
    let mut seen = BTreeSet::new();
    let mut budget = 8192;
    while let Some(b) = stack.pop() {
        if !seen.insert(b) {
            continue;
        }
        let mut written = false;
        for o in block_ops(fd, b) {
            budget -= 1;
            if budget < 0 {
                return false;
            }
            let Some(p) = fd.obank().get(o) else { return false };
            let reads = (0..p.num_input()).any(|i| of_high(lp, p.get_in(i), h));
            let writes = of_high(lp, p.get_out(), h);
            if reads || (writes && matches!(p.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT)) {
                return false;
            }
            if writes {
                if p.get_out().and_then(|v| fd.vbank().get(v)).is_some_and(|v| v.is_implied()) {
                    return false;
                }
                written = true;
                break;
            }
        }
        if !written {
            stack.extend((0..bb.block(b).size_out()).map(|i| bb.block(b).get_out(i)));
        }
    }
    true
}

impl PrintC {
    /// The initial assignments a dropped guard leaves in its place.
    pub(crate) fn emit_loop_inits(&mut self, fd: &crate::funcdata::Funcdata, arch: &Architecture, guard: BlockId) {
        let Some(inits) = self.loop_tests.inits.get(&guard).cloned() else { return };
        for i in inits {
            self.emit.tag_line();
            let markup = self.op_markup(fd, i.anchor);
            let id = self.emit.begin_statement(&markup);
            self.push_op(&tokens::ASSIGNMENT, Some(op_key(i.anchor)));
            self.push_vn_explicit_ir(fd, arch, i.lhs, i.anchor);
            self.push_vn_ir(fd, arch, i.rhs, i.anchor);
            self.emit.end_statement(id);
            self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        }
    }
}
