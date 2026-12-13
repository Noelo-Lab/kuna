//! (kuna `stdiomacro`) glibc's inlined stdio fast paths print as the call.
//!
//! glibc's `<bits/stdio.h>` defines `putc_unlocked`, `putchar_unlocked`,
//! `fputc_unlocked`, `getc_unlocked`, `getchar_unlocked` and `fgetc_unlocked`
//! as inline functions over two macro bodies:
//!
//! ```text
//!   __putc_unlocked_body(c, fp):
//!     fp->_IO_write_ptr >= fp->_IO_write_end
//!       ? __overflow(fp, (unsigned char) c)
//!       : (unsigned char) (*fp->_IO_write_ptr++ = c)
//!   __getc_unlocked_body(fp):
//!     fp->_IO_read_ptr >= fp->_IO_read_end
//!       ? __uflow(fp)
//!       : *(unsigned char *) fp->_IO_read_ptr++
//! ```
//!
//! gcc inlines them at -O1 and above, so one call in the source becomes a
//! diamond: a head that loads the two buffer pointers and branches, a fast arm
//! that stores through and steps the pointer, and a slow arm that calls
//! `__overflow` or `__uflow`.
//!
//! # What is proved
//!
//! The pass starts from each call to `__overflow(fp, x)` or `__uflow(fp)` in a
//! block `S` and declines unless all of these hold:
//!
//! * `S` has one predecessor `H`, which ends in a two-way branch to `S` and to
//!   a block `F` that has `H` as its only predecessor;
//! * `H` loads `p = fp->ptr` and `e = fp->end` (offsets 0x28/0x30 for the write
//!   buffer, 0x8/0x10 for the read buffer, the LP64 glibc `FILE` layout) through
//!   the same `fp` the call reads, branches to `S` exactly when `p >= e`
//!   (unsigned), and does nothing with side effects after the first load;
//! * `F` stores `p + 1` to `fp->ptr` and, for a write, the low byte of `x`
//!   through `p`, or for a read loads one byte `b` through `p`; everything else
//!   in `F` is pure or the memory effect of those two accesses;
//! * for a write, `x` is in `0..=255` (a byte constant, a zero extension of a
//!   byte or a value whose non-zero mask is a byte), so `(unsigned char) x == x`
//!   and the call is the macro's `__overflow(fp, (unsigned char) x)`;
//! * `S` computes nothing with side effects but the call; after the call it
//!   may test the result, and every such test is decided the same way for each
//!   value the fast arm yields (the byte, `0..=255`);
//! * the fast arm and the slow arm then meet: either both reach the same join
//!   `J` and every phi of `J` reads the same value from both, or both end in a
//!   return of the same values.  Values compare equal when they are the same
//!   varnode or constant, the same pure operation over equal values, the memory
//!   state after the fast-arm stores against the state after the call, or the
//!   fast arm's result (`(unsigned char) x` or `b`) against the call's.
//!
//! Under these conditions the diamond is the macro body evaluated at `S`, and
//! everything after it matches on both arms.
//!
//! # The rewrite
//!
//! The call becomes a typed builtin user-op `putc_unlocked(x, fp)` or
//! `getc_unlocked(fp)` (`putchar_unlocked(x)` and `getchar_unlocked()` when `fp`
//! is the `stdout` or `stdin` global) with the same output and memory effects,
//! and the edge `H -> F` is removed, so the fast arm dies and the repeating
//! fullloop folds the loads the head no longer needs.

use std::rc::Rc;

use kuna_base::types::uintb;
use kuna_num::opcodes::OpCode::{self, *};

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::kuna_strlenscan::eval;
use crate::op::PcodeOp;
use crate::userop::{BUILTIN_GETCHAR_UNLOCKED, BUILTIN_GETC_UNLOCKED, BUILTIN_PUTCHAR_UNLOCKED, BUILTIN_PUTC_UNLOCKED};

