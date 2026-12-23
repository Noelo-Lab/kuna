//! Put back a loop test the compiler threaded past on one path through the body
//! (`option dedupitetail thread`).
//!
//! A loop `while (c) { if (p) S1; else S2; }` whose test reads only what one arm
//! changes is compiled with the test copied to the end of that arm, and the other
//! arm jumps straight back to the loop head: jump threading knows the test would
//! pass there.  The head then has two back edges, one conditional latch `A` that
//! tests `c` and one latch `B` that skips the test, and the structurer prints a
//! loop nested in a loop.  `count_ampersands` has the same shape with the test of
//! a do-while: `do { if (*s == '&') n++; } while (*s++);` jumps from the `n++` arm
//! straight to the head because `*s == '&'` already says `*s != 0`.
//!
//! [`thread_plan`] puts the test back on `B`'s edge: a new block `T` holding a copy
//! of `A`'s test, with `A`'s two targets, so `A` and `T` are two copies of one latch
//! that [`crate::p8_structure::kuna_latchjoin`] joins into one block.  The copy
//! evaluates the test on the values `B` carries into the next iteration (a value
//! `A` passes to a header MULTIEQUAL becomes the one `B` passes to it).  It is added
//! only when it is proven to take the branch back to the head every time it runs,
//! so the program is unchanged; its exit edge is never taken:
//! - by a fact on the path to `B`: a conditional edge every path to `B` crosses
//!   (between the head and `B`, or `B`'s own branch) tests the same comparison, its
//!   complement, or binds a value to a constant that folds the test; or
//! - by the loop invariant: every value the test reads is a header MULTIEQUAL that
//!   `B` passes back unchanged or a value from outside the loop, the latch `A`
//!   exits unless the test holds, and every entry edge into the head proves the test
//!   on the entry values (a guard in front of the loop, a dominating test, or a test
//!   that folds to a constant).  The test then holds on every arrival at the head,
//!   so it holds again at the end of `B`, which changed none of its inputs.
//!
//! The test must be pure arithmetic on SSA values (no load, call or store), so
//! evaluating it once more reads nothing and changes nothing.
//!
//! An inner loop that shares the outer loop's head (`while (n--) { while (p > low
//! && isspace(*p)) p--; ... }`) has the same graph.  Under the default `thread`
//! the copy is declined when the proof is the loop invariant, no path from the
//! head to `B` leaves the loop ([`inner_cycle`]) and `B` does not repeat a run of
//! `A`'s statements ([`repeats_step`]); `threadall` adds it there too.

use std::collections::HashMap;

use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_latchjoin::{true_target, Plan};

/// Operations the copied test may hold: value arithmetic with no side effect.
pub(crate) fn pure_code(code: OpCode) -> bool {
    use OpCode::*;
    matches!(
        code,
        CPUI_COPY
            | CPUI_INT_EQUAL
            | CPUI_INT_NOTEQUAL
            | CPUI_INT_LESS
            | CPUI_INT_LESSEQUAL
            | CPUI_INT_SLESS
            | CPUI_INT_SLESSEQUAL
            | CPUI_INT_ZEXT
            | CPUI_INT_SEXT
            | CPUI_INT_ADD
            | CPUI_INT_SUB
            | CPUI_INT_CARRY
            | CPUI_INT_SCARRY
            | CPUI_INT_SBORROW
            | CPUI_INT_2COMP
            | CPUI_INT_NEGATE
            | CPUI_INT_XOR
            | CPUI_INT_AND
            | CPUI_INT_OR
            | CPUI_INT_LEFT
            | CPUI_INT_RIGHT
            | CPUI_INT_SRIGHT
            | CPUI_INT_MULT
            | CPUI_BOOL_NEGATE
            | CPUI_BOOL_XOR
            | CPUI_BOOL_AND
            | CPUI_BOOL_OR
            | CPUI_PIECE
            | CPUI_SUBPIECE
            | CPUI_POPCOUNT
            | CPUI_LZCOUNT
    )
}

/// A pure expression over SSA values, for comparing and folding tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ex {
    Leaf(VarnodeId),
    /// A value outside SSA form: it may change between two reads, so it equals
    /// nothing, not even itself.
    Free,
    Const(i32, u64),
    Op(OpCode, i32, Vec<Ex>),
}

pub(crate) const EX_DEPTH: u32 = 6;

pub(crate) fn mask(size: i32) -> u64 {
    if size >= 8 {
        u64::MAX
    } else {
        (1u64 << (size * 8)) - 1
    }
}

/// The expression `vn` computes, expanded through pure ops up to [`EX_DEPTH`].
pub(crate) fn ex_of(data: &Funcdata, vn: VarnodeId, depth: u32) -> Ex {
    let v = data.vbank().get(vn).unwrap();
    if v.is_constant() {
        return Ex::Const(v.get_size(), v.get_offset() & mask(v.get_size()));
    }
    if v.is_free() {
        return Ex::Free;
    }
    if depth > 0 {
        if let Some(d) = v.get_def() {
            let op = data.obank().get(d).unwrap();
            if pure_code(op.code()) {
                let args = (0..op.num_input()).map(|s| ex_of(data, op.get_in(s).unwrap(), depth - 1)).collect();
                return Ex::Op(op.code(), v.get_size(), args);
            }
        }
    }
    Ex::Leaf(vn)
}

fn commutative(code: OpCode) -> bool {
    use OpCode::*;
    matches!(
        code,
        CPUI_INT_EQUAL
            | CPUI_INT_NOTEQUAL
            | CPUI_INT_ADD
            | CPUI_INT_XOR
            | CPUI_INT_AND
            | CPUI_INT_OR
            | CPUI_INT_MULT
            | CPUI_BOOL_XOR
            | CPUI_BOOL_AND
            | CPUI_BOOL_OR
    )
}

