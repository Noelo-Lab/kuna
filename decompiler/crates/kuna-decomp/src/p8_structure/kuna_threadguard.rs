//! (kuna `threadguard`) Send a rotated loop's guard skip edge back through the
//! test after the loop when the compiler jump-threaded it past that test.
//!
//! gcc rotates `for (; p; p = p->next) s += p->v; if (s == 0) F; R` into
//! `if (p) { s = 0; do ... while (p); if (s == 0) F; } else F; R` when the guard's
//! failure decides the test (the sum is still at its start value): the skip
//! edge `G -> F` no longer meets the loop's exit `H`, and `looptest` cannot
//! drop the guard.
//!
//! [`plan`] moves the edge `G -> T` to `G -> H` when `G` is the loop's own
//! guard ([`is_guard`]: the facts on `G -> T` decide that the latch's test,
//! read on the loop's start values, leaves for `H`) and evaluating `H` on the
//! edge's values provably reaches `T` with the same state:
//! - each MULTIEQUAL of `H` takes, from `G`, the value its loop input has after
//!   zero trips (the loop variable's input from the guarded arm), else the
//!   value `T` got from `G` or the value its storage holds at the end of `G`;
//! - every value defined in a block that dominates `H` but not `G` (the loop
//!   and the arm in front of it) and read where `H` dominates gets a new
//!   MULTIEQUAL in `H`, with its zero-trip value or the value of its storage at
//!   the end of `G` from the new edge; no such value means no move. A COPY of
//!   such a value with the same zero-trip value reads that value's MULTIEQUAL;
//! - a zero-trip value that is a constant COPY in the arm (gcc sank `s = 0`
//!   below the guard) moves up into `G`, ahead of its branch: the COPY writes a
//!   register or temporary and every read of it sits below the arm;
//! - every block on the walk from `H` holds only pure arithmetic (no load, call,
//!   store or division), reads only values available at the end of `G` or
//!   computed on the walk, and stays outside the loop;
//! - each two-way branch on the walk is decided by the facts on `G -> T` (the
//!   conditional edges on `G`'s dominator chain and `G`'s own branch) with the
//!   values substituted, and at least one is; an undecided branch rejects;
//! - the walk ends at `T`, and every MULTIEQUAL of `T` gets from the walk the
//!   value it got from `G`; or it ends at a return equal to `T`.
//!
//! The walk adds no effect and no read of memory and hands `T` (or an equal
//! return) the state `G` handed it; a value given to the new MULTIEQUALs and
//! not read on the walk is read only on paths the skip edge never takes before
//! it passes the loop again.  So the program is unchanged, and `looptest` then
//! sees a guard whose skip path meets the loop's exit.
//!
//! The skip edge may meet the loop's exit already, and differ from it only in where
//! a value comes from. `kuna_skipvalue.rs` then gives both one source.

use std::collections::HashMap;

use kuna_base::error::{KunaError, KunaResult};
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::block::block_flags;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_exitjoin::Loops;
use crate::p8_structure::kuna_latchthread::{
    branch_of, chain_facts, edge_fact, ex_of, implied, mask, pure_code, same, through_calls, Ex, EX_DEPTH,
};

/// Blocks the walk from `H` may visit.
const MAX_PATH: usize = 8;
/// Blocks the storage search walks up `X`'s dominator chain.
const MAX_UP: usize = 32;

/// One edge to move: `x -> t` becomes `x -> h`, and each MULTIEQUAL of `h`
/// takes the listed value from `x`.
struct Reroute {
    x: BlockId,
    t: BlockId,
    h: BlockId,
    hvals: Vec<(OpId, VarnodeId)>,
    /// Values `H`'s blocks read from above `H`, with the value `x` gives a new
    /// MULTIEQUAL in `H` for each.
    patches: Vec<(VarnodeId, VarnodeId)>,
    /// Constant COPYs of the guarded arm that move up into `x`, so their values
    /// reach `h` over the new edge.
    hoists: Vec<OpId>,
}

/// The loop the guard skips: its head, the head's in-edge from the guard's arm,
/// and the blocks between the guard and the head.
struct Zero {
    head: BlockId,
    slot: i32,
    pre: Vec<BlockId>,
}

pub(super) fn code(data: &Funcdata, op: OpId) -> OpCode {
    data.obank().get(op).unwrap().code()
}

pub(super) fn multiequals(data: &Funcdata, bl: BlockId) -> Vec<OpId> {
    data.bb_ops(bl).into_iter().filter(|&o| code(data, o) == OpCode::CPUI_MULTIEQUAL).collect()
}

/// Whether value `v` is available at the end of block `x`: a constant, an input,
/// or defined in a block that dominates `x`.
fn available(data: &Funcdata, v: VarnodeId, x: BlockId) -> bool {
    let vn = data.vbank().get(v).unwrap();
    if vn.is_constant() || vn.is_input() {
        return true;
    }
    if vn.is_free() {
        return false;
    }
    match vn.get_def().and_then(|d| data.obank().get(d).unwrap().get_parent()) {
        Some(db) => data.bblocks_ref().dominates(db, Some(x)),
        None => false,
    }
}

/// The value the storage of `out` holds at the end of `x`: the last write of that
/// storage in `x` or in a block on `x`'s dominator chain.
pub(super) fn storage_at(data: &Funcdata, out: VarnodeId, x: BlockId) -> Option<VarnodeId> {
    let o = data.vbank().get(out).unwrap();
    let (addr, size) = (o.get_addr().clone(), o.get_size());
    let mut cur = Some(x);
    for _ in 0..MAX_UP {
        let b = cur?;
        for op in data.bb_ops(b).into_iter().rev() {
            if let Some(w) = data.obank().get(op).unwrap().get_out() {
                let wv = data.vbank().get(w).unwrap();
                if wv.get_size() == size && *wv.get_addr() == addr {
                    return (!wv.is_free()).then_some(w);
                }
            }
        }
        cur = data.bblocks_ref().block(b).get_immed_dom();
    }
    None
}