/// Ops a fold may leave in an arm or step through when comparing values: no
/// memory access, no call, no fault.
const PURE: &[OpCode] = &[
    CPUI_COPY,
    CPUI_INT_ADD,
    CPUI_INT_SUB,
    CPUI_INT_MULT,
    CPUI_INT_AND,
    CPUI_INT_OR,
    CPUI_INT_XOR,
    CPUI_INT_LEFT,
    CPUI_INT_RIGHT,
    CPUI_INT_SRIGHT,
    CPUI_INT_ZEXT,
    CPUI_INT_SEXT,
    CPUI_INT_NEGATE,
    CPUI_INT_2COMP,
    CPUI_SUBPIECE,
    CPUI_PIECE,
    CPUI_INT_EQUAL,
    CPUI_INT_NOTEQUAL,
    CPUI_INT_LESS,
    CPUI_INT_LESSEQUAL,
    CPUI_INT_SLESS,
    CPUI_INT_SLESSEQUAL,
    CPUI_INT_CARRY,
    CPUI_INT_SCARRY,
    CPUI_INT_SBORROW,
    CPUI_BOOL_NEGATE,
    CPUI_BOOL_AND,
    CPUI_BOOL_OR,
    CPUI_BOOL_XOR,
    CPUI_POPCOUNT,
    CPUI_PTRADD,
    CPUI_PTRSUB,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Put,
    Get,
}

/// (kuna) `ActionStdioMacro` — print an inlined glibc `putc_unlocked` /
/// `getc_unlocked` fast path as the call (option `stdiomacro`).
pub struct ActionStdioMacro {
    base: ActionBase,
    /// Unit-test override of the `stdio_macro` gate; the scheduled instance
    /// passes `false` and reads the live flag.
    enabled: bool,
}

impl ActionStdioMacro {
    pub fn new(enabled: bool, g: impl Into<String>) -> Self {
        Self { base: ActionBase::new(0, "stdiomacro", g), enabled }
    }
}

impl Action for ActionStdioMacro {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        grouplist
            .contains(self.get_group())
            .then(|| Box::new(Self { base: self.base.clone(), enabled: self.enabled }) as Box<dyn Action>)
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !self.enabled && !data.get_arch().stdio_macro {
            return 0;
        }
        let mut changed = 0;
        // One fold per scan: each rewrite removes blocks, so the call list is
        // read again after it.
        'scan: loop {
            for i in 0..data.num_calls() {
                let kind = match data.get_call_specs(i).get_name() {
                    "__overflow" => Kind::Put,
                    "__uflow" => Kind::Get,
                    _ => continue,
                };
                let call = data.get_call_specs(i).get_op();
                if let Ok(fold) = match_fold(data, call, kind) {
                    if rewrite(data, &fold).is_err() {
                        break 'scan;
                    }
                    changed += 1;
                    continue 'scan;
                }
            }
            break;
        }
        self.base.count += changed;
        (changed != 0) as ApplyResult
    }
}

struct Fold {
    kind: Kind,
    call: OpId,
    head: BlockId,
    fast: BlockId,
}

/// What the fast arm yields and how its memory effects are recognized.
struct Ctx {
    call: OpId,
    /// The call's output, the result of the slow arm.
    result: Option<VarnodeId>,
    /// The low byte the fast arm writes (`x`) or the byte it reads (`b`).
    byte: Low,
    /// Ops of the fast arm that belong to the macro body.
    fast_own: Vec<OpId>,
    /// Storage the fast arm's accesses may change (their INDIRECT outputs).
    fast_touched: Vec<(kuna_base::address::Address, i32)>,
    /// The slow arm's blocks, from the call's block to where it meets the
    /// fast arm.
    path: Vec<BlockId>,
}

impl Ctx {
    /// The values the fast arm can yield as the result.
    fn fast_values(&self) -> Vec<u64> {
        match self.byte {
            Low::Const(k) => vec![k],
            Low::Var(_) => (0..=255).collect(),
        }
    }
}

fn op(data: &Funcdata, id: OpId) -> Option<&PcodeOp> {
    data.obank().get(id)
}

fn def(data: &Funcdata, v: VarnodeId) -> Option<&PcodeOp> {
    op(data, data.vbank().get(v)?.get_def()?)
}

fn size(data: &Funcdata, v: VarnodeId) -> Option<i32> {
    data.vbank().get(v).map(|n| n.get_size())
}

fn constant(data: &Funcdata, v: VarnodeId) -> Option<u64> {
    let n = data.vbank().get(v)?;
    n.is_constant().then(|| n.get_offset())
}

/// `v`'s value when it is a constant or a COPY of one.
fn copied_constant(data: &Funcdata, v: VarnodeId) -> Option<u64> {
    if let Some(k) = constant(data, v) {
        return Some(k);
    }
    let d = def(data, v)?;
    if d.code() != CPUI_COPY {
        return None;
    }
    constant(data, d.get_in(0)?)
}

