//! (kuna) `countedwalk` -- a pointer walk over a stack buffer that a counter
//! ends reaches no further than the count allows.
//!
//! An indexed stack base gets room for four elements (`MapState::gatherOpen`)
//! unless `arrayextent` can bound its index. A base that starts a pointer walk
//! has no index to bound: the pointer is a loop `MULTIEQUAL`, so the buffer
//! ends after four elements and the slots the walk reaches past them are laid
//! out as scalars of their own. The printed walk then runs off the declared
//! array:
//!
//! ```text
//!   add  x11, sp, #0x40      ; p = buf + i
//!   add  x11, x11, x24
//!   sub  x8, x8, x24         ; n = len - i
//! loop:
//!   ldrb w13, [x11], #1      ; *p++
//!   ...
//!   subs x8, x8, #1          ; --n
//!   b.ne loop
//! ```
//!
//! With the option on, an indexed base whose every use enters such a walk gets
//! room for every element the walk may touch, when the walk's reach can be
//! bounded:
//!
//! - The pointer is a `MULTIEQUAL` in the header of a natural loop: the base
//!   arrives on an entry edge, and every back edge carries the pointer plus one
//!   positive constant `step`. The entry pointer adds nothing to the base's
//!   offset with a negative sign, so the walk starts at or above it. Every use
//!   of the pointer is a dereference at a constant offset at or above it, an
//!   additive step towards one, the loop `MULTIEQUAL` or a comparison; anything
//!   else (a call argument, a stored or returned pointer, another phi) declines
//!   the walk.
//! - A counter in the same header carries one constant `delta` on every back
//!   edge, and a loop block that dominates every back edge leaves the loop
//!   exactly when the counter, or the value its back edges carry, equals a
//!   value the loop does not change (`==`, `!=`, through `BOOL_NEGATE` and
//!   `COPY`). No other block leaves the loop, or the count is not where the
//!   walk stops. `delta` divides `step`, so the walk takes `(end - count) / delta`
//!   steps, assuming it ends by its count rather than wrapping around.
//! - The pointer's entry value, the counter's on the same edge and the end
//!   value are sums of constant multiples of leaf values. The walk's last byte,
//!   the entry pointer plus `step` times the steps and the widest dereference
//!   every round makes (one the exit test comes before is a `step` short),
//!   is then the stack pointer plus such a sum, in which a leaf added to both
//!   the pointer and the count cancels (`(buf + i) + (len - i)`).
//! - Each leaf left has an upper bound the function compares it against: a
//!   constant, or the maximum of the value-set analysis upstream runs for load
//!   guards (`len < 64 ? len : 64`) when a comparison names it. `x & m` is at
//!   most `m` and at most `x` when `x` has such a bound. A width, a mask, a
//!   shift (`(bits + 7) >> 3`) or a test for zero is none: it says nothing of
//!   the array. A leaf subtracted contributes its lower bound, or zero.
//!
//! The base then gets room up to that bound (a bound past [`MAX_REACH`] is
//! none), and no further than the next pointer base above it, when the function
//! itself stores every byte up to there. ChaCha20 writes all sixteen words of its
//! block; `if (n > 64) n = 64` over an `a[8]` limits the input and runs past
//! everything the function stores, so it says nothing of the array, and room up to
//! there would take in the locals after it. The bound may stop
//! short of the array, so `arrayextent` still extends the base as before and the
//! room only adds to it. The room is index evidence
//! on the open range, so upstream's merge joins the following slots of the
//! array's element width into the array, and still ends it at a slot of
//! another width (a 16-byte vector store split into two 8-byte halves past an
//! array of bytes). A walk none of this proves leaves the base as before.
//!
//! The option is off by default. A count clamped to more than the array holds, but
//! to no more than the array and the locals after it that the function fills too
//! (`n > 11` over `int a[8]` and three more ints), looks the same as ChaCha20's
//! block and takes those locals in.