/// The value `x` passes to a MULTIEQUAL of `t` over the same storage as `out`.
fn same_storage_phi_in(data: &Funcdata, out: VarnodeId, t: BlockId, x: BlockId) -> Option<VarnodeId> {
    let o = data.vbank().get(out).unwrap();
    let slot = data.bblocks_ref().block(t).get_in_index(x);
    for op in multiequals(data, t) {
        let p = data.obank().get(op).unwrap();
        let w = data.vbank().get(p.get_out()?).unwrap();
        if w.get_size() == o.get_size() && w.get_addr() == o.get_addr() {
            return p.get_in(slot);
        }
    }
    None
}

/// Whether `op` only feeds ops that dead code collects: its output is read by
/// nothing, or only by pure ops or loads that are themselves dead.
fn dead(data: &Funcdata, op: OpId, depth: u32) -> bool {
    let Some(out) = data.obank().get(op).unwrap().get_out() else { return false };
    depth > 0
        && data.vbank().get(out).unwrap().descend_iter().all(|d| {
            let c = code(data, d);
            (pure_code(c) || c == OpCode::CPUI_LOAD) && dead(data, d, depth - 1)
        })
}

/// The walk's state: the expression each value the walk defines has on the
/// rerouted edge.
struct Walk<'a> {
    data: &'a Funcdata,
    x: BlockId,
    env: HashMap<VarnodeId, Ex>,
    blocks: Vec<BlockId>,
    /// Values from above `H` that `X` does not see, with the value of their
    /// storage at the end of `X`: a new MULTIEQUAL in `H` joins the two.
    patches: std::cell::RefCell<Vec<(VarnodeId, VarnodeId)>>,
    zero: &'a Zero,
    hoists: std::cell::RefCell<Vec<OpId>>,
}

impl Walk<'_> {
    /// The value `v`, a MULTIEQUAL of the loop head or its input over a back
    /// edge, has when the loop runs zero times: the MULTIEQUAL's input from the
    /// guard's arm, when it is available at the end of the guard or is a
    /// constant COPY of the arm that may move up into it.
    fn zero_val(&self, mut v: VarnodeId) -> Option<VarnodeId> {
        let data = self.data;
        let slot = self.zero.slot;
        // A COPY of a loop value is that value.
        for _ in 0..4 {
            let Some(op) = data.vbank().get(v)?.get_def().and_then(|d| data.obank().get(d)) else { break };
            if op.code() != OpCode::CPUI_COPY {
                break;
            }
            v = op.get_in(0)?;
        }
        let phi = multiequals(data, self.zero.head).into_iter().find(|&o| {
            let p = data.obank().get(o).unwrap();
            p.get_out() == Some(v) || (0..p.num_input()).any(|i| i != slot && p.get_in(i) == Some(v))
        })?;
        let e = data.obank().get(phi)?.get_in(slot)?;
        let ev = data.vbank().get(e)?;
        if ev.is_constant() {
            return None;
        }
        if available(data, e, self.x) {
            return Some(e);
        }
        let d = ev.get_def()?;
        let dop = data.obank().get(d)?;
        let c = dop.get_in(0).and_then(|i| data.vbank().get(i));
        let local = !ev.is_addr_tied() && !ev.is_persist() && !ev.is_free() && {
            let t = ev.get_space().get_type();
            t == kuna_base::space::spacetype::IPTR_PROCESSOR || t == kuna_base::space::spacetype::IPTR_INTERNAL
        };
        if dop.code() != OpCode::CPUI_COPY
            || !c.is_some_and(|c| c.is_constant())
            || !local
            || !dop.get_parent().is_some_and(|p| self.zero.pre.contains(&p))
        {
            return None;
        }
        let mut h = self.hoists.borrow_mut();
        if !h.contains(&d) {
            h.push(d);
        }
        Some(e)
    }

    /// The expression of `v` on the rerouted edge: a value the walk defines is
    /// expanded (or looked up, for a MULTIEQUAL); any other value must be
    /// available at the end of `x`.
    fn ex(&self, v: VarnodeId, depth: u32) -> Option<Ex> {
        if let Some(e) = self.env.get(&v) {
            return Some(e.clone());
        }
        let vn = self.data.vbank().get(v).unwrap();
        if vn.is_constant() {
            return Some(Ex::Const(vn.get_size(), vn.get_offset() & mask(vn.get_size())));
        }
        let def = vn.get_def().map(|d| (d, self.data.obank().get(d).unwrap()));
        if let Some((_, op)) = def {
            if op.get_parent().is_some_and(|p| self.blocks.contains(&p)) {
                if depth == 0 || op.code() == OpCode::CPUI_MULTIEQUAL || !pure_code(op.code()) {
                    return None;
                }
                if op.code() == OpCode::CPUI_COPY {
                    return self.ex(op.get_in(0)?, depth - 1);
                }
                let mut args = Vec::with_capacity(op.num_input() as usize);
                for s in 0..op.num_input() {
                    args.push(self.ex(op.get_in(s)?, depth - 1)?);
                }
                return Some(Ex::Op(op.code(), vn.get_size(), args));
            }
        }
        if available(self.data, v, self.x) {
            return Some(outside_ex(self.data, v));
        }
        self.patch(v).map(|b| outside_ex(self.data, b))
    }

    /// The value `X` gives the new MULTIEQUAL in `H` for `v`, a value defined
    /// above `H` that stops dominating `H` once `X` enters it.
    fn patch(&self, v: VarnodeId) -> Option<VarnodeId> {
        self.patches.borrow().iter().find(|(u, _)| *u == v).map(|&(_, b)| b)
    }

    /// The value the new edge gives `v`: its zero-trip value, or the value of its
    /// storage at the end of `X`.
    fn fill(&self, v: VarnodeId) -> Option<VarnodeId> {
        let vn = self.data.vbank().get(v).unwrap();
        if vn.is_persist() || vn.is_free() {
            return None;
        }
        if let Some(b) = self.zero_val(v) {
            return Some(b);
        }
        if vn.is_addr_tied() || vn.get_space().get_type() != kuna_base::space::spacetype::IPTR_PROCESSOR {
            return None;
        }
        let b = storage_at(self.data, v, self.x)?;
        (available(self.data, b, self.x) && !self.data.vbank().get(b).unwrap().is_constant()).then_some(b)
    }

    /// Enter block `b` from `prev`: bind its MULTIEQUALs and check its ops.
    fn enter(&mut self, b: BlockId, prev: BlockId, last: bool) -> Option<()> {
        let slot = self.data.bblocks_ref().block(b).get_in_index(prev);
        if slot < 0 {
            return None;
        }
        let mut bound = Vec::new();
        for op in multiequals(self.data, b) {
            let p = self.data.obank().get(op).unwrap();
            bound.push((p.get_out()?, self.ex(p.get_in(slot)?, EX_DEPTH)?));
        }
        self.env.extend(bound);
        self.blocks.push(b);
        self.check_ops(b, last)
    }

    /// Every op of `b` runs on the new path: pure, reading what is there.
    fn check_ops(&self, b: BlockId, last: bool) -> Option<()> {
        for op in self.data.bb_ops(b) {
            let p = self.data.obank().get(op).unwrap();
            match p.code() {
                OpCode::CPUI_MULTIEQUAL => continue,
                // A branch's input 0 is its destination.
                OpCode::CPUI_BRANCH => continue,
                OpCode::CPUI_CBRANCH => {
                    let v = p.get_in(1)?;
                    if self.ex(v, EX_DEPTH).is_none() && !self.defined_here(v) {
                        return None;
                    }
                    continue;
                }
                OpCode::CPUI_RETURN if last => {}
                c if pure_code(c) => {}
                OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_CAST => {}
                // A load nothing reads (the stack guard's, before dead code
                // collects it) is gone from the output.
                OpCode::CPUI_LOAD if dead(self.data, op, 4) => continue,
                _ => return None,
            }
            for s in 0..p.num_input() {
                let v = p.get_in(s)?;
                if self.ex(v, EX_DEPTH).is_none() && !self.defined_here(v) {
                    return None;
                }
            }
        }
        Some(())
    }

    /// Whether `v` is defined in a block of the walk (its expression may exceed
    /// the expansion depth and still be defined on the path).
    fn defined_here(&self, v: VarnodeId) -> bool {
        let vn = self.data.vbank().get(v).unwrap();
        vn.get_def()
            .and_then(|d| self.data.obank().get(d).unwrap().get_parent())
            .is_some_and(|p| self.blocks.contains(&p))
    }
}