/// The successors a CBRANCH block takes when its condition is true and false.
fn taken(data: &Funcdata, b: BlockId) -> Option<(BlockId, BlockId)> {
    let fb = data.bblocks_ref().block(b);
    if fb.size_out() != 2 {
        return None;
    }
    let tail = op(data, data.bb_op_tail(b)?)?;
    if tail.code() != CPUI_CBRANCH {
        return None;
    }
    let (t, f) = (fb.get_true_out(), fb.get_false_out());
    Some(if tail.is_boolean_flip() { (f, t) } else { (t, f) })
}

/// `v` is `fp + off` (PTRSUB or INT_ADD with a constant, through COPYs).
fn field_of(data: &Funcdata, v: VarnodeId) -> Option<(VarnodeId, u64)> {
    let mut v = v;
    for _ in 0..4 {
        let d = def(data, v)?;
        match d.code() {
            CPUI_COPY => v = d.get_in(0)?,
            CPUI_PTRSUB | CPUI_INT_ADD => {
                let (a, b) = (d.get_in(0)?, d.get_in(1)?);
                if let Some(k) = constant(data, b) {
                    return Some((a, k));
                }
                return Some((b, constant(data, a)?));
            }
            _ => return None,
        }
    }
    None
}

/// `v` with INDIRECTs whose effect-op is in `owners` stepped over, and how
/// many were stepped over.
fn peel(data: &Funcdata, mut v: VarnodeId, owners: &[OpId]) -> (VarnodeId, u32) {
    let mut n = 0;
    for _ in 0..16 {
        let Some(d) = def(data, v) else { break };
        if d.code() != CPUI_INDIRECT {
            break;
        }
        let Some(iop) = d.get_in(1).and_then(|i| constant_iop(data, i)) else { break };
        if !owners.contains(&iop) {
            break;
        }
        let Some(a) = d.get_in(0) else { break };
        v = a;
        n += 1;
    }
    (v, n)
}

fn constant_iop(data: &Funcdata, v: VarnodeId) -> Option<OpId> {
    let n = data.vbank().get(v)?;
    if n.get_space().get_name() != "iop" {
        return None;
    }
    let id = crate::funcdata_varnode::op_iop_decode(n.get_offset());
    op(data, id).map(|_| id)
}

/// The low byte of a value: a constant, or the varnode whose low byte it is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Low {
    Const(u64),
    Var(VarnodeId),
}

fn low_byte(data: &Funcdata, mut v: VarnodeId) -> Low {
    for _ in 0..8 {
        if let Some(k) = constant(data, v) {
            return Low::Const(k & 0xff);
        }
        let Some(d) = def(data, v) else { break };
        let next = match d.code() {
            CPUI_COPY | CPUI_INT_ZEXT | CPUI_INT_SEXT => d.get_in(0),
            CPUI_SUBPIECE if d.get_in(1).and_then(|k| constant(data, k)) == Some(0) => d.get_in(0),
            CPUI_INT_AND => {
                let (a, b) = (d.get_in(0), d.get_in(1));
                match (a.and_then(|a| constant(data, a)), b.and_then(|b| constant(data, b))) {
                    (_, Some(k)) if k & 0xff == 0xff => a,
                    (Some(k), _) if k & 0xff == 0xff => b,
                    _ => None,
                }
            }
            _ => None,
        };
        match next {
            Some(n) => v = n,
            None => break,
        }
    }
    Low::Var(v)
}

/// Two low bytes are equal: the same constant or varnode, or phis of one
/// block whose inputs have equal low bytes edge by edge.
fn same_low(data: &Funcdata, a: Low, b: Low, depth: u32) -> bool {
    if a == b {
        return true;
    }
    let (Low::Var(x), Low::Var(y)) = (a, b) else { return false };
    if depth > 2 {
        return false;
    }
    let (Some(dx), Some(dy)) = (def(data, x), def(data, y)) else { return false };
    if dx.code() != CPUI_MULTIEQUAL || dy.code() != CPUI_MULTIEQUAL {
        return false;
    }
    if dx.get_parent() != dy.get_parent() || dx.num_input() != dy.num_input() {
        return false;
    }
    (0..dx.num_input()).all(|i| match (dx.get_in(i), dy.get_in(i)) {
        (Some(u), Some(v)) => same_low(data, low_byte(data, u), low_byte(data, v), depth + 1),
        _ => false,
    })
}