pub(crate) fn same(a: &Ex, b: &Ex) -> bool {
    match (a, b) {
        (Ex::Op(ca, sa, xa), Ex::Op(cb, sb, xb)) => {
            if ca != cb || sa != sb || xa.len() != xb.len() {
                return false;
            }
            if xa.iter().zip(xb).all(|(p, q)| same(p, q)) {
                return true;
            }
            commutative(*ca) && xa.len() == 2 && same(&xa[0], &xb[1]) && same(&xa[1], &xb[0])
        }
        (Ex::Free, _) | (_, Ex::Free) => false,
        _ => a == b,
    }
}

/// `e` with its `BOOL_NEGATE`s stripped, and whether an odd number were.
pub(crate) fn strip(e: &Ex) -> (&Ex, bool) {
    let mut e = e;
    let mut neg = false;
    while let Ex::Op(OpCode::CPUI_BOOL_NEGATE, _, x) = e {
        e = &x[0];
        neg = !neg;
    }
    (e, neg)
}

/// Whether `a` is true exactly when `b` is false.
pub(crate) fn complements(a: &Ex, b: &Ex) -> bool {
    let (Ex::Op(ca, _, xa), Ex::Op(cb, _, xb)) = (a, b) else { return false };
    if xa.len() != 2 || xb.len() != 2 {
        return false;
    }
    use OpCode::*;
    let swapped = |x: &[Ex], y: &[Ex]| same(&x[0], &y[1]) && same(&x[1], &y[0]);
    let straight = |x: &[Ex], y: &[Ex]| same(&x[0], &y[0]) && same(&x[1], &y[1]);
    match (ca, cb) {
        (CPUI_INT_EQUAL, CPUI_INT_NOTEQUAL) | (CPUI_INT_NOTEQUAL, CPUI_INT_EQUAL) => {
            straight(xa, xb) || swapped(xa, xb)
        }
        (CPUI_INT_LESS, CPUI_INT_LESSEQUAL)
        | (CPUI_INT_LESSEQUAL, CPUI_INT_LESS)
        | (CPUI_INT_SLESS, CPUI_INT_SLESSEQUAL)
        | (CPUI_INT_SLESSEQUAL, CPUI_INT_SLESS) => swapped(xa, xb),
        _ => false,
    }
}

fn sext(v: u64, size: i32) -> i64 {
    if size >= 8 {
        return v as i64;
    }
    let shift = 64 - size * 8;
    ((v << shift) as i64) >> shift
}

/// Fold `e` to a constant, with the `binds` (expression, value) taken as known.
fn eval(e: &Ex, binds: &[(Ex, u64)]) -> Option<u64> {
    if let Some((_, v)) = binds.iter().find(|(b, _)| same(b, e)) {
        return Some(*v);
    }
    let (code, size, args) = match e {
        Ex::Const(_, v) => return Some(*v),
        Ex::Leaf(_) | Ex::Free => return None,
        Ex::Op(c, s, a) => (*c, *s, a),
    };
    let m = mask(size);
    let isz = |i: usize| match &args[i] {
        Ex::Const(s, _) | Ex::Op(_, s, _) => Some(*s),
        Ex::Leaf(_) | Ex::Free => None,
    };
    use OpCode::*;
    // Comparisons whose operands fold.
    let vals: Option<Vec<u64>> = args.iter().map(|a| eval(a, binds)).collect();
    let vals = vals?;
    let b = |x: bool| Some(x as u64);
    let r = match code {
        CPUI_COPY => vals[0],
        CPUI_INT_EQUAL => return b(vals[0] == vals[1]),
        CPUI_INT_NOTEQUAL => return b(vals[0] != vals[1]),
        CPUI_INT_LESS => return b(vals[0] < vals[1]),
        CPUI_INT_LESSEQUAL => return b(vals[0] <= vals[1]),
        CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL => {
            let s = isz(0).or(isz(1))?;
            let (x, y) = (sext(vals[0], s), sext(vals[1], s));
            return b(if code == CPUI_INT_SLESS { x < y } else { x <= y });
        }
        CPUI_INT_ZEXT => vals[0],
        CPUI_INT_SEXT => sext(vals[0], isz(0)?) as u64,
        CPUI_INT_ADD => vals[0].wrapping_add(vals[1]),
        CPUI_INT_SUB => vals[0].wrapping_sub(vals[1]),
        CPUI_INT_2COMP => vals[0].wrapping_neg(),
        CPUI_INT_NEGATE => !vals[0],
        CPUI_INT_XOR => vals[0] ^ vals[1],
        CPUI_INT_AND => vals[0] & vals[1],
        CPUI_INT_OR => vals[0] | vals[1],
        CPUI_INT_MULT => vals[0].wrapping_mul(vals[1]),
        CPUI_INT_LEFT => {
            if vals[1] >= 64 {
                0
            } else {
                vals[0] << vals[1]
            }
        }
        CPUI_INT_RIGHT => {
            if vals[1] >= 64 {
                0
            } else {
                vals[0] >> vals[1]
            }
        }
        CPUI_BOOL_NEGATE => return b(vals[0] == 0),
        CPUI_BOOL_AND => return b(vals[0] != 0 && vals[1] != 0),
        CPUI_BOOL_OR => return b(vals[0] != 0 || vals[1] != 0),
        CPUI_BOOL_XOR => return b((vals[0] != 0) != (vals[1] != 0)),
        CPUI_SUBPIECE => {
            if vals[1] >= 8 {
                0
            } else {
                vals[0] >> (vals[1] * 8)
            }
        }
        _ => return None,
    };
    Some(r & m)
}