/// `v` as block `t` sees it from in-edge `slot`: through `t`'s own MULTIEQUALs
/// and COPYs.
fn ex_at(data: &Funcdata, t: BlockId, slot: i32, v: VarnodeId) -> Option<Ex> {
    let vn = data.vbank().get(v).unwrap();
    if let Some(d) = vn.get_def() {
        let op = data.obank().get(d).unwrap();
        if op.get_parent() == Some(t) {
            return match op.code() {
                OpCode::CPUI_MULTIEQUAL => Some(outside_ex(data, op.get_in(slot)?)),
                OpCode::CPUI_COPY => ex_at(data, t, slot, op.get_in(0)?),
                _ => None,
            };
        }
    }
    Some(outside_ex(data, v))
}

/// `e` with COPYs and the INDIRECTs of calls that leave a storage alone looked
/// through, so two spellings of one value compare equal.
fn canon(data: &Funcdata, e: Ex, depth: u32) -> Ex {
    match e {
        Ex::Op(OpCode::CPUI_COPY, _, mut a) if a.len() == 1 => canon(data, a.pop().unwrap(), depth),
        Ex::Op(c, s, a) => Ex::Op(c, s, a.into_iter().map(|x| canon(data, x, depth)).collect()),
        Ex::Leaf(v) if depth > 0 => {
            let u = through_calls(data, v);
            if u == v {
                Ex::Leaf(v)
            } else {
                canon(data, ex_of(data, u, EX_DEPTH), depth - 1)
            }
        }
        e => e,
    }
}

/// The expression of a value from outside the walk.
pub(super) fn outside_ex(data: &Funcdata, v: VarnodeId) -> Ex {
    canon(data, ex_of(data, v, EX_DEPTH), 4)
}

pub(super) fn equal(a: &Ex, b: &Ex) -> bool {
    match (a, b) {
        (Ex::Const(sa, va), Ex::Const(sb, vb)) => sa == sb && va == vb,
        _ => same(a, b),
    }
}

/// A RETURN with no halt type ending `b`.
fn return_of(data: &Funcdata, b: BlockId) -> Option<OpId> {
    let op = data.bb_op_tail(b)?;
    let o = data.obank().get(op)?;
    (o.code() == OpCode::CPUI_RETURN && !o.is_dead() && o.get_halt_type() == 0).then_some(op)
}