/// `x` is provably in `0..=255`.
fn in_byte_range(data: &Funcdata, x: VarnodeId) -> bool {
    if let Some(k) = constant(data, x) {
        return k <= 0xff;
    }
    let Some(n) = data.vbank().get(x) else { return false };
    if n.get_nz_mask() & !0xff == 0 {
        return true;
    }
    let Some(d) = def(data, x) else { return false };
    match d.code() {
        CPUI_INT_ZEXT => d.get_in(0).and_then(|a| size(data, a)) == Some(1),
        CPUI_INT_AND => {
            [d.get_in(0), d.get_in(1)].into_iter().flatten().any(|a| constant(data, a).is_some_and(|k| k <= 0xff))
        }
        CPUI_COPY => d.get_in(0).is_some_and(|a| in_byte_range(data, a)),
        _ => false,
    }
}

fn is_pure(code: OpCode) -> bool {
    PURE.contains(&code)
}

fn match_fold(data: &Funcdata, call: OpId, kind: Kind) -> Result<Fold, &'static str> {
    let c = op(data, call).ok_or("stale call")?;
    let want = match kind {
        Kind::Put => 3,
        Kind::Get => 2,
    };
    if c.code() != CPUI_CALL || c.num_input() != want {
        return Err("arity");
    }
    let fp = c.get_in(1).ok_or("no fp")?;
    if size(data, fp) != Some(8) {
        return Err("fp not 8 bytes");
    }
    let x = if kind == Kind::Put { Some(c.get_in(2).ok_or("no x")?) } else { None };
    let slow = c.get_parent().ok_or("no parent")?;
    let sb = data.bblocks_ref().block(slow);
    if sb.size_in() != 1 {
        return Err("slow arm has several predecessors");
    }
    let head = sb.get_in(0);
    let (h_true, h_false) = taken(data, head).ok_or("head is not a two-way branch")?;
    let fast = if h_true == slow { h_false } else { h_true };
    if fast == slow || fast == head || data.bblocks_ref().block(fast).size_in() != 1 {
        return Err("fast arm shape");
    }
    let (ptr_off, end_off) = match kind {
        Kind::Put => (0x28, 0x30),
        Kind::Get => (0x8, 0x10),
    };

    // The head: the two buffer loads, then nothing with side effects.  The
    // loads may sit higher up a chain of single-predecessor blocks ending in
    // the head (gcc hoists the pointer load above a branch both arms share).
    let (mut p, mut e) = (None, None);
    let mut blk = head;
    let mut climb: Vec<(BlockId, usize)> = Vec::new();
    loop {
        let ops = data.bb_ops(blk);
        let mut first = None;
        for (i, &o) in ops.iter().enumerate() {
            let po = op(data, o).ok_or("stale")?;
            if po.code() != CPUI_LOAD {
                continue;
            }
            let Some((base, off)) = po.get_in(1).and_then(|a| field_of(data, a)) else { continue };
            if base != fp || (off != ptr_off && off != end_off) {
                continue;
            }
            let slot = if off == ptr_off { &mut p } else { &mut e };
            if slot.is_some() {
                // A nearer load of the same field already counts.
                continue;
            }
            *slot = Some(po.get_out().ok_or("load without output")?);
            first.get_or_insert(i);
        }
        climb.push((blk, first.unwrap_or(0)));
        if p.is_some() && e.is_some() {
            break;
        }
        let bb = data.bblocks_ref().block(blk);
        if climb.len() >= 3 || bb.size_in() != 1 {
            break;
        }
        blk = bb.get_in(0);
        if blk == head {
            break;
        }
    }
    let (p, e) = (p.ok_or("no pointer load in head")?, e.ok_or("no end load in head")?);
    let top = climb.len() - 1;
    for (k, &(b, first)) in climb.iter().enumerate() {
        let ops = data.bb_ops(b);
        let from = if k == top { first } else { 0 };
        for &o in &ops[from..] {
            let code = op(data, o).ok_or("stale")?.code();
            if !(is_pure(code) || matches!(code, CPUI_LOAD | CPUI_CBRANCH | CPUI_BRANCH)) {
                return Err("side effect in head after the loads");
            }
        }
    }
    // The branch goes to the slow arm exactly when p >= e (unsigned).
    let cond = op(data, data.bb_op_tail(head).ok_or("no tail")?).ok_or("stale")?.get_in(1).ok_or("no cond")?;
    let (mut v, mut negated) = (cond, false);
    let slow_when_true = loop {
        let d = def(data, v).ok_or("cond not computed")?;
        match d.code() {
            CPUI_BOOL_NEGATE | CPUI_COPY => {
                negated ^= d.code() == CPUI_BOOL_NEGATE;
                v = d.get_in(0).ok_or("cond")?;
            }
            CPUI_INT_LESS if d.get_in(0) == Some(p) && d.get_in(1) == Some(e) => break negated,
            CPUI_INT_LESSEQUAL if d.get_in(0) == Some(e) && d.get_in(1) == Some(p) => break !negated,
            _ => return Err("branch is not p >= e"),
        }
    };
    if (h_true == slow) != slow_when_true {
        return Err("branch goes the wrong way");
    }

    // The fast arm.
    let fast_ops = data.bb_ops(fast);
    let mut fast_own = Vec::new();
    let mut st_ptr = None;
    let mut byte = None;
    for &o in &fast_ops {
        let po = op(data, o).ok_or("stale")?;
        match po.code() {
            CPUI_STORE => {
                let addr = po.get_in(1).ok_or("store")?;
                let val = po.get_in(2).ok_or("store")?;
                if addr == p && kind == Kind::Put && size(data, val) == Some(1) {
                    if byte.replace(val).is_some() {
                        return Err("two byte stores");
                    }
                } else if field_of(data, addr).is_some_and(|(b, k)| k == ptr_off && peel(data, b, &fast_own).0 == fp) {
                    let d = def(data, val).ok_or("pointer store of input")?;
                    let k1 = |i: i32| d.get_in(i).and_then(|k| constant(data, k)) == Some(1);
                    let steps = match d.code() {
                        CPUI_INT_ADD => (d.get_in(0) == Some(p) && k1(1)) || (d.get_in(1) == Some(p) && k1(0)),
                        CPUI_PTRADD => d.get_in(0) == Some(p) && k1(1) && k1(2),
                        _ => false,
                    };
                    if !steps || st_ptr.replace(o).is_some() {
                        return Err("pointer store is not p + 1");
                    }
                } else {
                    return Err("other store in fast arm");
                }
                fast_own.push(o);
            }
            CPUI_LOAD => {
                let out = po.get_out().ok_or("load")?;
                if kind == Kind::Get && po.get_in(1) == Some(p) && size(data, out) == Some(1) {
                    if byte.replace(out).is_some() {
                        return Err("two byte loads");
                    }
                    fast_own.push(o);
                } else {
                    return Err("other load in fast arm");
                }
            }
            CPUI_INDIRECT | CPUI_BRANCH | CPUI_RETURN => {}
            code if is_pure(code) => {}
            _ => return Err("side effect in fast arm"),
        }
    }
    if st_ptr.is_none() {
        return Err("no pointer store in fast arm");
    }
    let byte = byte.ok_or("no byte access in fast arm")?;
    // Every INDIRECT in the fast arm must be the effect of its own accesses.
    for &o in &fast_ops {
        let po = op(data, o).ok_or("stale")?;
        if po.code() == CPUI_INDIRECT {
            let iop = po.get_in(1).and_then(|i| constant_iop(data, i));
            if !iop.is_some_and(|i| fast_own.contains(&i)) {
                return Err("foreign indirect in fast arm");
            }
        }
    }
    let byte = match kind {
        Kind::Put => {
            let x = x.ok_or("x")?;
            if !in_byte_range(data, x) {
                return Err("value not provably a byte");
            }
            let lx = low_byte(data, x);
            if !same_low(data, low_byte(data, byte), lx, 0) {
                return Err("stored byte is not the call's value");
            }
            lx
        }
        Kind::Get => Low::Var(byte),
    };

    // The slow arm: nothing with side effects but the call.
    for o in data.bb_ops(slow) {
        if o == call {
            continue;
        }
        let po = op(data, o).ok_or("stale")?;
        match po.code() {
            CPUI_INDIRECT => {
                if po.get_in(1).and_then(|i| constant_iop(data, i)) != Some(call) {
                    return Err("foreign indirect in slow arm");
                }
            }
            CPUI_BRANCH | CPUI_CBRANCH | CPUI_RETURN => {}
            code if is_pure(code) => {}
            _ => return Err("side effect in slow arm"),
        }
    }
    let fast_touched = fast_ops
        .iter()
        .filter_map(|&o| {
            let po = op(data, o)?;
            let n = data.vbank().get(po.get_out()?)?;
            (po.code() == CPUI_INDIRECT).then(|| (n.get_addr().clone(), n.get_size()))
        })
        .collect();
    let mut ctx = Ctx { call, result: c.get_out(), byte, fast_own, fast_touched, path: vec![slow] };

    // Follow the slow arm past result tests the fast values all decide alike.
    let mut path = vec![slow];
    let mut cur = slow;
    let fb = data.bblocks_ref().block(fast);
    let join = (fb.size_out() == 1).then(|| fb.get_out(0));
    let slow_end = loop {
        let cb = data.bblocks_ref().block(cur);
        if cb.size_out() == 0 {
            break cur;
        }
        let next = if cb.size_out() == 1 {
            cb.get_out(0)
        } else {
            let (t, f) = taken(data, cur).ok_or("slow arm branch")?;
            let cond = op(data, data.bb_op_tail(cur).ok_or("tail")?).ok_or("stale")?.get_in(1).ok_or("cond")?;
            let r = ctx.result.ok_or("slow arm tests without a call result")?;
            let mut to = None;
            for k in ctx.fast_values() {
                let c = eval(data, cond, &[(r, k)], &path, 0).ok_or("slow arm test not decided by the result")?;
                let d = if c != 0 { t } else { f };
                if *to.get_or_insert(d) != d {
                    return Err("slow arm test depends on the byte");
                }
            }
            to.ok_or("no values")?
        };
        if Some(next) == join {
            break cur;
        }
        if path.len() >= 4 || data.bblocks_ref().block(next).size_in() != 1 || path.contains(&next) {
            return Err("slow arm does not reach the join");
        }
        for o in data.bb_ops(next) {
            let code = op(data, o).ok_or("stale")?.code();
            if !(is_pure(code) || matches!(code, CPUI_BRANCH | CPUI_CBRANCH | CPUI_RETURN)) {
                return Err("side effect on the slow path");
            }
        }
        path.push(next);
        cur = next;
    };

    ctx.path = path;
    match join {
        Some(j) => {
            let jb = data.bblocks_ref().block(j);
            let (fi, si) = (jb.get_in_index(fast), jb.get_in_index(slow_end));
            if fi < 0 || si < 0 {
                return Err("arms do not meet");
            }
            for o in data.bb_ops(j) {
                let po = op(data, o).ok_or("stale")?;
                if po.code() != CPUI_MULTIEQUAL {
                    continue;
                }
                let (a, b) = (po.get_in(fi).ok_or("phi")?, po.get_in(si).ok_or("phi")?);
                if !eqv(data, &ctx, a, b, 0) {
                    return Err("phi differs between the arms");
                }
            }
        }
        None => {
            if fb.size_out() != 0 || data.bblocks_ref().block(slow_end).size_out() != 0 {
                return Err("arms neither meet nor both return");
            }
            same_exit(data, &ctx, fast, slow_end)?;
        }
    }
    Ok(Fold { kind, call, head, fast })
}

