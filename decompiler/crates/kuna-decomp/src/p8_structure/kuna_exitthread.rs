//! (kuna `exitthread`) Send a loop exit the compiler jump-threaded past the
//! code after the loop, or into its own copy of that code, back through it.
//!
//! When the state on one exit `X -> T` of a loop decides the test after the
//! loop, gcc sends that exit where the test would go (`fill_inbuf`'s
//! `insize < N` exit skips `if (insize == 0)`), or gives it a copy of the code
//! after the loop (`cron_pclose`'s `pid == -1` exit runs its own
//! `sigprocmask(..); pids[fd] = 0; return -1;`).  The loop then prints an
//! exit of its own inside its body, with the code after it twice.
//!
//! [`plan`] moves `X -> T` to `X -> H`, `H` another exit target of the loop,
//! when running `H` on the edge's values provably does what `T` did:
//! - each MULTIEQUAL of `H` takes the value its storage holds at the end of `X`;
//! - each two-way branch on the walk from `H` is decided by the facts on
//!   `X -> T` (the conditional edges on `X`'s dominator chain and `X`'s own
//!   branch, or the ranges their comparisons against constants give); at least
//!   one branch is decided;
//! - the walk reaches `T` having met no effect, each MULTIEQUAL of `T` getting
//!   what `X` gave it; or it meets the calls, stores, loads and writes of
//!   memory of `T`'s own copy one for one on equal values and reaches the
//!   copy's join with equal values, or returns what the copy returns.
//!
//! [`validate`] then checks every read the moved edge reaches on the rerouted
//! graph's dominator tree: its definition dominates it, and a value in memory
//! is the version `X` leaves, or the read takes a new MULTIEQUAL in `H`.  A
//! compiler that simplified the code after the loop with what its other exits
//! know leaves a test the moved exit does not decide, and that exit stays.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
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
    /// MULTIEQUAL in `H` for each and the reads that take it.
    patches: Patches,
}

fn code(data: &Funcdata, op: OpId) -> OpCode {
    data.obank().get(op).unwrap().code()
}