use std::collections::BTreeSet;
use std::rc::Rc;

use kuna_base::address::{sign_extend, Address};
use kuna_base::space::AddrSpace;
use kuna_base::types::{int4, intb, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// How far a linear form follows definitions.
const FORM_DEPTH: u32 = 12;
/// Most leaves a linear form may hold.
const MAX_TERMS: usize = 8;
/// How far an additive chain from a phi is followed.
const STEP_DEPTH: u32 = 8;
/// Most values the dereference search visits.
const USE_BUDGET: usize = 256;
/// Widest reach, in bytes, a walk may establish.
const MAX_REACH: intb = 0x10000;

/// `constant + Σ coef · leaf`, over the integers.
#[derive(Clone, Debug, Default)]
struct Linear {
    constant: i128,
    terms: Vec<(VarnodeId, i128)>,
}

impl Linear {
    fn constant(c: i128) -> Linear {
        Linear { constant: c, terms: Vec::new() }
    }

    fn leaf(vn: VarnodeId) -> Linear {
        Linear { constant: 0, terms: vec![(vn, 1)] }
    }

    /// `self + k · other`, or `None` past [`MAX_TERMS`] leaves.
    fn add(mut self, other: &Linear, k: i128) -> Option<Linear> {
        self.constant = self.constant.checked_add(other.constant.checked_mul(k)?)?;
        for &(vn, c) in &other.terms {
            let c = c.checked_mul(k)?;
            match self.terms.iter_mut().find(|(v, _)| *v == vn) {
                Some(t) => t.1 = t.1.checked_add(c)?,
                None => self.terms.push((vn, c)),
            }
        }
        self.terms.retain(|&(_, c)| c != 0);
        (self.terms.len() <= MAX_TERMS).then_some(self)
    }

    fn scale(self, k: i128) -> Option<Linear> {
        Linear::constant(0).add(&self, k)
    }

    fn coef(&self, vn: VarnodeId) -> i128 {
        self.terms.iter().find(|(v, _)| *v == vn).map_or(0, |&(_, c)| c)
    }
}

fn constant(fd: &Funcdata, vn: VarnodeId) -> Option<i64> {
    let v = fd.vbank().get(vn)?;
    if !v.is_constant() {
        return None;
    }
    Some(sign_extend(v.get_offset() as i64, v.get_size() * 8 - 1))
}

fn def_op(fd: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    fd.vbank().get(vn)?.get_def()
}

/// `vn` as a linear form of the values it is built from by additions,
/// subtractions, negations and multiplications by constants; anything else is
/// a leaf.
fn linear(fd: &Funcdata, vn: VarnodeId, depth: u32) -> Option<Linear> {
    if let Some(c) = constant(fd, vn) {
        return Some(Linear::constant(c as i128));
    }
    let Some(op) = def_op(fd, vn).filter(|_| depth > 0) else {
        return Some(Linear::leaf(vn));
    };
    let o = fd.obank().get(op)?;
    let arg = |slot: int4| o.get_in(slot).and_then(|v| linear(fd, v, depth - 1));
    let form = match o.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST => arg(0),
        OpCode::CPUI_INT_ADD => arg(0).zip(arg(1)).and_then(|(a, b)| a.add(&b, 1)),
        OpCode::CPUI_INT_SUB => arg(0).zip(arg(1)).and_then(|(a, b)| a.add(&b, -1)),
        OpCode::CPUI_INT_2COMP => arg(0).and_then(|a| a.scale(-1)),
        OpCode::CPUI_INT_MULT => {
            let factor = |slot: int4| o.get_in(slot).and_then(|v| constant(fd, v));
            match (factor(0), factor(1)) {
                (_, Some(k)) => arg(0).and_then(|a| a.scale(k as i128)),
                (Some(k), _) => arg(1).and_then(|b| b.scale(k as i128)),
                _ => None,
            }
        }
        OpCode::CPUI_PTRADD => {
            let k = o.get_in(2).and_then(|v| constant(fd, v))?;
            arg(0).zip(arg(1)).and_then(|(a, b)| a.add(&b, k as i128))
        }
        OpCode::CPUI_PTRSUB => arg(0).zip(arg(1)).and_then(|(a, b)| a.add(&b, 1)),
        _ => None,
    };
    Some(form.unwrap_or_else(|| Linear::leaf(vn)))
}