/// Both arms end in a RETURN: the returned values and the globals written
/// before it must match.
fn same_exit(data: &Funcdata, ctx: &Ctx, fast: BlockId, slow: BlockId) -> Result<(), &'static str> {
    let ret = |b: BlockId| -> Option<OpId> {
        let t = data.bb_op_tail(b)?;
        (op(data, t)?.code() == CPUI_RETURN).then_some(t)
    };
    let (rf, rs) = (ret(fast).ok_or("fast arm ends without return")?, ret(slow).ok_or("slow arm ends without return")?);
    let (pf, ps) = (op(data, rf).ok_or("stale")?, op(data, rs).ok_or("stale")?);
    if pf.num_input() != ps.num_input() {
        return Err("returns differ in arity");
    }
    for i in 1..pf.num_input() {
        if !eqv(data, ctx, pf.get_in(i).ok_or("ret")?, ps.get_in(i).ok_or("ret")?, 0) {
            return Err("returned values differ");
        }
    }
    // Writes to persistent storage (globals the function leaves behind).
    let persist = |b: BlockId| -> Vec<(VarnodeId, OpId)> {
        data.bb_ops(b)
            .into_iter()
            .filter_map(|o| {
                let out = op(data, o)?.get_out()?;
                let n = data.vbank().get(out)?;
                (n.is_persist() && op(data, o)?.code() == CPUI_COPY).then_some((out, o))
            })
            .collect()
    };
    let (wf, ws) = (persist(fast), persist(slow));
    if wf.len() != ws.len() {
        return Err("global writes differ in number");
    }
    for (vf, of) in &wf {
        let nf = data.vbank().get(*vf).ok_or("stale")?;
        let Some((_, os)) = ws.iter().find(|(vs, _)| {
            data.vbank().get(*vs).is_some_and(|ns| ns.get_addr() == nf.get_addr() && ns.get_size() == nf.get_size())
        }) else {
            return Err("global written on one arm only");
        };
        let a = op(data, *of).and_then(|p| p.get_in(0)).ok_or("copy")?;
        let b = op(data, *os).and_then(|p| p.get_in(0)).ok_or("copy")?;
        if !eqv(data, ctx, a, b, 0) {
            return Err("global written with different values");
        }
    }
    Ok(())
}