/// Whether the walk's return block `l` equals `x`'s return block `t`: same
/// returned values and the same COPYs into the same storage.
fn same_return(w: &Walk, t: BlockId, l: BlockId) -> Option<()> {
    let data = w.data;
    let tb = data.bblocks_ref().block(t);
    if tb.size_out() != 0 || tb.is_entry_point() || tb.get_flags() & block_flags::f_stack_scope_boundary != 0 {
        return None;
    }
    let slot = tb.get_in_index(w.x);
    let (rt, rl) = (return_of(data, t)?, return_of(data, l)?);
    for op in data.bb_ops(t) {
        if !matches!(code(data, op), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_COPY | OpCode::CPUI_RETURN) {
            return None;
        }
    }
    let (ot, ol) = (data.obank().get(rt).unwrap(), data.obank().get(rl).unwrap());
    if ot.num_input() != ol.num_input() {
        return None;
    }
    for i in 0..ot.num_input() {
        let a = ex_at(data, t, slot, ot.get_in(i)?)?;
        let b = w.ex(ol.get_in(i)?, EX_DEPTH)?;
        if !equal(&a, &b) {
            return None;
        }
    }
    // COPYs no op reads: the return copies of globals and the like.
    let copies = |b: BlockId| -> Vec<(OpId, VarnodeId)> {
        data.bb_ops(b)
            .into_iter()
            .filter_map(|o| {
                let p = data.obank().get(o).unwrap();
                let out = p.get_out()?;
                (p.code() == OpCode::CPUI_COPY && data.vbank().get(out).unwrap().has_no_descend()).then_some((o, out))
            })
            .collect()
    };
    let (ct, cl) = (copies(t), copies(l));
    if ct.len() != cl.len() {
        return None;
    }
    for &(op, out) in &ct {
        let o = data.vbank().get(out).unwrap();
        let (addr, size) = (o.get_addr().clone(), o.get_size());
        let &(lop, _) = cl.iter().find(|&&(_, lo)| {
            let lv = data.vbank().get(lo).unwrap();
            *lv.get_addr() == addr && lv.get_size() == size
        })?;
        let a = ex_at(data, t, slot, data.obank().get(op).unwrap().get_in(0)?)?;
        let b = w.ex(data.obank().get(lop).unwrap().get_in(0)?, EX_DEPTH)?;
        if !equal(&a, &b) {
            return None;
        }
    }
    Some(())
}

/// A comparison of an expression against a constant: `(e, code, k, e_left)`.
fn cmp_const(e: &Ex) -> Option<(&Ex, OpCode, i32, u64, bool)> {
    let Ex::Op(c, _, a) = e else { return None };
    if a.len() != 2 {
        return None;
    }
    use OpCode::*;
    if !matches!(c, CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_LESS | CPUI_INT_LESSEQUAL | CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL) {
        return None;
    }
    match (&a[0], &a[1]) {
        (Ex::Const(..), Ex::Const(..)) => None,
        (x, Ex::Const(s, k)) => Some((x, *c, *s, *k, true)),
        (Ex::Const(s, k), x) => Some((x, *c, *s, *k, false)),
        _ => None,
    }
}

/// The values `e` may take given `holds` of the comparison `(code, k,
/// e_left)`: `(signed range, unsigned range, value excluded)`.
fn bound(code: OpCode, size: i32, k: u64, left: bool, holds: bool) -> (Option<(i64, i64)>, Option<(u64, u64)>, Option<u64>) {
    use OpCode::*;
    let m = mask(size);
    let (smin, smax) = (sext_of(1u64 << (size * 8 - 1), size), sext_of(m >> 1, size));
    let sk = sext_of(k, size);
    // Normalize to `e OP k` with OP one of <, <=, ==, !=, then negate if needed.
    let (code, holds) = match (code, left) {
        (CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL, _) => (code, holds),
        (_, true) => (code, holds),
        // k < e  ==  !(e <= k);  k <= e  ==  !(e < k)
        (CPUI_INT_LESS, false) => (CPUI_INT_LESSEQUAL, !holds),
        (CPUI_INT_LESSEQUAL, false) => (CPUI_INT_LESS, !holds),
        (CPUI_INT_SLESS, false) => (CPUI_INT_SLESSEQUAL, !holds),
        (CPUI_INT_SLESSEQUAL, false) => (CPUI_INT_SLESS, !holds),
        _ => return (None, None, None),
    };
    match (code, holds) {
        (CPUI_INT_EQUAL, true) | (CPUI_INT_NOTEQUAL, false) => (Some((sk, sk)), Some((k, k)), None),
        (CPUI_INT_EQUAL, false) | (CPUI_INT_NOTEQUAL, true) => (None, None, Some(k)),
        (CPUI_INT_LESS, true) => (None, if k == 0 { Some((1, 0)) } else { Some((0, k - 1)) }, None),
        (CPUI_INT_LESS, false) => (None, Some((k, m)), None),
        (CPUI_INT_LESSEQUAL, true) => (None, Some((0, k)), None),
        (CPUI_INT_LESSEQUAL, false) => (None, if k == m { Some((1, 0)) } else { Some((k + 1, m)) }, None),
        (CPUI_INT_SLESS, true) => (if sk == smin { Some((1, 0)) } else { Some((smin, sk - 1)) }, None, None),
        (CPUI_INT_SLESS, false) => (Some((sk, smax)), None, None),
        (CPUI_INT_SLESSEQUAL, true) => (Some((smin, sk)), None, None),
        (CPUI_INT_SLESSEQUAL, false) => (if sk == smax { Some((1, 0)) } else { Some((sk + 1, smax)) }, None, None),
        _ => (None, None, None),
    }
}