/// `(phi output, delta)` when `vn` is a `MULTIEQUAL` output plus constants.
fn phi_offset(fd: &Funcdata, vn: VarnodeId) -> Option<(VarnodeId, i64)> {
    let mut vn = vn;
    let mut off = 0i64;
    for _ in 0..STEP_DEPTH {
        let op = def_op(fd, vn)?;
        let (base, delta) = match fd.obank().get(op)?.code() {
            OpCode::CPUI_MULTIEQUAL => return Some((vn, off)),
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => (fd.obank().get(op)?.get_in(0)?, 0),
            _ => constant_step(fd, op)?,
        };
        off = off.checked_add(delta)?;
        vn = base;
    }
    None
}

/// The blocks of the natural loop with header `head` and back-edge sources `latches`.
fn natural_loop(fd: &Funcdata, head: BlockId, latches: &[BlockId]) -> BTreeSet<BlockId> {
    let graph = fd.bblocks_ref();
    let mut body = BTreeSet::from([head]);
    let mut work = latches.to_vec();
    while let Some(b) = work.pop() {
        if !body.insert(b) {
            continue;
        }
        let fb = graph.block(b);
        for i in 0..fb.size_in() {
            work.push(fb.get_in(i));
        }
    }
    body
}

/// An induction variable of the loop headed by the block of `phi`: the
/// constant every back edge adds, the back-edge sources, and the values the
/// back edges carry.
struct Induction {
    delta: i64,
    latches: Vec<BlockId>,
    carried: Vec<VarnodeId>,
}

fn induction(fd: &Funcdata, phi: OpId) -> Option<Induction> {
    let o = fd.obank().get(phi)?;
    let (head, out) = (o.get_parent()?, o.get_out()?);
    let graph = fd.bblocks_ref();
    let hb = graph.block(head);
    if hb.size_in() != o.num_input() {
        return None;
    }
    let mut ind = Induction { delta: 0, latches: Vec::new(), carried: Vec::new() };
    for i in 0..o.num_input() {
        let src = hb.get_in(i);
        if !graph.dominates(head, Some(src)) {
            continue;
        }
        let val = o.get_in(i)?;
        let (root, k) = phi_offset(fd, val)?;
        if root != out || k == 0 || (ind.delta != 0 && ind.delta != k) {
            return None;
        }
        ind.delta = k;
        ind.latches.push(src);
        if !ind.carried.contains(&val) {
            ind.carried.push(val);
        }
    }
    (ind.delta != 0).then_some(ind)
}