/// Does `a` (as the fast arm leaves it) equal `b` (as the slow arm leaves it)?
fn eqv(data: &Funcdata, ctx: &Ctx, a: VarnodeId, b: VarnodeId, depth: u32) -> bool {
    if a == b {
        return true;
    }
    if depth > 8 {
        return false;
    }
    if let (Some(x), Some(y)) = (constant(data, a), constant(data, b)) {
        return x == y && size(data, a) == size(data, b);
    }
    // The memory state after the fast arm's accesses against the state after
    // the call: both are what the macro leaves behind.
    let (pa, na) = peel(data, a, &ctx.fast_own);
    let (pb, nb) = peel(data, b, &[ctx.call]);
    if na > 0 && nb > 0 && pa == pb {
        return true;
    }
    // Storage the fast arm's accesses leave alone but the call may change:
    // the call's effect is the macro's, so the slow arm's later value is the
    // one the fast arm kept.
    if na == 0 && nb > 0 && pa == pb {
        let untouched = data.vbank().get(a).is_some_and(|n| {
            !ctx.fast_touched.iter().any(|(addr, sz)| addr == n.get_addr() && *sz == n.get_size())
        });
        return untouched;
    }
    if na > 0 || nb > 0 {
        return false;
    }
    // A constant against a value the slow arm computes from the result alone:
    // equal when it evaluates to that constant for every fast result.
    if let (Some(k), Some(r)) = (copied_constant(data, a), ctx.result) {
        let w = size(data, a).unwrap_or(8);
        let m = if w >= 8 { u64::MAX } else { (1u64 << (8 * w)) - 1 };
        return size(data, a) == size(data, b)
            && ctx.fast_values().into_iter().all(|x| eval(data, b, &[(r, x)], &ctx.path, 0) == Some(k & m));
    }
    // The result: the call's output against the byte the fast arm yields.
    if Some(b) == ctx.result && is_fast_result(data, ctx, a) {
        return true;
    }
    let (Some(da), Some(db)) = (def(data, a), def(data, b)) else { return false };
    if da.code() != db.code() || !is_pure(da.code()) || da.num_input() != db.num_input() {
        return false;
    }
    if size(data, a) != size(data, b) {
        return false;
    }
    if da.code() == CPUI_SUBPIECE
        && db.get_in(0) == ctx.result
        && da.get_in(1).and_then(|k| constant(data, k)) == Some(0)
        && db.get_in(1).and_then(|k| constant(data, k)) == Some(0)
        && size(data, a) == Some(1)
        && da.get_in(0).is_some_and(|x| same_low(data, low_byte(data, x), ctx.byte, 0))
    {
        return true;
    }
    let n = da.num_input();
    let pairwise = |swap: bool| {
        (0..n).all(|i| {
            let j = if swap { n - 1 - i } else { i };
            match (da.get_in(i), db.get_in(j)) {
                (Some(x), Some(y)) => eqv(data, ctx, x, y, depth + 1),
                _ => false,
            }
        })
    };
    pairwise(false) || (n == 2 && is_commutative(da.code()) && pairwise(true))
}