/// Whether the facts `(condition, holds)` imply that `goal` evaluates to `want`.
pub(crate) fn implied(facts: &[(Ex, bool)], goal: &Ex, want: bool) -> bool {
    let (g, gneg) = strip(goal);
    let want = want != gneg;
    if eval(g, &[]) == Some(want as u64) {
        return true;
    }
    let mut binds: Vec<(Ex, u64)> = Vec::new();
    for (f, holds) in facts {
        let (f, fneg) = strip(f);
        let holds = *holds != fneg;
        if same(g, f) && holds == want || complements(g, f) && holds != want {
            return true;
        }
        if let Ex::Op(code @ (OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL), _, x) = f {
            if holds == (*code == OpCode::CPUI_INT_EQUAL) {
                match (&x[0], &x[1]) {
                    (Ex::Const(_, k), other) | (other, Ex::Const(_, k)) if !matches!(other, Ex::Const(..)) => {
                        binds.push((other.clone(), *k));
                    }
                    _ => {}
                }
            }
        }
    }
    !binds.is_empty() && eval(g, &binds) == Some(want as u64)
}

/// Blocks a dominator walk visits before giving up.
const MAX_WALK: usize = 64;

/// The CBRANCH ending `bl` and the block it reaches when its condition is true,
/// when `bl` branches two ways.
pub(crate) fn branch_of(data: &Funcdata, bl: BlockId) -> Option<(OpId, BlockId)> {
    let b = data.bblocks_ref().block(bl);
    if b.size_out() != 2 || b.get_out(0) == b.get_out(1) {
        return None;
    }
    let op = data.bb_op_tail(bl)?;
    if data.obank().get(op).unwrap().code() != OpCode::CPUI_CBRANCH {
        return None;
    }
    Some((op, true_target(data, bl, op)))
}

/// The fact the edge `from -> to` adds: `from`'s branch condition and whether it
/// holds on that edge.
pub(crate) fn edge_fact(data: &Funcdata, from: BlockId, to: BlockId) -> Option<(Ex, bool)> {
    let (op, tt) = branch_of(data, from)?;
    let cond = data.obank().get(op).unwrap().get_in(1)?;
    Some((ex_of(data, cond, EX_DEPTH), tt == to))
}

/// Facts that hold on entry to `bl`: each block on its dominator chain (up to and
/// not past `stop`) that is entered by one edge from a two-way branch adds that
/// edge's condition.
pub(crate) fn chain_facts(data: &Funcdata, bl: BlockId, stop: Option<BlockId>, out: &mut Vec<(Ex, bool)>) {
    let g = data.bblocks_ref();
    let mut cur = bl;
    for _ in 0..MAX_WALK {
        if Some(cur) == stop {
            return;
        }
        let b = g.block(cur);
        if b.size_in() == 1 {
            if let Some(f) = edge_fact(data, b.get_in(0), cur) {
                out.push(f);
            }
        }
        match b.get_immed_dom() {
            Some(d) => cur = d,
            None => return,
        }
    }
}

/// One header MULTIEQUAL: its output and its inputs by in-edge slot.
struct Phi {
    out: VarnodeId,
    ins: Vec<VarnodeId>,
}

fn phis(data: &Funcdata, bl: BlockId) -> Vec<(OpId, Phi)> {
    data.bb_ops(bl)
        .into_iter()
        .filter_map(|op| {
            let p = data.obank().get(op).unwrap();
            if p.code() != OpCode::CPUI_MULTIEQUAL {
                return None;
            }
            let ins = (0..p.num_input()).map(|s| p.get_in(s).unwrap()).collect();
            Some((op, Phi { out: p.get_out()?, ins }))
        })
        .collect()
}

/// A candidate: the latch `a` whose test is copied, the latch `b` that skips it.
struct Cand {
    h: BlockId,
    a: BlockId,
    b: BlockId,
    x: BlockId,
    cbr: OpId,
    /// Ops of `a` that compute the test only, in order.
    chain: Vec<OpId>,
    /// Inputs of the chain from outside it, with the value the copy reads instead.
    sigma: HashMap<VarnodeId, VarnodeId>,
    /// Values the copy passes to `x`'s MULTIEQUALs, by MULTIEQUAL.
    exit_vals: Vec<(OpId, VarnodeId)>,
}

/// Insert the missing test copy for the first header that qualifies and return the
/// join of `A` with it, for [`crate::p8_structure::kuna_latchjoin`] to execute.
pub(crate) fn thread_plan(data: &mut Funcdata) -> Option<Plan> {
    let graph = data.bblocks_ref();
    let root = graph.root?;
    let n = graph.block(root).get_size();
    for i in 0..n {
        let h = data.bblocks_ref().block(root).get_block(i);
        let hb = data.bblocks_ref().block(h);
        if hb.size_in() < 3 {
            continue;
        }
        let mut latches: Vec<BlockId> = Vec::new();
        let mut bad = false;
        for j in 0..hb.size_in() {
            if hb.is_back_edge_in(j) {
                let l = hb.get_in(j);
                if hb.is_irreducible_in(j) || l == h || latches.contains(&l) {
                    bad = true;
                    break;
                }
                latches.push(l);
            }
        }
        if bad || latches.len() != 2 {
            continue;
        }
        for (a, b) in [(latches[0], latches[1]), (latches[1], latches[0])] {
            if let Ok(c) = candidate(data, h, a, b) {
                return Some(execute(data, c));
            }
        }
    }
    None
}