/// The last byte the walking pointer `ptr` is dereferenced at in its final round,
/// relative to the pointer when the loop's exit `exit` is taken, or `None` when a
/// use could reach memory the walk does not bound.
///
/// Only a dereference every round makes counts: its block dominates the latches.
/// One behind the exit test is not made in the round that leaves, so it ends one
/// `step` earlier.
fn deref_extent(
    fd: &Funcdata,
    ptr: VarnodeId,
    phi: OpId,
    body: &BTreeSet<BlockId>,
    ind: &Induction,
    exit: BlockId,
) -> Option<i64> {
    let graph = fd.bblocks_ref();
    let ptr_size = fd.vbank().get(ptr)?.get_size();
    let mut extent: Option<i64> = None;
    let mut seen: BTreeSet<VarnodeId> = BTreeSet::new();
    let mut work: Vec<(VarnodeId, i64)> = vec![(ptr, 0)];
    while let Some((v, off)) = work.pop() {
        if !seen.insert(v) || seen.len() > USE_BUDGET {
            return None;
        }
        for d in fd.vbank().get(v)?.descend_iter() {
            let o = fd.obank().get(d)?;
            match o.code() {
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE => {
                    if o.get_in(1) != Some(v) || (o.code() == OpCode::CPUI_STORE && o.get_in(2) == Some(v)) {
                        return None;
                    }
                    let accessed = if o.code() == OpCode::CPUI_LOAD { o.get_out() } else { o.get_in(2) };
                    let width = fd.vbank().get(accessed?)?.get_size() as i64;
                    let at = o.get_parent()?;
                    if off < 0 || !body.contains(&at) {
                        return None;
                    }
                    if ind.latches.iter().all(|l| graph.dominates(at, Some(*l))) {
                        let behind = at != exit && graph.dominates(exit, Some(at));
                        let last = off.checked_add(width)?.checked_sub(if behind { ind.delta } else { 0 })?;
                        extent = Some(extent.map_or(last, |e| e.max(last)));
                    }
                }
                OpCode::CPUI_MULTIEQUAL if d == phi => {}
                OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_LESSEQUAL
                | OpCode::CPUI_INT_SLESS
                | OpCode::CPUI_INT_SLESSEQUAL => {}
                OpCode::CPUI_COPY | OpCode::CPUI_CAST => work.push((o.get_out()?, off)),
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB => {
                    let out = o.get_out()?;
                    if fd.vbank().get(out)?.get_size() < ptr_size {
                        return None;
                    }
                    let (base, delta) = constant_step(fd, d)?;
                    if base != v {
                        return None;
                    }
                    work.push((out, off.checked_add(delta)?));
                }
                _ => return None,
            }
        }
    }
    extent
}

/// `(base, delta)` when `op` computes `base + delta` for a constant `delta`.
fn constant_step(fd: &Funcdata, op: OpId) -> Option<(VarnodeId, i64)> {
    let o = fd.obank().get(op)?;
    let (a, b) = (o.get_in(0)?, o.get_in(1)?);
    match o.code() {
        OpCode::CPUI_INT_ADD => match (constant(fd, a), constant(fd, b)) {
            (None, Some(c)) => Some((a, c)),
            (Some(c), None) => Some((b, c)),
            _ => None,
        },
        OpCode::CPUI_INT_SUB => Some((a, constant(fd, b)?.checked_neg()?)),
        OpCode::CPUI_PTRADD => Some((a, constant(fd, b)?.checked_mul(constant(fd, o.get_in(2)?)?)?)),
        OpCode::CPUI_PTRSUB => Some((a, constant(fd, b)?)),
        _ => None,
    }
}

/// Is `vn` unchanged by the loop `body`: a constant, an input, or defined
/// outside it?
fn invariant(fd: &Funcdata, vn: VarnodeId, body: &BTreeSet<BlockId>) -> bool {
    match def_op(fd, vn) {
        None => true,
        Some(op) => fd.obank().get(op).and_then(|o| o.get_parent()).is_some_and(|b| !body.contains(&b)),
    }
}