fn is_commutative(code: OpCode) -> bool {
    matches!(
        code,
        CPUI_INT_ADD
            | CPUI_INT_MULT
            | CPUI_INT_AND
            | CPUI_INT_OR
            | CPUI_INT_XOR
            | CPUI_INT_EQUAL
            | CPUI_INT_NOTEQUAL
            | CPUI_BOOL_AND
            | CPUI_BOOL_OR
            | CPUI_BOOL_XOR
    )
}

/// `a` is the value the fast arm yields: the byte, zero-extended.
fn is_fast_result(data: &Funcdata, ctx: &Ctx, a: VarnodeId) -> bool {
    let r = ctx.result.and_then(|r| size(data, r));
    if size(data, a) != r {
        return false;
    }
    match (ctx.byte, constant(data, a)) {
        (Low::Const(k), Some(x)) => return x == k,
        (_, Some(_)) => return false,
        _ => {}
    }
    let Some(d) = def(data, a) else { return false };
    d.code() == CPUI_INT_ZEXT
        && d.get_in(0).is_some_and(|x| size(data, x) == Some(1) && same_low(data, low_byte(data, x), ctx.byte, 0))
}

fn rewrite(data: &mut Funcdata, f: &Fold) -> kuna_base::error::KunaResult<()> {
    use kuna_base::error::KunaError;
    let to_fast = data.bblocks_ref().block(f.head).get_out_index(f.fast);
    if to_fast < 0 {
        return Err(KunaError::lowlevel("stdiomacro: missing fast edge"));
    }
    let fp = op(data, f.call).and_then(|p| p.get_in(1)).ok_or_else(|| KunaError::lowlevel("stdiomacro: stale call"))?;
    let id = match (f.kind, stream_name(data, fp)) {
        (Kind::Put, Some("stdout")) => BUILTIN_PUTCHAR_UNLOCKED,
        (Kind::Put, _) => BUILTIN_PUTC_UNLOCKED,
        (Kind::Get, Some("stdin")) => BUILTIN_GETCHAR_UNLOCKED,
        (Kind::Get, _) => BUILTIN_GETC_UNLOCKED,
    };
    data.delete_call_specs(f.call);
    data.op_set_opcode_code(f.call, CPUI_CALLOTHER);
    let idv = data.new_constant(4, id as uintb);
    data.op_set_input(f.call, idv, 0)?;
    match id {
        BUILTIN_PUTCHAR_UNLOCKED | BUILTIN_GETCHAR_UNLOCKED => data.op_remove_input(f.call, 1),
        BUILTIN_PUTC_UNLOCKED => data.op_swap_input(f.call, 1, 2),
        _ => {}
    }
    data.remove_branch(f.head, to_fast)?;
    data.remove_unreachable_blocks(false, true)?;
    Ok(())
}