fn candidate(data: &Funcdata, h: BlockId, a: BlockId, b: BlockId) -> Result<Cand, &'static str> {
    let g = data.bblocks_ref();
    let (cbr, tt) = branch_of(data, a).ok_or("A is not a two-way branch")?;
    let ab = g.block(a);
    let x = if ab.get_out(0) == h { ab.get_out(1) } else { ab.get_out(0) };
    if ab.get_out(0) != h && ab.get_out(1) != h {
        return Err("A does not reach H");
    }
    if x == a || x == b {
        return Err("exit is a latch");
    }
    let bb = g.block(b);
    if (0..bb.size_out()).filter(|&k| bb.get_out(k) == h).count() != 1 || bb.size_out() > 2 {
        return Err("B shape");
    }
    if let Some(t) = data.bb_op_tail(b) {
        if matches!(data.obank().get(t).unwrap().code(), OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN) {
            return Err("B ends in an indirect branch");
        }
    }
    let want = tt == h;
    let cond = data.obank().get(cbr).unwrap().get_in(1).ok_or("no condition")?;

    // The ops of A that compute only the test: a value joins the chain once every
    // op reading it is in the chain; the rest are the test's inputs.
    let expandable = |v: VarnodeId| -> Option<OpId> {
        let vn = data.vbank().get(v).unwrap();
        if vn.is_constant() || vn.is_addr_tied() || vn.is_persist() {
            return None;
        }
        let d = vn.get_def()?;
        let p = data.obank().get(d).unwrap();
        (p.get_parent() == Some(a) && pure_code(p.code())).then_some(d)
    };
    let mut chain: Vec<OpId> = Vec::new();
    let mut pending: Vec<VarnodeId> = vec![cond];
    loop {
        let next = pending.iter().position(|&v| {
            expandable(v).is_some()
                && data.vbank().get(v).unwrap().descend_iter().all(|u| u == cbr || chain.contains(&u))
        });
        let Some(i) = next else { break };
        let v = pending.remove(i);
        let d = expandable(v).unwrap();
        chain.push(d);
        let p = data.obank().get(d).unwrap();
        for s in 0..p.num_input() {
            let w = p.get_in(s).unwrap();
            if !data.vbank().get(w).unwrap().is_constant() && !pending.contains(&w) {
                pending.push(w);
            }
        }
        if chain.len() > 8 {
            return Err("test too long");
        }
    }
    let leaves = pending;
    // Order the chain as A runs it.
    let order: HashMap<OpId, usize> = data.bb_ops(a).into_iter().enumerate().map(|(i, o)| (o, i)).collect();
    chain.sort_by_key(|o| order[o]);

    let hphis = phis(data, h);
    let (sa, sb) = (g.block(h).get_in_index(a) as usize, g.block(h).get_in_index(b) as usize);
    let dominates_b = |v: VarnodeId| -> bool {
        let vn = data.vbank().get(v).unwrap();
        if vn.is_constant() || vn.is_input() {
            return true;
        }
        if vn.is_free() {
            return false;
        }
        match vn.get_def().and_then(|d| data.obank().get(d).unwrap().get_parent()) {
            Some(db) => g.dominates(db, Some(b)),
            None => false,
        }
    };
    // The value B carries for a value A carries into the next iteration.
    let carried = |v: VarnodeId| -> Result<Option<VarnodeId>, &'static str> {
        let mut found: Option<VarnodeId> = None;
        for (_, p) in &hphis {
            if p.ins[sa] == v {
                if found.is_some_and(|f| f != p.ins[sb]) {
                    return Err("value carried twice");
                }
                found = Some(p.ins[sb]);
            }
        }
        Ok(found)
    };
    let mut sigma: HashMap<VarnodeId, VarnodeId> = HashMap::new();
    for &l in &leaves {
        let to = match carried(l)? {
            Some(t) => t,
            None if dominates_b(l) => l,
            None => return Err("test reads a value of A"),
        };
        sigma.insert(l, to);
    }

    // The copy's test, as an expression over B's values.
    let goal = ex_sub(data, cond, &chain, &|v| ex_of(data, sigma[&v], EX_DEPTH));

    // Proof 1: a fact on every path to B.  A `B` whose own branch is the test is
    // a second copy of the latch, not a path that skipped it: the latch join
    // refused to join the two, and the copy would only test it again.
    let mut facts: Vec<(Ex, bool)> = Vec::new();
    if let Some(f) = edge_fact(data, b, h) {
        if same(strip(&f.0).0, strip(&goal).0) || complements(&f.0, &goal) {
            return Err("B tests the same condition");
        }
        facts.push(f);
    }
    chain_facts(data, b, Some(h), &mut facts);
    let mut proven = implied(&facts, &goal, want);

    // Proof 2: the loop invariant.
    if !proven {
        proven = invariant(data, h, a, b, cond, &chain, &leaves, want)?;
        if proven && !data.get_arch().latch_thread_inner && inner_cycle(data, h, b) && !repeats_step(data, a, b, &chain) {
            return Err("B closes an inner loop");
        }
    }
    if !proven {
        return Err("unproven");
    }

    // The values the copy passes to the exit's MULTIEQUALs.
    let xa = g.block(x).get_in_index(a) as usize;
    let mut exit_vals = Vec::new();
    for (op, p) in phis(data, x) {
        let v = p.ins[xa];
        let to = match carried(v)? {
            Some(t) => t,
            None if dominates_b(v) => v,
            None => return Err("exit value of A"),
        };
        exit_vals.push((op, to));
    }
    Ok(Cand { h, a, b, x, cbr, chain, sigma, exit_vals })
}