/// The block whose `CBRANCH`, which `cmp`'s result reaches through `BOOL_NEGATE`
/// and `COPY`, leaves the loop exactly when `cmp` is `exit_when`, if it dominates
/// every back edge and no other block leaves the loop.
fn exit_block(
    fd: &Funcdata,
    body: &BTreeSet<BlockId>,
    latches: &[BlockId],
    cmp: OpId,
    exit_when: bool,
) -> Option<BlockId> {
    let graph = fd.bblocks_ref();
    let out = fd.obank().get(cmp)?.get_out()?;
    let mut seen: Vec<VarnodeId> = Vec::new();
    let mut work = vec![(out, exit_when)];
    while let Some((v, when)) = work.pop() {
        if seen.contains(&v) || seen.len() > STEP_DEPTH as usize {
            continue;
        }
        seen.push(v);
        let Some(var) = fd.vbank().get(v) else { continue };
        for d in var.descend_iter() {
            let Some(o) = fd.obank().get(d) else { continue };
            match o.code() {
                OpCode::CPUI_BOOL_NEGATE => work.extend(o.get_out().map(|out| (out, !when))),
                OpCode::CPUI_COPY => work.extend(o.get_out().map(|out| (out, when))),
                OpCode::CPUI_CBRANCH if o.get_in(1) == Some(v) => {
                    let Some(b) = o.get_parent() else { continue };
                    let fb = graph.block(b);
                    if !body.contains(&b) || fb.size_out() != 2 {
                        continue;
                    }
                    let exit = if when != o.is_boolean_flip() { 1 } else { 0 };
                    if body.contains(&fb.get_out(exit)) || !body.contains(&fb.get_out(1 - exit)) {
                        continue;
                    }
                    let only = body.iter().filter(|&&other| other != b).all(|&other| {
                        let ob = graph.block(other);
                        (0..ob.size_out()).all(|i| body.contains(&ob.get_out(i)))
                    });
                    if only && latches.iter().all(|l| graph.dominates(b, Some(*l))) {
                        return Some(b);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// A counter of the loop: its phi, the constant its back edges add, the
/// value the loop ends it at, whether the exit tests the value the back
/// edges carry (after the step) rather than the phi, and the block that exits.
struct Counter {
    phi: OpId,
    delta: i64,
    end: VarnodeId,
    stepped: bool,
    exit: BlockId,
}

/// The counter that ends the loop headed by the block of `ptr_phi`.
fn counter(fd: &Funcdata, ptr_phi: OpId, body: &BTreeSet<BlockId>, latches: &[BlockId]) -> Option<Counter> {
    let head = fd.obank().get(ptr_phi)?.get_parent()?;
    let phis: Vec<OpId> = fd
        .bb_ops(head)
        .into_iter()
        .filter(|&op| op != ptr_phi && fd.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_MULTIEQUAL))
        .collect();
    for phi in phis {
        let Some(ind) = induction(fd, phi) else { continue };
        if ind.latches.len() != latches.len() || !ind.latches.iter().all(|l| latches.contains(l)) {
            continue;
        }
        let Some(k) = fd.obank().get(phi).and_then(|o| o.get_out()) else { continue };
        let tested = std::iter::once((k, false)).chain(ind.carried.iter().map(|&c| (c, true)));
        for (t, stepped) in tested {
            let Some(var) = fd.vbank().get(t) else { continue };
            for cmp in var.descend_iter() {
                let Some(o) = fd.obank().get(cmp) else { continue };
                let exit_when = match o.code() {
                    OpCode::CPUI_INT_EQUAL => true,
                    OpCode::CPUI_INT_NOTEQUAL => false,
                    _ => continue,
                };
                let (Some(a), Some(b)) = (o.get_in(0), o.get_in(1)) else { continue };
                let end = if a == t { b } else { a };
                if end == t || !invariant(fd, end, body) {
                    continue;
                }
                let Some(exit) = exit_block(fd, body, latches, cmp, exit_when) else { continue };
                return Some(Counter { phi, delta: ind.delta, end, stepped, exit });
            }
        }
    }
    None
}

/// The exclusive end, as a linear form, of what the walk entering the loop
/// phi `phi` through input `slot` may dereference.
fn walk_end(fd: &Funcdata, phi: OpId, slot: int4) -> Option<Linear> {
    let o = fd.obank().get(phi)?;
    let (head, ptr) = (o.get_parent()?, o.get_out()?);
    let graph = fd.bblocks_ref();
    if graph.dominates(head, Some(graph.block(head).get_in(slot))) {
        return None;
    }
    let ind = induction(fd, phi)?;
    let step = ind.delta;
    if step <= 0 {
        return None;
    }
    let body = natural_loop(fd, head, &ind.latches);
    let count = counter(fd, phi, &body, &ind.latches)?;
    let extent = deref_extent(fd, ptr, phi, &body, &ind, count.exit)?;
    if step % count.delta != 0 {
        return None;
    }
    let ratio = (step / count.delta) as i128;
    let k_in = fd.obank().get(count.phi)?.get_in(slot)?;
    let start = linear(fd, o.get_in(slot)?, FORM_DEPTH)?;
    // A walk that may start below the base's constant offset reads memory the
    // base's array does not begin at.
    if start.terms.iter().any(|&(_, c)| c < 0) {
        return None;
    }
    let span = linear(fd, count.end, FORM_DEPTH)?.add(&linear(fd, k_in, FORM_DEPTH)?, -1)?.scale(ratio)?;
    let last = if count.stepped { -(step as i128) } else { 0 };
    start.add(&span, 1)?.add(&Linear::constant(last + extent as i128), 1)
}

/// The value range the value-set analysis gives `vn`, as `(min, max)` when it
/// does not wrap.
fn value_range(fd: &Funcdata, vn: VarnodeId) -> Option<(uintb, uintb)> {
    use crate::rangeutil::{ValueSetSolver, WidenerFull};
    let mut solver = ValueSetSolver::new();
    solver.establish_value_sets(fd, &[vn], &[], None, false);
    solver.solve(fd, 10000, &WidenerFull::new());
    let set = solver.get_value_set(vn)?;
    let range = set.get_range();
    if set.get_type_code() != 0 || range.is_empty() || range.is_full() || range.get_min() > range.get_max() {
        return None;
    }
    Some((range.get_min(), range.get_max()))
}

/// Does the function compare `vn`, or a value `vn` is chosen or copied from,
/// against the constant `max` or its neighbour (`63 < n ? 64 : n`)?
fn compared(fd: &Funcdata, vn: VarnodeId, max: uintb) -> bool {
    let mut seen: BTreeSet<VarnodeId> = BTreeSet::new();
    let mut work = vec![vn];
    while let Some(v) = work.pop() {
        if !seen.insert(v) || seen.len() > USE_BUDGET {
            continue;
        }
        let Some(var) = fd.vbank().get(v) else { continue };
        for o in var.descend_iter().filter_map(|d| fd.obank().get(d)) {
            let less = matches!(
                o.code(),
                OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_LESSEQUAL | OpCode::CPUI_INT_SLESS | OpCode::CPUI_INT_SLESSEQUAL
            );
            let states = |slot: int4| {
                o.get_in(slot)
                    .and_then(|c| fd.vbank().get(c))
                    .is_some_and(|c| c.is_constant() && c.get_offset().abs_diff(max) <= 1)
            };
            if less && (states(0) || states(1)) {
                return true;
            }
        }
        let Some(o) = var.get_def().and_then(|op| fd.obank().get(op)) else { continue };
        match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_ZEXT => work.extend(o.get_in(0)),
            OpCode::CPUI_MULTIEQUAL => work.extend((0..o.num_input()).filter_map(|i| o.get_in(i))),
            _ => {}
        }
    }
    false
}

/// An upper bound on the unsigned value of `vn`: a constant, or a constant the
/// function compares it against. A mask, a shift, a test for zero or the width of
/// the value is none.
fn upper(fd: &Funcdata, vn: VarnodeId, depth: u32) -> Option<i128> {
    if let Some(v) = fd.vbank().get(vn).filter(|v| v.is_constant()) {
        return Some(v.get_offset() as i128);
    }
    if depth > 0 {
        if let Some(o) = def_op(fd, vn).and_then(|op| fd.obank().get(op)) {
            match o.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_ZEXT => {
                    return upper(fd, o.get_in(0)?, depth - 1);
                }
                OpCode::CPUI_INT_AND => {
                    let (a, b) = (o.get_in(0)?, o.get_in(1)?);
                    let (x, m) = if fd.vbank().get(b)?.is_constant() { (a, b) } else { (b, a) };
                    let mask = fd.vbank().get(m).filter(|v| v.is_constant()).map(|v| v.get_offset() as i128);
                    return upper(fd, x, depth - 1).map(|u| mask.map_or(u, |m| m.min(u)));
                }
                _ => {}
            }
        }
    }
    let (_, max) = value_range(fd, vn)?;
    (max < uintb::MAX && compared(fd, vn, max)).then_some(max as i128)
}

/// A lower bound on the unsigned value of `vn`.
fn lower(fd: &Funcdata, vn: VarnodeId) -> i128 {
    if let Some(v) = fd.vbank().get(vn).filter(|v| v.is_constant()) {
        return v.get_offset() as i128;
    }
    value_range(fd, vn).map_or(0, |(min, _)| min as i128)
}

/// Does the function store every byte of `[from, from + len)` of `space` itself?
/// A count that reaches past what it stores is a limit on the input, not the size
/// of the buffer.
fn filled(fd: &Funcdata, space: &Rc<AddrSpace>, from: uintb, len: uintb) -> bool {
    let at = |o: uintb| Address::new(Rc::clone(space), space.wrap_offset(o));
    let start = space.wrap_offset(from);
    let mut end: uintb = 0;
    for v in fd.vbank().iter_loc_addr_range(&at(from), &at(from.wrapping_add(len))) {
        let Some(var) = fd.vbank().get(v) else { continue };
        let stored = var
            .get_def()
            .and_then(|op| fd.obank().get(op))
            .is_some_and(|o| !matches!(o.code(), OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL));
        let lo = var.get_addr().get_offset().wrapping_sub(start);
        if stored && lo <= end {
            end = end.max(lo + var.get_size() as uintb);
        }
    }
    end >= len
}

/// How many `elem`-byte elements from `offset` the counted walks that `base`
/// starts may touch, or `None` when `base` has a use outside such walks or a
/// walk's reach cannot be bounded. The count stops at `next`, the closest other
/// pointer base above `offset`.
pub(crate) fn walk_items(
    fd: &Funcdata,
    space: &Rc<AddrSpace>,
    base: VarnodeId,
    offset: uintb,
    next: Option<uintb>,
    elem: int4,
) -> Option<int4> {
    if !fd.get_arch().counted_walk || elem <= 0 {
        return None;
    }
    let sp = fd.find_spacebase_input(space)?;
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let signed = |o: uintb| sign_extend(space.wrap_offset(o) as intb, bits);
    let start = signed(offset);
    let uses: Vec<OpId> = fd.vbank().get(base)?.descend_iter().collect();
    if uses.is_empty() {
        return None;
    }
    let mut end: Option<i128> = None;
    for op in uses {
        let o = fd.obank().get(op)?;
        if o.code() != OpCode::CPUI_MULTIEQUAL {
            return None;
        }
        for slot in (0..o.num_input()).filter(|&s| o.get_in(s) == Some(base)) {
            let form = walk_end(fd, op, slot)?;
            if form.coef(sp) != 1 {
                return None;
            }
            let mut bound = form.constant;
            for &(leaf, coef) in form.terms.iter().filter(|&&(v, _)| v != sp) {
                bound = bound.checked_add(if coef > 0 {
                    coef.checked_mul(upper(fd, leaf, FORM_DEPTH)?)?
                } else {
                    coef.checked_mul(lower(fd, leaf))?
                })?;
            }
            end = Some(end.map_or(bound, |e| e.max(bound)));
        }
    }
    let mut reach = end?.checked_sub(start as i128)?;
    if reach <= 0 || reach > MAX_REACH as i128 {
        return None;
    }
    if let Some(next) = next.map(signed).filter(|&n| n > start) {
        reach = reach.min((next - start) as i128);
    }
    if !filled(fd, space, offset, reach as uintb) {
        return None;
    }
    let elem = elem as i128;
    Some(((reach + elem - 1) / elem) as int4)
}

#[cfg(test)]
mod tests;