fn multiequals(data: &Funcdata, bl: BlockId) -> Vec<OpId> {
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
fn storage_at(data: &Funcdata, out: VarnodeId, x: BlockId) -> Option<VarnodeId> {
    let o = data.vbank().get(out).unwrap();
    let (addr, size) = (o.get_addr().clone(), o.get_size());
    let mut cur = Some(x);
    for _ in 0..MAX_UP {
        // Nothing writes it: an input still holds it.
        let Some(b) = cur else { return o.is_input().then_some(out) };
        for op in data.bb_ops(b).into_iter().rev() {
            if let Some(w) = data.obank().get(op).unwrap().get_out() {
                let wv = data.vbank().get(w).unwrap();
                if wv.get_size() == size && *wv.get_addr() == addr {
                    return (!wv.is_free()).then_some(w);
                }
                // A write of part of the storage, or of more than it: no one
                // value holds it.
                let wa = wv.get_addr();
                if wa.get_space().map(|s| s.get_index()) == addr.get_space().map(|s| s.get_index())
                    && wa.get_offset() < addr.get_offset().wrapping_add(size as u64)
                    && addr.get_offset() < wa.get_offset().wrapping_add(wv.get_size() as u64)
                {
                    return None;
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

/// A side effect on one path (a call, a store, a load, a write of memory):
/// the rerouted path must make the same ones in the same order.
#[derive(Clone)]
struct Effect {
    op: OpId,
    ins: Vec<Ex>,
    /// The INDIRECTs the op carries: storage, the value they take in, output.
    indirects: Vec<(Address, i32, Ex, VarnodeId)>,
}

/// The walk's state: the expression each value the walk defines has on the
/// rerouted edge.
struct Walk<'a> {
    data: &'a Funcdata,
    x: BlockId,
    /// `H`, on the walk from `H`; `None` on the walk of `T`'s own copy.
    h: Option<BlockId>,
    env: BTreeMap<VarnodeId, Ex>,
    blocks: Vec<BlockId>,
    /// The block whose ops are being read: a value from above `H` that `X`
    /// does not see may be read there only when `H` dominates it.
    at: Cell<Option<BlockId>>,
    /// Values from above `H` that `X` does not see, with the value of their
    /// storage at the end of `X`: a new MULTIEQUAL in `H` joins the two.
    patches: RefCell<Vec<(VarnodeId, VarnodeId)>>,
    /// The effects met so far (on `T`'s copy), or the count matched (from `H`).
    effects: Vec<Effect>,
    matched: usize,
}

/// Whether `v` lives in memory (a global, or a local whose address is taken):
/// writing it is an effect, and reading an older version of it is not allowed.
fn in_memory(data: &Funcdata, v: VarnodeId) -> bool {
    let vn = data.vbank().get(v).unwrap();
    vn.is_persist() || vn.is_addr_tied()
}

/// The callee of a direct CALL.
fn callee(data: &Funcdata, op: OpId) -> Option<Address> {
    let i = data.get_call_specs_index(op)?;
    let a = data.get_call_specs(i).get_entry_address();
    (!a.is_invalid()).then(|| a.clone())
}

impl<'a> Walk<'a> {
    fn new(data: &'a Funcdata, x: BlockId, h: Option<BlockId>) -> Self {
        Walk {
            data,
            x,
            h,
            env: BTreeMap::new(),
            blocks: Vec::new(),
            at: Cell::new(None),
            patches: RefCell::new(Vec::new()),
            effects: Vec::new(),
            matched: 0,
        }
    }

    /// The expression of `v` on the rerouted edge: a value the walk defines is
    /// expanded (or looked up, for a MULTIEQUAL or an effect's output); any
    /// other value must be available at the end of `x`.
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
        if self.h.is_none() {
            // `T`'s copy is reached from `X` as it is.
            return Some(outside_ex(self.data, v));
        }
        // A value in memory must be the version `X` leaves; a register value
        // only has to be defined on the way to `X`.
        if available(self.data, v, self.x) && (!in_memory(self.data, v) || storage_at(self.data, v, self.x) == Some(v)) {
            return Some(outside_ex(self.data, v));
        }
        self.patch(v).map(|b| outside_ex(self.data, b))
    }

    /// The value `X` gives a new MULTIEQUAL in `H` for `v`, a value defined
    /// above `H` and read in a block `H` dominates.
    fn patch(&self, v: VarnodeId) -> Option<VarnodeId> {
        if let Some(&(_, b)) = self.patches.borrow().iter().find(|(u, _)| *u == v) {
            return Some(b);
        }
        let h = self.h?;
        let g = self.data.bblocks_ref();
        if !self.at.get().is_some_and(|a| g.dominates(h, Some(a))) {
            return None;
        }
        self.patch_at(v)
    }

    /// [`Self::patch`] for a read the caller knows `H` dominates once `X`
    /// enters it.
    fn patch_at(&self, v: VarnodeId) -> Option<VarnodeId> {
        if let Some(&(_, b)) = self.patches.borrow().iter().find(|(u, _)| *u == v) {
            return Some(b);
        }
        let h = self.h?;
        let g = self.data.bblocks_ref();
        let vn = self.data.vbank().get(v).unwrap();
        if vn.is_free() || vn.is_volatile() || vn.is_constant() || vn.is_input() {
            return None;
        }
        let space = vn.get_space().get_type();
        if space != kuna_base::space::spacetype::IPTR_PROCESSOR && space != kuna_base::space::spacetype::IPTR_SPACEBASE {
            return None;
        }
        let db = self.data.obank().get(vn.get_def()?).unwrap().get_parent()?;
        if db == h || !g.dominates(db, Some(h)) {
            return None;
        }
        let b = storage_at(self.data, v, self.x)?;
        if !available(self.data, b, self.x) || self.data.vbank().get(b).unwrap().is_constant() {
            return None;
        }
        self.patches.borrow_mut().push((v, b));
        Some(b)
    }

    /// Enter block `b` from `prev`: bind its MULTIEQUALs and check its ops.
    fn enter(&mut self, b: BlockId, prev: BlockId, last: bool) -> Option<()> {
        let slot = self.data.bblocks_ref().block(b).get_in_index(prev);
        if slot < 0 {
            return None;
        }
        let mut bound = Vec::new();
        self.at.set(Some(prev));
        for op in multiequals(self.data, b) {
            let p = self.data.obank().get(op).unwrap();
            let e = if self.h.is_none() && prev == self.x {
                outside_ex(self.data, p.get_in(slot)?)
            } else {
                self.ex(p.get_in(slot)?, EX_DEPTH)?
            };
            bound.push((p.get_out()?, e));
        }
        self.env.extend(bound);
        self.blocks.push(b);
        self.run(b, last)
    }

    /// Whether the walk can read `v`.
    fn readable(&self, v: VarnodeId) -> bool {
        self.ex(v, EX_DEPTH).is_some() || self.defined_here(v)
    }

    /// Every op of `b` runs on the new path: pure ops read what is there, and
    /// each effect is recorded (on `T`'s copy) or matched against the next
    /// one of `want` (from `H`).
    fn run(&mut self, b: BlockId, last: bool) -> Option<()> {
        self.at.set(Some(b));
        let data = self.data;
        for op in data.bb_ops(b) {
            let p = data.obank().get(op).unwrap();
            let c = p.code();
            match c {
                // A branch's input 0 is its destination; INDIRECTs go with
                // the op they belong to.
                OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_BRANCH | OpCode::CPUI_INDIRECT => continue,
                OpCode::CPUI_CBRANCH => {
                    if !self.readable(p.get_in(1)?) {
                        return None;
                    }
                    continue;
                }
                OpCode::CPUI_RETURN if last => continue,
                _ => {}
            }
            let mem_out = p.get_out().is_some_and(|o| in_memory(data, o));
            let pure = pure_code(c) || matches!(c, OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_CAST);
            if pure && !mem_out {
                for s in 0..p.num_input() {
                    if !self.readable(p.get_in(s)?) {
                        return None;
                    }
                }
                continue;
            }
            // A load nothing reads (the stack guard's, before dead code
            // collects it) is gone from the output.
            if c == OpCode::CPUI_LOAD && dead(data, op, 4) {
                continue;
            }
            if !(pure || matches!(c, OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_STORE | OpCode::CPUI_LOAD)) {
                return None;
            }
            if c == OpCode::CPUI_CALL && callee(data, op).is_none() {
                return None;
            }
            self.effect(b, op)?;
        }
        Some(())
    }

    /// Record or match effect `op` of block `b`.
    fn effect(&mut self, b: BlockId, op: OpId) -> Option<()> {
        let data = self.data;
        let p = data.obank().get(op).unwrap();
        // The call target and a STORE's or LOAD's space are compared apart.
        let first = match p.code() {
            OpCode::CPUI_CALL | OpCode::CPUI_STORE | OpCode::CPUI_LOAD => 1,
            _ => 0,
        };
        let mut ins = Vec::new();
        for s in first..p.num_input() {
            ins.push(self.ex(p.get_in(s)?, EX_DEPTH)?);
        }
        let mut indirects = Vec::new();
        for o in data.bb_ops(b) {
            let q = data.obank().get(o).unwrap();
            if q.code() != OpCode::CPUI_INDIRECT {
                continue;
            }
            let iop = data.vbank().get(q.get_in(1)?).unwrap();
            if crate::substrate::funcdata_varnode::op_iop_decode(iop.get_offset()) != op {
                continue;
            }
            let out = q.get_out()?;
            let ov = data.vbank().get(out).unwrap();
            indirects.push((ov.get_addr().clone(), ov.get_size(), self.ex(q.get_in(0)?, EX_DEPTH)?, out));
        }
        let e = Effect { op, ins, indirects };
        if self.h.is_none() {
            if let Some(out) = p.get_out() {
                if !pure_code(p.code()) {
                    self.env.insert(out, Ex::Leaf(out));
                }
            }
            for &(_, _, _, out) in &e.indirects {
                self.env.insert(out, Ex::Leaf(out));
            }
            self.effects.push(e);
            return Some(());
        }
        let want = self.effects.get(self.matched)?;
        let q = data.obank().get(want.op).unwrap();
        if q.code() != p.code() || q.num_input() != p.num_input() || want.ins.len() != e.ins.len() {
            return None;
        }
        match p.code() {
            OpCode::CPUI_CALL => {
                if callee(data, op) != callee(data, want.op) {
                    return None;
                }
            }
            OpCode::CPUI_STORE | OpCode::CPUI_LOAD => {
                if data.vbank().get(p.get_in(0)?).unwrap().get_offset() != data.vbank().get(q.get_in(0)?).unwrap().get_offset() {
                    return None;
                }
            }
            _ => {}
        }
        if !e.ins.iter().zip(&want.ins).all(|(a, b)| equal(a, b)) {
            return None;
        }
        match (p.get_out(), q.get_out()) {
            (None, None) => {}
            (Some(a), Some(b)) => {
                let (va, vb) = (data.vbank().get(a).unwrap(), data.vbank().get(b).unwrap());
                if va.get_size() != vb.get_size() || (in_memory(data, a) && va.get_addr() != vb.get_addr()) {
                    return None;
                }
                if !pure_code(p.code()) {
                    self.env.insert(a, Ex::Leaf(b));
                }
            }
            _ => return None,
        }
        // An INDIRECT stands for what the effect may do to a storage: the
        // copy's INDIRECT on the same storage from the same value is the same.
        let mut mapped = Vec::new();
        for (addr, size, input, out) in &e.indirects {
            if let Some((_, _, tin, tout)) = want.indirects.iter().find(|(a, s, _, _)| a == addr && s == size) {
                if equal(input, tin) {
                    mapped.push((*out, Ex::Leaf(*tout)));
                }
            }
        }
        self.env.extend(mapped);
        self.matched += 1;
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
fn outside_ex(data: &Funcdata, v: VarnodeId) -> Ex {
    canon(data, ex_of(data, v, EX_DEPTH), 4)
}

fn equal(a: &Ex, b: &Ex) -> bool {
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

/// A value's signed range, unsigned range and one value it cannot take.
type Bound = (Option<(i64, i64)>, Option<(u64, u64)>, Option<u64>);

/// The values `e` may take given `holds` of the comparison `(code, k,
/// e_left)`.
fn bound(code: OpCode, size: i32, k: u64, left: bool, holds: bool) -> Bound {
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

/// Where `T`'s own copy of the post-loop code goes when it is done: it
/// returns, or it falls into a join `J` from its last block.
enum CopyEnd {
    Return(BlockId),
    Join(BlockId, BlockId),
}

/// Blocks `T`'s copy may hold.
const MAX_COPY: usize = 4;

/// The walk of `T`'s copy from `X`: `T` and the blocks only `T` leads to, up
/// to a return or a join, recording its effects.
fn copy_side<'a>(data: &'a Funcdata, loops: &Loops, comp: usize, x: BlockId, t: BlockId) -> Option<(Walk<'a>, CopyEnd)> {
    let g = data.bblocks_ref();
    let mut w = Walk::new(data, x, None);
    let mut prev = x;
    let mut cur = t;
    for _ in 0..MAX_COPY {
        if loops.cycle_of(data, cur) == Some(comp) || (cur != t && g.block(cur).size_in() != 1) {
            return None;
        }
        let cb = g.block(cur);
        w.enter(cur, prev, cb.size_out() == 0)?;
        match cb.size_out() {
            0 => {
                return_of(data, cur)?;
                return Some((w, CopyEnd::Return(cur)));
            }
            1 => {
                let n = cb.get_out(0);
                if g.block(n).size_in() > 1 {
                    return Some((w, CopyEnd::Join(n, cur)));
                }
                prev = cur;
                cur = n;
            }
            _ => return None,
        }
    }
    None
}

/// The reroute of exit `x -> t` through exit target `h` of loop `comp`, when
/// it is proven to change nothing.
fn plan(data: &Funcdata, loops: &Loops, comp: usize, x: BlockId, t: BlockId, h: BlockId) -> Option<Reroute> {
    let g = data.bblocks_ref();
    let xb = g.block(x);
    if xb.get_out(0) == h || xb.get_out(1) == h {
        return None;
    }
    // H's values on the new edge.
    let mut hvals = Vec::new();
    for op in multiequals(data, h) {
        let out = data.obank().get(op).unwrap().get_out()?;
        let v = same_storage_phi_in(data, out, t, x).or_else(|| storage_at(data, out, x))?;
        if !available(data, v, x) || data.vbank().get(v).unwrap().is_constant() {
            return None;
        }
        hvals.push((op, v));
    }
    let mut facts: Vec<(Ex, bool)> = Vec::new();
    chain_facts(data, x, None, &mut facts);
    facts.push(edge_fact(data, x, t)?);
    let facts: Vec<(Ex, bool)> = facts.into_iter().map(|(e, b)| (canon(data, e, 4), b)).collect();

    // T's own copy, when the walk is to end at an equal return or join.
    let copy = copy_side(data, loops, comp, x, t);
    let mut w = Walk::new(data, x, Some(h));
    if let Some((c, _)) = &copy {
        w.effects = c.effects.clone();
    }
    for &(op, v) in &hvals {
        let out = data.obank().get(op).unwrap().get_out()?;
        w.env.insert(out, outside_ex(data, v));
    }
    let mut prev = x;
    let mut cur = h;
    // The walk must cross a test: an exit that reaches the same code without one
    // is a shared return, not a threaded test.
    let mut decided = false;
    let done = |w: &Walk| -> Option<Reroute> {
        let patches = validate(w, t)?;
        Some(Reroute { x, t, h, hvals: hvals.clone(), patches })
    };
    for step in 0..MAX_PATH {
        if loops.cycle_of(data, cur) == Some(comp) {
            return None;
        }
        if cur == t {
            // The walk reaches T itself, with no effect on the way: each
            // MULTIEQUAL gets what X gave it.
            if w.matched != 0 {
                return None;
            }
            let tb = g.block(t);
            let (sp, sx) = (tb.get_in_index(prev), tb.get_in_index(x));
            w.at.set(Some(prev));
            for op in multiequals(data, t) {
                let p = data.obank().get(op).unwrap();
                let a = w.ex(p.get_in(sp)?, EX_DEPTH)?;
                let b = outside_ex(data, p.get_in(sx)?);
                if !available(data, p.get_in(sx)?, x) || !equal(&a, &b) {
                    return None;
                }
            }
            return if decided { done(&w) } else { None };
        }
        if let Some((c, CopyEnd::Join(j, tl))) = &copy {
            if cur == *j {
                // The walk and T's copy meet at J: the same effects, and each
                // MULTIEQUAL of J gets the same value from both.
                if !decided || w.matched != c.effects.len() {
                    return None;
                }
                let jb = g.block(*j);
                let (sp, st) = (jb.get_in_index(prev), jb.get_in_index(*tl));
                w.at.set(Some(prev));
                c.at.set(Some(*tl));
                for op in multiequals(data, *j) {
                    let p = data.obank().get(op).unwrap();
                    let a = w.ex(p.get_in(sp)?, EX_DEPTH)?;
                    let b = c.ex(p.get_in(st)?, EX_DEPTH)?;
                    if !equal(&a, &b) {
                        return None;
                    }
                }
                return done(&w);
            }
        }
        let cb = g.block(cur);
        let last = cb.size_out() == 0;
        let ok = if step == 0 {
            w.blocks.push(h);
            w.run(h, last)
        } else {
            w.enter(cur, prev, last)
        };
        ok?;
        match cb.size_out() {
            0 => {
                // A return: T's copy returns the same values after the same
                // effects.
                let Some((c, CopyEnd::Return(tr))) = &copy else { return None };
                if !decided || w.matched != c.effects.len() {
                    return None;
                }
                let (ra, rb) = (return_of(data, cur)?, return_of(data, *tr)?);
                let (oa, ob) = (data.obank().get(ra).unwrap(), data.obank().get(rb).unwrap());
                if oa.num_input() != ob.num_input() {
                    return None;
                }
                for i in 0..oa.num_input() {
                    let a = w.ex(oa.get_in(i)?, EX_DEPTH)?;
                    let b = c.ex(ob.get_in(i)?, EX_DEPTH)?;
                    if !equal(&a, &b) {
                        return None;
                    }
                }
                return done(&w);
            }
            1 => {
                prev = cur;
                cur = cb.get_out(0);
            }
            2 => {
                let (cbr, tt) = branch_of(data, cur)?;
                let goal = w.ex(data.obank().get(cbr).unwrap().get_in(1)?, EX_DEPTH)?;
                let next = match decide(&facts, &goal) {
                    Some(true) => tt,
                    Some(false) => {
                        if cb.get_out(0) == tt {
                            cb.get_out(1)
                        } else {
                            cb.get_out(0)
                        }
                    }
                    None => return None,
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

/// The dominator tree of the graph with `x -> t` moved to `x -> h`, by block
/// index.
struct NewDom {
    idom: Vec<usize>,
    reach: Vec<bool>,
    succ: Vec<Vec<usize>>,
}

const NONE: usize = usize::MAX;

impl NewDom {
    fn new(data: &Funcdata, x: BlockId, t: BlockId, h: BlockId) -> Option<NewDom> {
        let g = data.bblocks_ref();
        let n = data.bblocks_get_size() as usize;
        let ix = |b: BlockId| usize::try_from(g.block(b).get_index()).ok();
        let (xi, ti, hi) = (ix(x)?, ix(t)?, ix(h)?);
        let mut succ = vec![Vec::new(); n];
        let mut root = NONE;
        for (i, out) in succ.iter_mut().enumerate() {
            let b = data.bblocks_get_block(i as i32);
            let bb = g.block(b);
            if bb.is_entry_point() || (root == NONE && i == 0 && bb.size_in() == 0) {
                root = i;
            }
            for e in 0..bb.size_out() {
                let mut j = ix(bb.get_out(e))?;
                if i == xi && j == ti {
                    j = hi;
                }
                if j >= n {
                    return None;
                }
                out.push(j);
            }
        }
        if root == NONE {
            return None;
        }
        // Reverse postorder from the root.
        let mut po = vec![NONE; n];
        let mut order = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        let mut stack = vec![(root, 0usize)];
        seen[root] = true;
        while let Some(&mut (v, ref mut e)) = stack.last_mut() {
            if *e < succ[v].len() {
                let w = succ[v][*e];
                *e += 1;
                if !seen[w] {
                    seen[w] = true;
                    stack.push((w, 0));
                }
                continue;
            }
            po[v] = order.len();
            order.push(v);
            stack.pop();
        }
        let mut pred = vec![Vec::new(); n];
        for (i, out) in succ.iter().enumerate() {
            if seen[i] {
                for &j in out {
                    pred[j].push(i);
                }
            }
        }
        let mut idom = vec![NONE; n];
        idom[root] = root;
        let mut changed = true;
        while changed {
            changed = false;
            for &b in order.iter().rev() {
                if b == root {
                    continue;
                }
                let mut d = NONE;
                for &p in &pred[b] {
                    if idom[p] == NONE {
                        continue;
                    }
                    d = if d == NONE {
                        p
                    } else {
                        let (mut a, mut c) = (p, d);
                        while a != c {
                            while po[a] < po[c] {
                                a = idom[a];
                            }
                            while po[c] < po[a] {
                                c = idom[c];
                            }
                        }
                        a
                    };
                }
                if d != idom[b] {
                    idom[b] = d;
                    changed = true;
                }
            }
        }
        Some(NewDom { idom, reach: seen, succ })
    }

    fn dominates(&self, a: usize, b: usize) -> bool {
        if b >= self.reach.len() || !self.reach[b] {
            return false;
        }
        let mut c = b;
        loop {
            if c == a {
                return true;
            }
            let n = self.idom[c];
            if n == c || n == NONE {
                return false;
            }
            c = n;
        }
    }
}

/// Values the rerouted graph must patch, with the reads each patch takes:
/// `(value, value from X, reads)`.
type Patches = Vec<(VarnodeId, VarnodeId, Vec<(OpId, i32)>)>;

/// Check that every read reachable from `H` still sees a defined value once
/// `X` enters `H`: its definition dominates the read in the rerouted graph,
/// and a value in memory (whose versions cannot overlap) is the version `X`
/// leaves.  A read `H` dominates may take a patch instead.
fn validate(w: &Walk, t: BlockId) -> Option<Patches> {
    let data = w.data;
    let h = w.h?;
    let g = data.bblocks_ref();
    let dom = NewDom::new(data, w.x, t, h)?;
    let ix = |b: BlockId| g.block(b).get_index() as usize;
    let (hi, xi, ti) = (ix(h), ix(w.x), ix(t));
    // Blocks reachable from H.
    let mut inr = vec![false; dom.succ.len()];
    let mut stack = vec![hi];
    inr[hi] = true;
    while let Some(v) = stack.pop() {
        for &j in &dom.succ[v] {
            if !inr[j] {
                inr[j] = true;
                stack.push(j);
            }
        }
    }
    let mut reads: Vec<(VarnodeId, OpId, i32, usize)> = Vec::new();
    for u in 0..inr.len() {
        if !inr[u] {
            continue;
        }
        let bu = data.bblocks_get_block(u as i32);
        for op in data.bb_ops(bu) {
            let p = data.obank().get(op).unwrap();
            let phi = p.code() == OpCode::CPUI_MULTIEQUAL;
            for s in 0..p.num_input() {
                let v = p.get_in(s)?;
                let vn = data.vbank().get(v).unwrap();
                if vn.is_constant() || vn.is_free() || vn.is_annotation() {
                    continue;
                }
                let site = if phi { ix(g.block(bu).get_in(s)) } else { u };
                // T's slot for X goes away, and a MULTIEQUAL's read on an
                // in-edge from a block H does not reach is on no new path.
                if (phi && u == ti && site == xi) || !dom.reach[site] || !inr[site] {
                    continue;
                }
                let db = match vn.get_def().and_then(|d| data.obank().get(d).unwrap().get_parent()) {
                    Some(b) => ix(b),
                    None if vn.is_input() => NONE,
                    None => return None,
                };
                let under_h = dom.dominates(hi, site);
                if under_h && w.patches.borrow().iter().any(|(a, _)| *a == v) {
                    reads.push((v, op, s, site));
                    continue;
                }
                let defined = db == NONE || dom.dominates(db, site);
                let outside = db == NONE || !inr[db];
                let current = !in_memory(data, v) || !outside || storage_at(data, v, w.x) == Some(v);
                if defined && current {
                    continue;
                }
                if !under_h {
                    return None;
                }
                w.patch_at(v)?;
                reads.push((v, op, s, site));
            }
        }
    }
    let mut out: Patches = Vec::new();
    for &(v, b) in w.patches.borrow().iter() {
        // The new MULTIEQUAL takes `v` from H's old in-edges.
        let vn = data.vbank().get(v).unwrap();
        let db = ix(data.obank().get(vn.get_def()?).unwrap().get_parent()?);
        let hb = g.block(h);
        if !(0..hb.size_in()).all(|j| dom.dominates(db, ix(hb.get_in(j)))) {
            return None;
        }
        let uses: Vec<(OpId, i32)> = reads.iter().filter(|r| r.0 == v && dom.dominates(hi, r.3)).map(|r| (r.1, r.2)).collect();
        out.push((v, b, uses));
    }
    Some(out)
}

/// Whether every path from `b` ends at a call that does not return, within a
/// few blocks: an exit there is an error path, not post-loop code.
fn halts(data: &Funcdata, b: BlockId) -> bool {
    let g = data.bblocks_ref();
    let mut cur = b;
    for _ in 0..4 {
        let cb = g.block(cur);
        match cb.size_out() {
            0 => {
                return data.bb_op_tail(cur).and_then(|o| data.obank().get(o)).is_some_and(|o| o.code() == OpCode::CPUI_RETURN && o.get_halt_type() != 0);
            }
            1 => cur = cb.get_out(0),
            _ => return false,
        }
    }
    false
}

/// The first exit edge of a loop that may move to another exit target.
fn find(data: &Funcdata) -> Option<Reroute> {
    let loops = Loops::new(data)?;
    let g = data.bblocks_ref();
    let root = g.root?;
    let n = g.block(root).get_size();
    // Exit edges by loop.
    let mut exits: BTreeMap<usize, Vec<(BlockId, BlockId)>> = BTreeMap::new();
    for i in 0..n {
        let b = g.block(root).get_block(i);
        let Some(c) = loops.cycle_of(data, b) else { continue };
        let bb = g.block(b);
        for e in 0..bb.size_out() {
            let s = bb.get_out(e);
            if loops.cycle_of(data, s) != Some(c) {
                exits.entry(c).or_default().push((b, s));
            }
        }
    }
    for (&c, list) in &exits {
        // The exit targets that do not end in a call that never returns.
        let mut targets: Vec<BlockId> = Vec::new();
        for &(_, s) in list {
            if !halts(data, s) && !targets.contains(&s) {
                targets.push(s);
            }
        }
        // Only when every other exit of the loop goes back through `h`: the loop
        // is then left on one block and prints its tests as its condition or
        // breaks, with the code after it once.
        for &h in &targets {
            let mut first = None;
            let mut all = true;
            for &(x, t) in list {
                if t == h || halts(data, t) {
                    continue;
                }
                let r = if g.block(x).size_out() == 2 && branch_of(data, x).is_some() { plan(data, &loops, c, x, t, h) } else { None };
                match r {
                    Some(r) => {
                        first.get_or_insert(r);
                    }
                    None => {
                        all = false;
                        break;
                    }
                }
            }
            if all && first.is_some() {
                return first;
            }
        }
    }
    None
}

/// Move `r.x`'s edge from `r.t` to `r.h`. Every check that can fail comes
/// before the first change: a failure after it would leave `T`'s MULTIEQUALs
/// and in-edges out of step, so it panics instead of returning.
fn apply(data: &mut Funcdata, r: &Reroute) -> KunaResult<()> {
    let tb = data.bblocks_ref().block(r.t);
    let sx = tb.get_in_index(r.x);
    let shrink = tb.size_in() > 1;
    // The reads each patch takes, with a slot of a MULTIEQUAL in `T` past
    // `X`'s moved down, as the edge's removal moves it; `X` joins `H` last.
    let mut uses: Vec<Vec<(OpId, i32)>> = Vec::new();
    for (_, _, list) in &r.patches {
        let mut moved = Vec::new();
        for &(u, s) in list {
            let p = data.obank().get(u).ok_or_else(|| KunaError::lowlevel("exitthread: stale read"))?;
            let in_t = shrink && p.code() == OpCode::CPUI_MULTIEQUAL && p.get_parent() == Some(r.t);
            if in_t && s == sx {
                return Err(KunaError::lowlevel("exitthread: patched read on the moved edge"));
            }
            let s = if in_t && s > sx { s - 1 } else { s };
            if s >= p.num_input() - i32::from(in_t) {
                return Err(KunaError::lowlevel("exitthread: patched read out of range"));
            }
            moved.push((u, s));
        }
        uses.push(moved);
    }
    if shrink {
        for op in multiequals(data, r.t) {
            data.op_remove_input(op, sx);
            data.op_zero_multi(op).expect("exitthread: zero a MULTIEQUAL of T");
        }
    }
    data.bblocks_mut().switch_edge(r.x, r.t, r.h);
    let slot = data.bblocks_ref().block(r.h).get_in_index(r.x);
    for &(op, v) in &r.hvals {
        data.op_insert_input(op, v, slot).expect("exitthread: a MULTIEQUAL input for the moved edge");
    }
    // A value H's blocks read from above H: a MULTIEQUAL in H of it and the
    // value of its storage at the end of X, read wherever H dominates the read.
    for ((v, b, _), uses) in r.patches.iter().zip(&uses) {
        let (addr, size) = {
            let vn = data.vbank().get(*v).expect("exitthread: stale value");
            (vn.get_addr().clone(), vn.get_size())
        };
        let n = data.bblocks_ref().block(r.h).size_in();
        let ins: Vec<VarnodeId> = (0..n).map(|i| if i == slot { *b } else { *v }).collect();
        let pc = data.bb_op_head(r.h).and_then(|o| data.obank().get(o)).map(|o| o.get_addr().clone()).unwrap_or_else(|| addr.clone());
        let phi = data.new_op(n, pc);
        data.op_set_opcode(phi, crate::typeop::type_op_for(OpCode::CPUI_MULTIEQUAL));
        let out = data.new_varnode_out(size, &addr, phi).expect("exitthread: a patch MULTIEQUAL output");
        data.op_set_all_input(phi, &ins).expect("exitthread: patch MULTIEQUAL inputs");
        data.op_insert_begin(phi, r.h);
        for &(u, s) in uses {
            data.op_set_input(u, out, s).expect("exitthread: a patched read");
        }
    }
    data.structure_reset();
    Ok(())
}

/// Reroute threaded loop exits through the post-loop test (`exitthread on`).
pub struct ActionExitThread {
    base: ActionBase,
}

impl ActionExitThread {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionExitThread {
            base: ActionBase::new(crate::action::ruleflags::rule_onceperfunc, "exitthread", g),
        })
    }
}

impl Action for ActionExitThread {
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
        Some(Box::new(ActionExitThread { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().exit_thread
            || crate::p3_dataflow::kuna_unoptimized::is_unoptimized(data)
            || crate::p3_dataflow::kuna_unoptimized::frame_pointer(data)
        {
            return 0;
        }
        let mut moved = 0;
        for _ in 0..8 {
            let Some(r) = find(data) else { break };
            if apply(data, &r).is_err() {
                break;
            }
            moved += 1;
        }
        if moved == 0 || data.remove_unreachable_blocks(false, true).is_err() {
            return 0;
        }
        self.base_mut().count += moved;
        0
    }
}