/// Whether the paths from `h` to the latch `b` form a loop of their own inside
/// `h`'s loop: no edge leaves them for a block outside the loop.
fn inner_cycle(data: &Funcdata, h: BlockId, b: BlockId) -> bool {
    let g = data.bblocks_ref();
    let back = |from: Vec<BlockId>| -> std::collections::BTreeSet<BlockId> {
        let mut seen = std::collections::BTreeSet::new();
        let mut work = from;
        while let Some(x) = work.pop() {
            if !seen.insert(x) || x == h {
                continue;
            }
            let xb = g.block(x);
            work.extend((0..xb.size_in()).map(|i| xb.get_in(i)));
        }
        seen
    };
    let hb = g.block(h);
    let body = back((0..hb.size_in()).filter(|&j| hb.is_back_edge_in(j)).map(|j| hb.get_in(j)).collect());
    let to_b = back(vec![b]);
    to_b.iter().all(|&x| {
        let xb = g.block(x);
        (0..xb.size_out()).all(|i| body.contains(&xb.get_out(i)))
    })
}

/// Whether the statements of `b` are a copy of a run of the ones `a` runs besides
/// its test (`chain`): the compiler copied the loop's step into both latches, as in
/// `while (m) { if (m & bit) { ...; m &= ~bit; } bit <<= 1; }`, rather than `b`
/// stepping a loop of its own.  Ops are compared by opcode, output size and
/// constant inputs.
fn repeats_step(data: &Funcdata, a: BlockId, b: BlockId, chain: &[OpId]) -> bool {
    let stmts = |bl: BlockId| -> Vec<OpId> {
        data.bb_ops(bl)
            .into_iter()
            .filter(|&o| {
                !chain.contains(&o)
                    && !matches!(
                        data.obank().get(o).unwrap().code(),
                        OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT | OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH
                    )
            })
            .collect()
    };
    let (sa, sb) = (stmts(a), stmts(b));
    if sb.is_empty() || sb.len() > sa.len() {
        return false;
    }
    let same = |x: OpId, y: OpId| -> bool {
        let (px, py) = (data.obank().get(x).unwrap(), data.obank().get(y).unwrap());
        let size = |p: &crate::op::PcodeOp| p.get_out().map(|v| data.vbank().get(v).unwrap().get_size());
        px.code() == py.code()
            && px.num_input() == py.num_input()
            && size(px) == size(py)
            && (0..px.num_input()).all(|i| {
                let (vx, vy) = (data.vbank().get(px.get_in(i).unwrap()).unwrap(), data.vbank().get(py.get_in(i).unwrap()).unwrap());
                vx.is_constant() == vy.is_constant() && (!vx.is_constant() || vx.get_offset() == vy.get_offset())
            })
    };
    sa.windows(sb.len()).any(|w| w.iter().zip(&sb).all(|(&x, &y)| same(x, y)))
}

/// The expression of `vn` with chain ops expanded and every other input replaced
/// through `leaf`.
fn ex_sub(data: &Funcdata, vn: VarnodeId, chain: &[OpId], leaf: &dyn Fn(VarnodeId) -> Ex) -> Ex {
    let v = data.vbank().get(vn).unwrap();
    if v.is_constant() {
        return Ex::Const(v.get_size(), v.get_offset() & mask(v.get_size()));
    }
    match v.get_def() {
        Some(d) if chain.contains(&d) => {
            let op = data.obank().get(d).unwrap();
            let args = (0..op.num_input()).map(|s| ex_sub(data, op.get_in(s).unwrap(), chain, leaf)).collect();
            Ex::Op(op.code(), v.get_size(), args)
        }
        _ => leaf(vn),
    }
}

/// `v` with the INDIRECTs of calls that leave its storage unaffected (a register
/// the callee saves, by the calling convention) looked through: the value the
/// call passed through unchanged.
pub(crate) fn through_calls(data: &Funcdata, mut v: VarnodeId) -> VarnodeId {
    use slotmap::KeyData;
    for _ in 0..16 {
        let Some(d) = data.vbank().get(v).unwrap().get_def() else { break };
        let p = data.obank().get(d).unwrap();
        if p.code() != OpCode::CPUI_INDIRECT {
            break;
        }
        let (Some(in0), Some(in1)) = (p.get_in(0), p.get_in(1)) else { break };
        let iop = data.vbank().get(in1).unwrap();
        if iop.get_space().get_type() != kuna_base::space::spacetype::IPTR_IOP {
            break;
        }
        let call = OpId::from(KeyData::from_ffi(iop.get_offset()));
        let Some(idx) = data.obank().get(call).and_then(|_| data.get_call_specs_index(call)) else { break };
        let (out, inv) = (data.vbank().get(v).unwrap(), data.vbank().get(in0).unwrap());
        if out.get_addr() != inv.get_addr() || out.get_size() != inv.get_size() {
            break;
        }
        let effect = data.get_call_specs(idx).has_effect_translate(out.get_addr(), out.get_size());
        if effect != crate::fspec::effect_type::UNAFFECTED {
            break;
        }
        v = in0;
    }
    v
}