fn sext_of(v: u64, size: i32) -> i64 {
    if size >= 8 {
        return v as i64;
    }
    let shift = 64 - size * 8;
    ((v << shift) as i64) >> shift
}

/// Whether the facts decide `goal`: by [`implied`], or by the ranges the
/// facts' comparisons against constants put on the expression `goal` compares.
fn decide(facts: &[(Ex, bool)], goal: &Ex) -> Option<bool> {
    if implied(facts, goal, true) {
        return Some(true);
    }
    if implied(facts, goal, false) {
        return Some(false);
    }
    let (g, gneg) = crate::p8_structure::kuna_latchthread::strip(goal);
    let (e, gc, size, gk, gleft) = cmp_const(g)?;
    if size > 8 {
        return None;
    }
    let (mut slo, mut shi) = (sext_of(1u64 << (size * 8 - 1), size), sext_of(mask(size) >> 1, size));
    let (mut ulo, mut uhi) = (0u64, mask(size));
    let mut not: Vec<u64> = Vec::new();
    for (f, holds) in facts {
        let (f, fneg) = crate::p8_structure::kuna_latchthread::strip(f);
        let Some((fe, fc, fs, fk, fleft)) = cmp_const(f) else { continue };
        if fs != size || !same(fe, e) {
            continue;
        }
        let (sr, ur, ex) = bound(fc, size, fk, fleft, *holds != fneg);
        if let Some((a, b)) = sr {
            slo = slo.max(a);
            shi = shi.min(b);
        }
        if let Some((a, b)) = ur {
            ulo = ulo.max(a);
            uhi = uhi.min(b);
        }
        not.extend(ex);
    }
    // Does every value in the ranges make `goal` hold (or fail)?
    let (sr, ur, ex) = bound(gc, size, gk, gleft, true);
    let empty = slo > shi || ulo > uhi;
    if empty {
        return None;
    }
    let inside = |(a, b): (i64, i64)| slo >= a && shi <= b;
    let outside = |(a, b): (i64, i64)| shi < a || slo > b;
    let uinside = |(a, b): (u64, u64)| ulo >= a && uhi <= b;
    let uoutside = |(a, b): (u64, u64)| uhi < a || ulo > b;
    let sk = sext_of(gk, size);
    let verdict = match (sr, ur, ex) {
        // goal: e == k
        (Some(r), Some(_), None) => {
            if outside(r) || uoutside((gk, gk)) || not.contains(&gk) {
                Some(false)
            } else if inside(r) || uinside((gk, gk)) {
                Some(true)
            } else {
                None
            }
        }
        // goal: e != k
        (None, None, Some(_)) => {
            if (slo > sk || shi < sk) || (ulo > gk || uhi < gk) || not.contains(&gk) {
                Some(true)
            } else if (slo == sk && shi == sk) || (ulo == gk && uhi == gk) {
                Some(false)
            } else {
                None
            }
        }
        (Some(r), None, None) => {
            if inside(r) {
                Some(true)
            } else if outside(r) {
                Some(false)
            } else {
                None
            }
        }
        (None, Some(r), None) => {
            if uinside(r) {
                Some(true)
            } else if uoutside(r) {
                Some(false)
            } else {
                None
            }
        }
        _ => None,
    };
    verdict.map(|v| v != gneg)
}