/// `"stdout"` or `"stdin"` when `fp` is that glibc global's value.
fn stream_name(data: &Funcdata, fp: VarnodeId) -> Option<&'static str> {
    let mut v = fp;
    for _ in 0..4 {
        let n = data.vbank().get(v)?;
        if n.is_constant() || n.get_space().get_name() != "ram" {
            let d = def(data, v)?;
            v = match d.code() {
                CPUI_COPY => d.get_in(0)?,
                // A LOAD of the global itself, before heritage promoted it.
                CPUI_LOAD => {
                    let a = d.get_in(1)?;
                    let k = constant(data, a)?;
                    let ram = data.get_arch().manage().get_default_data_space()?;
                    let addr = kuna_base::address::Address::new(std::rc::Rc::clone(ram), k);
                    return ["stdout", "stdin"].into_iter().find(|s| data.get_arch().global_named_at(&addr, s));
                }
                _ => return None,
            };
            continue;
        }
        let addr = n.get_addr();
        return ["stdout", "stdin"].into_iter().find(|s| data.get_arch().global_named_at(addr, s));
    }
    None
}

/// The builtin a CALLOTHER names, when it is one this pass places.
fn builtin(data: &Funcdata, op_id: OpId) -> Option<u32> {
    let p = op(data, op_id)?;
    if p.code() != CPUI_CALLOTHER {
        return None;
    }
    let id = constant(data, p.get_in(0)?)? as u32;
    [BUILTIN_PUTC_UNLOCKED, BUILTIN_PUTCHAR_UNLOCKED, BUILTIN_GETC_UNLOCKED, BUILTIN_GETCHAR_UNLOCKED]
        .contains(&id)
        .then_some(id)
}

/// The type of an operand of the stdio builtins: `int` for the character and
/// `FILE *` for the stream, when the program's types name `FILE`.
pub(crate) fn input_type(data: &Funcdata, op_id: OpId, slot: i32) -> Option<Rc<Datatype>> {
    let id = builtin(data, op_id)?;
    let types = data.get_arch().types()?;
    let width = size(data, op(data, op_id)?.get_in(slot)?)?;
    let stream_slot = match id {
        BUILTIN_PUTC_UNLOCKED => 2,
        BUILTIN_GETC_UNLOCKED => 1,
        _ => 0,
    };
    if slot == stream_slot {
        let file = types.find_by_name("FILE").ok().flatten()?;
        let word = data.get_arch().manage().get_default_data_space().map(|s| s.get_word_size()).unwrap_or(1);
        return types.get_type_pointer(width, file, word).ok();
    }
    (slot == 1 && width == 4).then(|| types.get_base(4, type_metatype::TYPE_INT).ok()).flatten()
}

/// The type of the stdio builtins' result: `int`.
pub(crate) fn output_type(data: &Funcdata, op_id: OpId) -> Option<Rc<Datatype>> {
    builtin(data, op_id)?;
    let width = size(data, op(data, op_id)?.get_out()?)?;
    data.get_arch().types()?.get_base(width, type_metatype::TYPE_INT).ok()
}