/// Proof by the loop invariant: the test reads only header MULTIEQUALs that `b`
/// passes back unchanged and values from outside the loop, and every entry edge
/// proves it on the entry values.
#[allow(clippy::too_many_arguments)]
fn invariant(
    data: &Funcdata,
    h: BlockId,
    a: BlockId,
    b: BlockId,
    cond: VarnodeId,
    chain: &[OpId],
    leaves: &[VarnodeId],
    want: bool,
) -> Result<bool, &'static str> {
    let g = data.bblocks_ref();
    let hphis = phis(data, h);
    let sa = g.block(h).get_in_index(a) as usize;
    let sb = g.block(h).get_in_index(b) as usize;
    let outside = |v: VarnodeId| -> bool {
        let vn = data.vbank().get(v).unwrap();
        if vn.is_constant() || vn.is_input() {
            return true;
        }
        match vn.get_def().and_then(|d| data.obank().get(d).unwrap().get_parent()) {
            Some(db) => db != h && !g.dominates(h, Some(db)),
            None => false,
        }
    };
    // Each leaf: the A input of a header MULTIEQUAL whose B input is the
    // MULTIEQUAL itself, or a value from outside the loop.
    let mut phi_of: HashMap<VarnodeId, usize> = HashMap::new();
    for &l in leaves {
        if let Some(k) = hphis.iter().position(|(_, p)| p.ins[sa] == l) {
            let p = &hphis[k].1;
            if through_calls(data, p.ins[sb]) != p.out {
                return Err("B changes a value the test reads");
            }
            phi_of.insert(l, k);
        } else if !outside(l) {
            return Err("test reads a value of the loop body");
        }
    }
    let hb = g.block(h);
    for j in 0..hb.size_in() {
        if hb.is_back_edge_in(j) {
            continue;
        }
        let p = hb.get_in(j);
        let entry = ex_sub(data, cond, chain, &|v| match phi_of.get(&v) {
            Some(&k) => ex_of(data, hphis[k].1.ins[j as usize], EX_DEPTH),
            None => ex_of(data, v, EX_DEPTH),
        });
        let mut facts: Vec<(Ex, bool)> = Vec::new();
        if let Some(f) = edge_fact(data, p, h) {
            facts.push(f);
        }
        chain_facts(data, p, None, &mut facts);
        if !implied(&facts, &entry, want) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Put the test copy `T` on `B`'s edge to the head and return the join of `A`
/// with `T`.
fn execute(data: &mut Funcdata, c: Cand) -> Plan {
    let Cand { h, a, b, x, cbr, chain, sigma, exit_vals } = c;
    let addr = data.obank().get(cbr).unwrap().get_addr().clone();
    let root = data.bblocks_ref().root.unwrap();
    let t = data.bblocks_mut().new_block_basic(root);
    data.set_basic_block_range(t, &addr, &addr);

    // B -> T keeps B's out slot; H loses B's in slot and gains T's at the end.
    let k = data.bblocks_ref().block(h).get_in_index(b);
    data.bblocks_mut().switch_edge(b, h, t);
    if data.bblocks_ref().block(a).get_out(0) == h {
        data.bblocks_mut().add_edge(t, h);
        data.bblocks_mut().add_edge(t, x);
    } else {
        data.bblocks_mut().add_edge(t, x);
        data.bblocks_mut().add_edge(t, h);
    }
    for (op, _) in phis(data, h) {
        let v = data.obank().get(op).unwrap().get_in(k).unwrap();
        data.op_remove_input(op, k);
        let n = data.obank().get(op).unwrap().num_input();
        data.op_insert_input(op, v, n).expect("latchthread: header input");
    }
    for (op, v) in exit_vals {
        let n = data.obank().get(op).unwrap().num_input();
        data.op_insert_input(op, v, n).expect("latchthread: exit input");
    }

    // The test copy.
    let mut map: HashMap<VarnodeId, VarnodeId> = HashMap::new();
    let mut ops_t = Vec::new();
    let input = |data: &mut Funcdata, map: &HashMap<VarnodeId, VarnodeId>, v: VarnodeId| -> VarnodeId {
        if let Some(&m) = map.get(&v) {
            return m;
        }
        let vn = data.vbank().get(v).unwrap();
        if vn.is_constant() {
            let (s, o) = (vn.get_size(), vn.get_offset());
            return data.new_constant(s, o);
        }
        sigma[&v]
    };
    for &op in &chain {
        let (code, nin) = {
            let p = data.obank().get(op).unwrap();
            (p.code(), p.num_input())
        };
        let dup = data.new_op(nin, addr.clone());
        data.op_set_opcode(dup, crate::typeop::type_op_for(code));
        for s in 0..nin {
            let v = data.obank().get(op).unwrap().get_in(s).unwrap();
            let w = input(data, &map, v);
            data.op_set_input(dup, w, s).expect("latchthread: input");
        }
        let out = data.obank().get(op).unwrap().get_out().unwrap();
        let size = data.vbank().get(out).unwrap().get_size();
        let nout = data.new_unique_out(size, dup).expect("latchthread: output");
        map.insert(out, nout);
        data.op_insert_end(dup, t);
        ops_t.push(dup);
    }
    let (dest, cond, flip) = {
        let p = data.obank().get(cbr).unwrap();
        let d = data.vbank().get(p.get_in(0).unwrap()).unwrap().get_addr().clone();
        (d, p.get_in(1).unwrap(), p.is_boolean_flip())
    };
    let br = data.new_op(2, addr.clone());
    data.op_set_opcode(br, crate::typeop::type_op_for(OpCode::CPUI_CBRANCH));
    let dvn = data.new_code_ref(&dest);
    data.op_set_input(br, dvn, 0).expect("latchthread: branch target");
    let cvn = input(data, &map, cond);
    data.op_set_input(br, cvn, 1).expect("latchthread: branch condition");
    if flip {
        data.op_flip_condition(br);
    }
    data.op_insert_end(br, t);
    ops_t.push(br);
    data.structure_reset();

    let mut ops_a = chain;
    ops_a.push(cbr);
    Plan { a, b: t, ops_a, ops_b: ops_t, thread: Some((t, x)) }
}

/// After the join: the copy's exit edge is never taken, so wherever the code
/// after the loop exit `x` reads a value `A` passed into the joined block `j`, it
/// reads that value's MULTIEQUAL in `j` instead, which holds it on every path
/// that gets there.  The loop's variable then does not live past the loop beside
/// its own copy.
pub(crate) fn reroute_exit_uses(data: &mut Funcdata, j: BlockId, x: BlockId) {
    let only_j = {
        let xb = data.bblocks_ref().block(x);
        xb.size_in() == 1 && xb.get_in(0) == j
    };
    let slot = data.bblocks_ref().block(x).get_in_index(j);
    for (op, p) in phis(data, j) {
        let _ = op;
        if p.ins.len() != 2 {
            continue;
        }
        let va = p.ins[0];
        let uses: Vec<OpId> = data.vbank().get(va).unwrap().descend_iter().collect();
        for u in uses {
            let (blk, is_phi, slots) = {
                let up = data.obank().get(u).unwrap();
                let slots: Vec<i32> = (0..up.num_input()).filter(|&s| up.get_in(s) == Some(va)).collect();
                (up.get_parent(), up.code() == OpCode::CPUI_MULTIEQUAL, slots)
            };
            let Some(blk) = blk else { continue };
            if blk == x && is_phi {
                if slots.contains(&slot) {
                    data.op_set_input(u, p.out, slot).expect("latchthread: exit input");
                }
            } else if only_j && data.bblocks_ref().dominates(x, Some(blk)) {
                for s in slots {
                    data.op_set_input(u, p.out, s).expect("latchthread: exit use");
                }
            }
        }
    }
}

/// Send a block that ends in a copy of its loop head's test back to the head.
///
/// The head `H` holds only MULTIEQUALs and a pure test that sends it to `S` (the
/// body) or `E`.  A block `L` in the loop ends in the same test on the values it
/// carries into the next iteration and jumps to `S` or `E` itself: the compiler
/// copied the head's test into `L` and threaded `L` past the head.  `L` jumps to
/// `H` instead, each header MULTIEQUAL taking the value `L` passed to the
/// corresponding MULTIEQUAL of `S` or `E` (or its own value, when none reads it).
/// `H` runs nothing but its test, the test agrees with `L`'s on every value, and
/// `S` and `E` receive the same values, so every path computes the same.
pub(crate) fn rejoin_head(data: &mut Funcdata) -> bool {
    let graph = data.bblocks_ref();
    let Some(root) = graph.root else { return false };
    let n = graph.block(root).get_size();
    for i in 0..n {
        let h = data.bblocks_ref().block(root).get_block(i);
        let Some((hcbr, htt)) = branch_of(data, h) else { continue };
        let hb = data.bblocks_ref().block(h);
        if !(0..hb.size_in()).any(|j| hb.is_back_edge_in(j)) {
            continue;
        }
        let Some(hchain) = test_only(data, h, hcbr) else { continue };
        let (s0, s1) = (hb.get_out(0), hb.get_out(1));
        // Each in-loop block ending in a branch to the same two targets.
        for s in [s0, s1] {
            let sb = data.bblocks_ref().block(s);
            for j in 0..sb.size_in() {
                let l = sb.get_in(j);
                if l == h || l == s0 || l == s1 || !data.bblocks_ref().dominates(h, Some(l)) {
                    continue;
                }
                let lb = data.bblocks_ref().block(l);
                if lb.size_out() != 2 || ![s0, s1].contains(&lb.get_out(0)) || ![s0, s1].contains(&lb.get_out(1)) {
                    continue;
                }
                if let Ok(map) = rejoin_map(data, h, hcbr, htt, &hchain, l) {
                    rejoin_execute(data, h, l, map);
                    return true;
                }
            }
        }
    }
    false
}

/// The ops of `h` besides its MULTIEQUALs when they compute only the branch
/// condition of `cbr` from pure operations.
fn test_only(data: &Funcdata, h: BlockId, cbr: OpId) -> Option<Vec<OpId>> {
    let mut chain = Vec::new();
    for op in data.bb_ops(h) {
        let p = data.obank().get(op).unwrap();
        if op == cbr || p.code() == OpCode::CPUI_MULTIEQUAL {
            continue;
        }
        if !pure_code(p.code()) || chain.len() >= 8 {
            return None;
        }
        let w = p.get_out()?;
        let vn = data.vbank().get(w).unwrap();
        if vn.is_addr_tied() || vn.is_persist() {
            return None;
        }
        chain.push(op);
    }
    for &op in &chain {
        let w = data.obank().get(op).unwrap().get_out().unwrap();
        if !data.vbank().get(w).unwrap().descend_iter().all(|u| u == cbr || chain.contains(&u)) {
            return None;
        }
    }
    Some(chain)
}

/// The value each header MULTIEQUAL of `h` takes from `l`, when sending `l` to `h`
/// keeps every value and outcome.
fn rejoin_map(
    data: &Funcdata,
    h: BlockId,
    hcbr: OpId,
    htt: BlockId,
    hchain: &[OpId],
    l: BlockId,
) -> Result<Vec<(OpId, VarnodeId)>, &'static str> {
    let g = data.bblocks_ref();
    let (lcbr, ltt) = branch_of(data, l).ok_or("L is not a two-way branch")?;
    let hphis = phis(data, h);
    let mut take: HashMap<VarnodeId, VarnodeId> = HashMap::new();
    let hb = g.block(h);
    for t in [hb.get_out(0), hb.get_out(1)] {
        let tb = g.block(t);
        let (sh, sl) = (tb.get_in_index(h) as usize, tb.get_in_index(l) as usize);
        for (_, p) in phis(data, t) {
            let (u, w) = (p.ins[sh], p.ins[sl]);
            if hphis.iter().any(|(_, q)| q.out == u) {
                if take.get(&u).is_some_and(|&x| x != w) {
                    return Err("two values for one MULTIEQUAL");
                }
                take.insert(u, w);
            } else if u != w {
                return Err("target MULTIEQUAL reads a value of the head");
            }
        }
    }
    let mut out = Vec::new();
    for (op, p) in &hphis {
        let w = take.get(&p.out).copied().unwrap_or(p.out);
        if w != p.out {
            // Every other reader of the MULTIEQUAL would see the new value.
            let ok = data.vbank().get(p.out).unwrap().descend_iter().all(|u| {
                hchain.contains(&u) || u == hcbr || {
                    let up = data.obank().get(u).unwrap();
                    up.code() == OpCode::CPUI_MULTIEQUAL
                        && up.get_parent().is_some_and(|pb| pb == hb.get_out(0) || pb == hb.get_out(1))
                        && {
                            let pb = up.get_parent().unwrap();
                            let sl = g.block(pb).get_in_index(h);
                            (0..up.num_input()).all(|s| up.get_in(s) != Some(p.out) || s == sl)
                        }
                }
            });
            if !ok {
                return Err("a header value is read past the test");
            }
        }
        out.push((*op, w));
    }
    // The head's test on the values L carries agrees with L's test.
    let hcond = data.obank().get(hcbr).unwrap().get_in(1).ok_or("no condition")?;
    let lcond = data.obank().get(lcbr).unwrap().get_in(1).ok_or("no condition")?;
    let sub = |v: VarnodeId| -> Ex {
        match hphis.iter().find(|(_, q)| q.out == v) {
            Some((op, _)) => ex_of(data, out.iter().find(|(o, _)| o == op).unwrap().1, EX_DEPTH),
            None => ex_of(data, v, EX_DEPTH),
        }
    };
    let eh = ex_sub(data, hcond, hchain, &sub);
    let el = ex_of(data, lcond, EX_DEPTH);
    let want = htt == ltt;
    if !(implied(&[(el.clone(), true)], &eh, want) && implied(&[(el.clone(), false)], &eh, !want)) {
        return Err("tests differ");
    }
    Ok(out)
}