/// The reroute of exit `x -> t` through exit target `h` of loop `comp`, when
/// it is proven to change nothing.
fn plan(data: &Funcdata, loops: &Loops, comp: usize, zero: &Zero, x: BlockId, t: BlockId, h: BlockId) -> Option<Reroute> {
    let g = data.bblocks_ref();
    let xb = g.block(x);
    if xb.get_out(0) == h || xb.get_out(1) == h {
        return None;
    }
    let mut w = Walk {
        data,
        x,
        env: HashMap::new(),
        blocks: Vec::new(),
        patches: std::cell::RefCell::new(Vec::new()),
        zero,
        hoists: std::cell::RefCell::new(Vec::new()),
    };
    // H's values on the new edge: what the loop's exit test hands H after zero
    // trips, else the storage's value at the end of X.
    let hb = g.block(h);
    let mut hvals = Vec::new();
    for op in multiequals(data, h) {
        let p = data.obank().get(op).unwrap();
        let out = p.get_out()?;
        let latch_in = (0..hb.size_in()).find_map(|j| {
            let pb = g.block(hb.get_in(j));
            let latch = loops.cycle_of(data, hb.get_in(j)) == Some(comp)
                && (0..pb.size_out()).any(|k| pb.is_back_edge_out(k));
            if latch { w.zero_val(p.get_in(j as i32)?) } else { None }
        });
        let v = match latch_in {
            Some(v) => v,
            None => {
                let v = same_storage_phi_in(data, out, t, x).or_else(|| storage_at(data, out, x))?;
                if !available(data, v, x) || data.vbank().get(v).unwrap().is_constant() {
                    return None;
                }
                v
            }
        };
        hvals.push((op, v));
    }
    // Values defined in blocks that dominate H but not X (the loop, the guarded
    // arm) and read where H dominates: each gets a MULTIEQUAL in H.
    let mut d = hb.get_immed_dom();
    let mut patches = Vec::new();
    while let Some(db) = d {
        if g.dominates(db, Some(x)) {
            break;
        }
        for op in data.bb_ops(db) {
            let Some(v) = data.obank().get(op).unwrap().get_out() else { continue };
            if uses_under(data, v, h).is_empty() {
                continue;
            }
            let b = w.fill(v)?;
            patches.push((v, b));
        }
        d = g.block(db).get_immed_dom();
    }
    w.patches = std::cell::RefCell::new(patches);
    let mut facts: Vec<(Ex, bool)> = Vec::new();
    chain_facts(data, x, None, &mut facts);
    facts.push(edge_fact(data, x, t)?);
    let facts: Vec<(Ex, bool)> = facts.into_iter().map(|(e, b)| (canon(data, e, 4), b)).collect();
    if !is_guard(&w, loops, comp, h, &facts) {
        return None;
    }

    for &(op, v) in &hvals {
        let out = data.obank().get(op).unwrap().get_out()?;
        w.env.insert(out, outside_ex(data, v));
    }
    w.blocks.push(h);
    let mut prev = x;
    let mut cur = h;
    // The walk must cross a test: an exit that reaches the same code without one
    // is a shared return, not a threaded test.
    let mut decided = false;
    for step in 0..MAX_PATH {
        if loops.cycle_of(data, cur) == Some(comp) {
            return None;
        }
        if cur == t {
            // The walk reaches T itself: each MULTIEQUAL gets what X gave it.
            let tb = g.block(t);
            let (sp, sx) = (tb.get_in_index(prev), tb.get_in_index(x));
            for op in multiequals(data, t) {
                let p = data.obank().get(op).unwrap();
                let a = w.ex(p.get_in(sp)?, EX_DEPTH)?;
                let b = outside_ex(data, p.get_in(sx)?);
                if !available(data, p.get_in(sx)?, x) || !equal(&a, &b) {
                    return None;
                }
            }
            return decided.then(|| Reroute { x, t, h, hvals, patches: w.patches.take(), hoists: w.hoists.take() });
        }
        let cb = g.block(cur);
        let last = cb.size_out() == 0;
        if step == 0 { w.check_ops(h, last)? } else { w.enter(cur, prev, last)? }
        match cb.size_out() {
            0 => {
                if !decided {
                    return None;
                }
                return same_return(&w, t, cur).map(|_| Reroute { x, t, h, hvals, patches: w.patches.take(), hoists: w.hoists.take() });
            }
            1 => {
                prev = cur;
                cur = cb.get_out(0);
            }
            2 => {
                let (cbr, tt) = branch_of(data, cur)?;
                let goal = w.ex(data.obank().get(cbr).unwrap().get_in(1)?, EX_DEPTH)?;
                let verdict = decide(&facts, &goal);
                let next = if verdict == Some(true) {
                    tt
                } else if verdict == Some(false) {
                    if cb.get_out(0) == tt {
                        cb.get_out(1)
                    } else {
                        cb.get_out(0)
                    }
                } else {
                    return None;
                };
                decided = true;
                prev = cur;
                cur = next;
            }
            _ => return None,
        }
        if w.blocks.contains(&cur) {
            return None;
        }
    }
    None
}

/// Whether `X` is the loop's own guard: on the skip edge, the latch's test of
/// the loop's values after zero trips would leave for `H`. A test above the
/// loop that the loop does not repeat stays where the source put it.
fn is_guard(w: &Walk, loops: &Loops, comp: usize, h: BlockId, facts: &[(Ex, bool)]) -> bool {
    let kept = w.hoists.borrow().len();
    let ok = latch_leaves(w, loops, comp, h, facts);
    w.hoists.borrow_mut().truncate(kept);
    ok
}

fn latch_leaves(w: &Walk, loops: &Loops, comp: usize, h: BlockId, facts: &[(Ex, bool)]) -> bool {
    let data = w.data;
    let g = data.bblocks_ref();
    let hb = g.block(h);
    let mut ok = false;
    for j in 0..hb.size_in() {
        let l = hb.get_in(j);
        let lb = g.block(l);
        if loops.cycle_of(data, l) != Some(comp) || !(0..lb.size_out()).any(|k| lb.is_back_edge_out(k)) {
            continue;
        }
        let Some((cbr, tt)) = branch_of(data, l) else { return false };
        let Some(goal) = data.obank().get(cbr).unwrap().get_in(1).and_then(|v| zero_ex(w, loops, comp, v, EX_DEPTH)) else {
            return false;
        };
        if decide(facts, &goal) != Some(tt == h) {
            return false;
        }
        ok = true;
    }
    ok
}

/// `v`, computed in the loop, as the latch sees it after zero trips: a loop
/// value is its entry value, an op of the loop is expanded.
fn zero_ex(w: &Walk, loops: &Loops, comp: usize, v: VarnodeId, depth: u32) -> Option<Ex> {
    let data = w.data;
    let vn = data.vbank().get(v).unwrap();
    if vn.is_constant() {
        return Some(Ex::Const(vn.get_size(), vn.get_offset() & mask(vn.get_size())));
    }
    if let Some(e) = w.zero_val(v) {
        return Some(outside_ex(data, e));
    }
    let op = vn.get_def().and_then(|d| data.obank().get(d));
    match op {
        Some(op) if op.get_parent().is_some_and(|p| loops.cycle_of(data, p) == Some(comp)) => {
            if depth == 0 || op.code() == OpCode::CPUI_MULTIEQUAL || !pure_code(op.code()) {
                return None;
            }
            if op.code() == OpCode::CPUI_COPY {
                return zero_ex(w, loops, comp, op.get_in(0)?, depth - 1);
            }
            let mut args = Vec::with_capacity(op.num_input() as usize);
            for s in 0..op.num_input() {
                args.push(zero_ex(w, loops, comp, op.get_in(s)?, depth - 1)?);
            }
            Some(Ex::Op(op.code(), vn.get_size(), args))
        }
        _ => available(data, v, w.x).then(|| outside_ex(data, v)),
    }
}

/// The guard of loop `comp` entered at `head`: the two-way block above the
/// loop's single entry, reached through blocks of one way in and one way out,
/// and its edge that skips the loop.
fn guard_of(data: &Funcdata, loops: &Loops, comp: usize, head: BlockId) -> Option<(BlockId, BlockId, Zero)> {
    let g = data.bblocks_ref();
    let hb = g.block(head);
    let mut entry = None;
    for j in 0..hb.size_in() {
        let p = hb.get_in(j);
        if loops.cycle_of(data, p) == Some(comp) {
            continue;
        }
        if entry.is_some() {
            return None;
        }
        entry = Some(p);
    }
    let mut prev = head;
    let mut cur = entry?;
    let slot = hb.get_in_index(cur);
    let mut pre = Vec::new();
    for _ in 0..4 {
        let cb = g.block(cur);
        if cb.size_out() == 2 {
            let other = if cb.get_out(0) == prev { cb.get_out(1) } else { cb.get_out(0) };
            if other == prev || loops.cycle_of(data, other) == Some(comp) {
                return None;
            }
            return Some((cur, other, Zero { head, slot, pre }));
        }
        if cb.size_out() != 1 || cb.size_in() != 1 {
            return None;
        }
        pre.push(cur);
        prev = cur;
        cur = cb.get_in(0);
    }
    None
}

/// The own guard `x` of a loop, whose skip edge goes where the loop's test leaves for.
pub(super) struct Skipped {
    pub(super) x: BlockId,
    zero: Zero,
}

impl Skipped {
    /// The guard of loop `comp`, entered at `head` only, if it skips to `t` and the
    /// loop's test leaves for one of `exits`, from where `t` is reached too.
    pub(super) fn new(
        data: &Funcdata,
        loops: &Loops,
        comp: usize,
        head: BlockId,
        t: BlockId,
        exits: &[BlockId],
    ) -> Option<Self> {
        let (x, skip, zero) = guard_of(data, loops, comp, head)?;
        if skip != t {
            return None;
        }
        let mut facts: Vec<(Ex, bool)> = Vec::new();
        chain_facts(data, x, None, &mut facts);
        facts.push(edge_fact(data, x, t)?);
        let facts: Vec<(Ex, bool)> = facts.into_iter().map(|(e, b)| (canon(data, e, 4), b)).collect();
        let skipped = Skipped { x, zero };
        exits.iter().any(|&h| is_guard(&skipped.walk(data), loops, comp, h, &facts)).then_some(skipped)
    }

    fn walk<'a>(&'a self, data: &'a Funcdata) -> Walk<'a> {
        Walk {
            data,
            x: self.x,
            env: HashMap::new(),
            blocks: Vec::new(),
            patches: Default::default(),
            zero: &self.zero,
            hoists: Default::default(),
        }
    }

    /// What the loop's value `v` was before the loop, if it reaches the end of `x`.
    pub(super) fn value_before(&self, data: &Funcdata, v: VarnodeId) -> Option<VarnodeId> {
        self.walk(data).zero_val(v).filter(|&before| available(data, before, self.x))
    }
}

/// The first guard skip edge that may move to an exit target of its loop.
fn find(data: &Funcdata) -> Option<Reroute> {
    let Some(loops) = Loops::new(data) else { return None };
    let g = data.bblocks_ref();
    let root = g.root?;
    let n = g.block(root).get_size();
    // Per loop: its heads (entered from outside) and its exit targets.
    let mut heads: HashMap<usize, Vec<BlockId>> = HashMap::new();
    let mut targets: HashMap<usize, Vec<BlockId>> = HashMap::new();
    for i in 0..n {
        let b = g.block(root).get_block(i);
        let Some(c) = loops.cycle_of(data, b) else { continue };
        let bb = g.block(b);
        if (0..bb.size_in()).any(|j| loops.cycle_of(data, bb.get_in(j)) != Some(c)) {
            heads.entry(c).or_default().push(b);
        }
        let test = (0..bb.size_in()).any(|j| bb.is_back_edge_in(j)) || (0..bb.size_out()).any(|j| bb.is_back_edge_out(j));
        if !test {
            continue;
        }
        for e in 0..bb.size_out() {
            let s = bb.get_out(e);
            if loops.cycle_of(data, s) != Some(c) {
                let t = targets.entry(c).or_default();
                if !t.contains(&s) {
                    t.push(s);
                }
            }
        }
    }
    let mut comps: Vec<usize> = heads.keys().copied().collect();
    comps.sort_unstable();
    for c in comps {
        let hs = &heads[&c];
        if hs.len() != 1 {
            continue;
        }
        let Some(ts) = targets.get(&c) else { continue };
        let Some((gd, t, zero)) = guard_of(data, &loops, c, hs[0]) else { continue };
        if branch_of(data, gd).is_none() || ts.contains(&t) {
            continue;
        }
        for &h in ts {
            if let Some(r) = plan(data, &loops, c, &zero, gd, t, h) {
                return Some(r);
            }
        }
    }
    None
}

/// The reads of `v` at sites `h` dominates: `(op, input slot)`, a MULTIEQUAL's
/// read sitting at the end of the block its slot comes from.
fn uses_under(data: &Funcdata, v: VarnodeId, h: BlockId) -> Vec<(OpId, i32)> {
    let g = data.bblocks_ref();
    let vn = data.vbank().get(v).unwrap();
    let mut out = Vec::new();
    for u in vn.descend_iter() {
        let op = data.obank().get(u).unwrap();
        let Some(p) = op.get_parent() else { continue };
        for s in 0..op.num_input() {
            if op.get_in(s) != Some(v) {
                continue;
            }
            let site = if op.code() == OpCode::CPUI_MULTIEQUAL { g.block(p).get_in(s) } else { p };
            if g.dominates(h, Some(site)) {
                out.push((u, s));
            }
        }
    }
    out
}