fn rejoin_execute(data: &mut Funcdata, h: BlockId, l: BlockId, map: Vec<(OpId, VarnodeId)>) {
    let (s0, s1) = {
        let hb = data.bblocks_ref().block(h);
        (hb.get_out(0), hb.get_out(1))
    };
    let lcbr = data.bb_op_tail(l).unwrap();
    for t in [s0, s1] {
        let slot = data.bblocks_ref().block(t).get_in_index(l);
        for (op, _) in phis(data, t) {
            data.op_remove_input(op, slot);
            if data.obank().get(op).unwrap().num_input() == 1 {
                data.op_uninsert(op);
                data.op_set_opcode(op, crate::typeop::type_op_for(OpCode::CPUI_COPY));
                data.op_insert_begin(op, t);
            }
        }
        data.bblocks_mut().remove_edge(l, t);
    }
    data.op_destroy(lcbr);
    data.bblocks_mut().add_edge(l, h);
    for (op, v) in map {
        let n = data.obank().get(op).unwrap().num_input();
        data.op_insert_input(op, v, n).expect("latchthread: header input");
    }
    data.kuna_latch_blocks.push(h);
    data.structure_reset();
}

/// The loops and gotos the finished function prints when a latch test was put
/// back and the function has at most [`MAX_RECHECK_OPS`] ops, else `None`.  The
/// drive then decompiles the function again without putting tests back and keeps
/// this result only when it prints fewer loops and no more gotos
/// ([`keep_threaded`]): the point of the rewrite is one loop where the binary's
/// latches made two.
pub fn threaded_shape(fd: &Funcdata) -> Option<(usize, i32)> {
    if fd.kuna_latch_threads == 0 || fd.obank().iter_alive().count() > MAX_RECHECK_OPS {
        return None;
    }
    Some((printed_loops(fd)?, crate::p2_lift::kuna_loweredswitchkeep::printed_gotos(fd)))
}

/// Ops above which a function is not decompiled a second time to judge a test
/// put back (as for the latch join's goto check).
const MAX_RECHECK_OPS: usize = 1000;

/// Whether the threaded result `with` beats the decompile without it.
pub fn keep_threaded(with: (usize, i32), plain: &Funcdata) -> bool {
    match printed_loops(plain) {
        Some(loops) => with.0 < loops && with.1 <= crate::p2_lift::kuna_loweredswitchkeep::printed_gotos(plain),
        None => true,
    }
}

/// The loops the finished structure prints.
fn printed_loops(fd: &Funcdata) -> Option<usize> {
    use crate::block::BlockType;
    if fd.sblocks_get_size() == 0 {
        return None;
    }
    let g = fd.sblocks_ref();
    let mut stack = vec![g.root?];
    let mut n = 0;
    while let Some(b) = stack.pop() {
        let blk = g.block(b);
        if matches!(blk.get_type(), BlockType::WhileDo | BlockType::DoWhile | BlockType::InfLoop) {
            n += 1;
        }
        stack.extend(blk.get_list().iter().copied());
    }
    Some(n)
}

#[cfg(test)]
mod tests;