/// Move `r.x`'s edge from `r.t` to `r.h`.
fn apply(data: &mut Funcdata, r: &Reroute) -> KunaResult<()> {
    // The reads each new MULTIEQUAL takes over, on the graph before the move.
    let mut uses: HashMap<VarnodeId, Vec<(OpId, i32)>> =
        r.patches.iter().map(|&(v, _)| (v, uses_under(data, v, r.h))).collect();
    let tb = data.bblocks_ref().block(r.t);
    let sx = tb.get_in_index(r.x);
    // A read by a MULTIEQUAL of T moves down one slot when X's slot goes.
    let tphis = multiequals(data, r.t);
    for list in uses.values_mut() {
        for (op, s) in list.iter_mut() {
            if *s > sx && tphis.contains(op) {
                *s -= 1;
            }
        }
    }
    if tb.size_in() > 1 {
        for op in multiequals(data, r.t) {
            data.op_remove_input(op, sx);
            data.op_zero_multi(op)?;
        }
    }
    // The constant COPYs the new edge needs move up into X, ahead of its branch.
    for &op in &r.hoists {
        let tail = data.bb_op_tail(r.x).ok_or_else(|| KunaError::lowlevel("threadguard: guard has no branch"))?;
        data.op_uninsert(op);
        data.op_insert_before(op, tail);
    }
    data.bblocks_mut().switch_edge(r.x, r.t, r.h);
    let slot = data.bblocks_ref().block(r.h).get_in_index(r.x);
    for &(op, v) in &r.hvals {
        data.op_insert_input(op, v, slot)?;
    }
    // A value H's blocks read from above H: a MULTIEQUAL in H of it and the
    // value of its storage at the end of X, read wherever H dominates the read.
    // A COPY of another such value that takes the same value from X reads that
    // value's MULTIEQUAL: the two are equal on every edge into H.
    let alias_of = |data: &Funcdata, v: VarnodeId, b: VarnodeId| {
        let mut c = v;
        for _ in 0..4 {
            let op = data.vbank().get(c)?.get_def().and_then(|d| data.obank().get(d))?;
            if op.code() != OpCode::CPUI_COPY {
                return None;
            }
            c = op.get_in(0)?;
            if r.patches.iter().any(|&(u, ub)| u == c && ub == b) {
                return Some(c);
            }
        }
        None
    };
    let aliases: HashMap<VarnodeId, VarnodeId> =
        r.patches.iter().filter_map(|&(v, b)| alias_of(data, v, b).map(|u| (v, u))).collect();
    let mut made: HashMap<VarnodeId, VarnodeId> = HashMap::new();
    for &(v, b) in &r.patches {
        if aliases.contains_key(&v) {
            continue;
        }
        let (addr, size) = {
            let vn = data.vbank().get(v).ok_or_else(|| KunaError::lowlevel("threadguard: stale value"))?;
            (vn.get_addr().clone(), vn.get_size())
        };
        let uses = uses.remove(&v).unwrap_or_default();
        let n = data.bblocks_ref().block(r.h).size_in();
        let ins: Vec<VarnodeId> = (0..n).map(|i| if i == slot { b } else { v }).collect();
        let pc = data.bb_op_head(r.h).and_then(|o| data.obank().get(o)).map(|o| o.get_addr().clone()).unwrap_or_else(|| addr.clone());
        let phi = data.new_op(n, pc);
        data.op_set_opcode(phi, crate::typeop::type_op_for(OpCode::CPUI_MULTIEQUAL));
        let out = data.new_varnode_out(size, &addr, phi)?;
        data.op_set_all_input(phi, &ins)?;
        data.op_insert_begin(phi, r.h);
        for (u, s) in uses {
            data.op_set_input(u, out, s)?;
        }
        made.insert(v, out);
    }
    for (&c, &u) in &aliases {
        let mut root = u;
        for _ in 0..r.patches.len() {
            match aliases.get(&root) {
                Some(&next) => root = next,
                None => break,
            }
        }
        let out = *made.get(&root).ok_or_else(|| KunaError::lowlevel("threadguard: alias without MULTIEQUAL"))?;
        for (op, s) in uses.remove(&c).unwrap_or_default() {
            data.op_set_input(op, out, s)?;
        }
    }
    data.structure_reset();
    Ok(())
}

/// Send a rotated loop's guard skip edge back through the post-loop test (`threadguard on`).
pub struct ActionThreadGuard {
    base: ActionBase,
}

impl ActionThreadGuard {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionThreadGuard {
            base: ActionBase::new(crate::action::ruleflags::rule_onceperfunc, "threadguard", g),
        })
    }
}

impl Action for ActionThreadGuard {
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
        Some(Box::new(ActionThreadGuard { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().thread_guard
            || crate::p3_dataflow::kuna_unoptimized::is_unoptimized(data)
            || crate::p3_dataflow::kuna_unoptimized::frame_pointer(data)
        {
            return 0;
        }
        self.base_mut().count += crate::p8_structure::kuna_skipvalue::apply(data);
        let mut moved = 0;
        for _ in 0..8 {
            let Some(r) = find(data) else { break };
            if apply(data, &r).is_err() {
                break;
            }
            moved += 1;
        }
        if moved == 0 {
            return 0;
        }
        if data.remove_unreachable_blocks(false, true).is_err() {
            return 0;
        }
        self.base_mut().count += moved;
        0
    }
}
