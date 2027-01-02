//! **Outline report**: find the out-of-line twin of an inlined body.
//!
//! `--option outline report` lists, in each function's header, the regions
//! whose raw p-code repeats the whole body of another function in the image:
//! the inlined copies of a helper the compiler also kept out of line. Nothing
//! is excised.
//!
//! ```text
//! WARNING: outline report: 0x1265-0x1287 repeats clamp_mix at 0x1210:
//!          116 ops, 96.5% agreement, 1 interleaved instruction, saves 115 ops
//! ```
//!
//! # The match
//!
//! Every function in the symbol table is walked once per image from its entry
//! (direct branches and fall-through past calls that return; other entries,
//! returns and indirect jumps end a path) and each instruction is lifted with
//! the raw SLEIGH translator. A function is a **twin** when the walk saw all of
//! it (no indirect jump, no decode failure), it has exactly one returning
//! instruction, and its body without that return and without stack-frame
//! instructions (a register `push` or `pop`, `sub rsp`) is at least `min_ops`
//! p-code ops long.
//!
//! A region of function A matches twin B when B's instructions appear in A, in
//! order, each with the same op shape (opcodes, operand spaces and sizes),
//! allowing at most [`MAX_GAP`] unrelated instructions, none of them a call,
//! between two of them: the scheduler interleaves the caller's own loads and
//! moves with an inlined body. The operands then decide:
//!
//! * registers and temporaries are compared as **values**, not names. Each
//!   write starts a new value, and a value of B must map to one value of A
//!   throughout (a bijection), so the match is register-neutral and a register
//!   reused for a second purpose is two values;
//! * the address of the next instruction (the return address a call pushes, a
//!   `cmov` skip) is relative on both sides;
//! * a stack displacement may differ, because an inlined copy addresses the
//!   caller's frame; any other constant must be equal, and a direct call or a
//!   jump to another function (a tail call) must reach the same callee, or the
//!   region is other code whatever its agreement (source-level copies differ
//!   in a field offset, a string or a callee);
//! * a branch must land on the instruction matching the one B branches to (or
//!   leave the region where B leaves its body);
//! * commutative operands may be swapped.
//!
//! Agreement is the share of agreeing operands, where every operand of an
//! interleaved instruction counts as a disagreement (frame instructions
//! excepted). A region below `min_agreement` percent is dropped. So is a region
//! where an interleaved instruction rewrites a value B goes on to read (a
//! register copy excepted), sets an argument of a matched call (see
//! [`sets_argument`]) or branches into the region ([`adds_branch`]): a function
//! written like B that computes, passes or tests something else, not a copy. A region that matches all of A's own instructions (a duplicate of B)
//! or that shares an address with B is dropped too. Overlapping regions keep
//! the one with most ops.
//!
//! The index is built once per image and keyed by the set of function entries,
//! so `decompile-all --jobs N` and a serial run report the same candidates.

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::{PcodeEmit, Translate};

use crate::architecture::Architecture;
use crate::fspec::ProtoModel;
use crate::funcdata::Funcdata;

/// Default floor on a twin's op count.
pub const DEFAULT_MIN_OPS: usize = 40;
/// Default operand agreement floor, in percent.
pub const DEFAULT_MIN_AGREEMENT: u32 = 85;
/// Most unrelated instructions allowed between two matched ones.
pub const MAX_GAP: usize = 4;
/// A function walk that reaches more instructions than this is skipped.
const MAX_BODY_INSTRUCTIONS: usize = 8192;
/// A twin longer than this (in instructions) is not indexed.
const MAX_TWIN_INSTRUCTIONS: usize = 512;

/// The thresholds of one `outline report` run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TwinParams {
    /// Least p-code ops a twin body must hold.
    pub min_ops: usize,
    /// Least operand agreement, in percent.
    pub min_agreement: u32,
}

impl Default for TwinParams {
    fn default() -> Self {
        TwinParams { min_ops: DEFAULT_MIN_OPS, min_agreement: DEFAULT_MIN_AGREEMENT }
    }
}

/// One raw p-code op.
#[derive(Clone)]
pub(super) struct Op {
    pub(super) opc: OpCode,
    pub(super) out: Option<VarnodeData>,
    pub(super) ins: Vec<VarnodeData>,
}

/// One lifted instruction.
pub(super) struct Inst {
    pub(super) addr: u64,
    len: u64,
    pub(super) ops: Vec<Op>,
    shape: u64,
    /// Control reaches the next instruction.
    pub(super) falls: bool,
}

impl Inst {
    pub(super) fn next(&self) -> u64 {
        self.addr.wrapping_add(self.len)
    }
    pub(super) fn returns(&self) -> bool {
        self.ops.iter().any(|o| o.opc == OpCode::CPUI_RETURN)
    }
    pub(super) fn calls(&self) -> bool {
        self.ops.iter().any(|o| matches!(o.opc, OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
    }
    fn operands(&self) -> u64 {
        self.ops.iter().map(|o| o.ins.len() as u64 + u64::from(o.out.is_some())).sum()
    }
}

#[derive(Default)]
struct Collect(Vec<Op>);

impl PcodeEmit for Collect {
    fn dump(&mut self, _addr: &Address, opc: OpCode, out: Option<&VarnodeData>, vars: &[VarnodeData]) {
        self.0.push(Op { opc, out: out.cloned(), ins: vars.to_vec() });
    }
}

/// The spaces the match needs to tell apart.
pub(super) struct Spaces {
    pub(super) code: Rc<AddrSpace>,
    reg: Option<i32>,
    sp: Option<(i32, u64)>,
    /// The register space and the default prototype model, which say whether a
    /// register can carry a call argument.
    params: Option<(Rc<AddrSpace>, Rc<ProtoModel>)>,
}

impl Spaces {
    fn of(arch: &Architecture) -> Option<Spaces> {
        let manage = arch.manage();
        let code = manage.get_default_code_space()?.clone();
        let reg_space = manage.get_space_by_name("register").cloned();
        let reg = reg_space.as_ref().map(|s| s.get_index());
        let sp = manage
            .get_stack_space()
            .and_then(|s| s.get_spacebase(0).ok())
            .and_then(|b| b.space.map(|s| (s.get_index(), b.offset)));
        let params = reg_space.zip(arch.default_fp().cloned());
        Some(Spaces { code, reg, sp, params })
    }

    /// Can the register at `offset` carry an argument of a call?
    fn is_param(&self, offset: u64, size: u32) -> bool {
        self.params
            .as_ref()
            .is_some_and(|(s, m)| m.possible_input_param(&Address::new(s.clone(), offset), size as i32))
    }

    /// Does `inst` end its path (a jump or a return that never falls through)?
    fn ends(&self, inst: &Inst) -> bool {
        let skips =
            inst.ops.iter().any(|o| o.opc == OpCode::CPUI_CBRANCH && o.ins.first().is_some_and(|v| self.class(v) == 0));
        !skips
            && inst.ops.last().is_some_and(|o| match o.opc {
                OpCode::CPUI_BRANCH => o.ins.first().is_some_and(|v| self.class(v) != 0),
                OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN => true,
                _ => false,
            })
    }

    /// The addresses control reaches after `inst`: its direct branch targets,
    /// and the next instruction unless it ends its path.
    pub(super) fn successors(&self, inst: &Inst) -> Vec<u64> {
        let mut out: Vec<u64> = inst
            .ops
            .iter()
            .filter(|o| matches!(o.opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH))
            .filter_map(|o| o.ins.first().filter(|v| self.is_code(v)).map(|v| v.offset))
            .collect();
        if inst.falls {
            out.push(inst.next());
        }
        out
    }

    /// A push that is not a stack-frame instruction: a call argument.
    fn is_push(&self, inst: &Inst) -> bool {
        let lowers_sp = inst
            .ops
            .iter()
            .any(|o| o.opc == OpCode::CPUI_INT_SUB && o.out.as_ref().is_some_and(|v| self.is_sp(v)));
        lowers_sp && inst.ops.iter().any(|o| o.opc == OpCode::CPUI_STORE) && !self.is_frame(inst)
    }

    /// 0 constant, 1 temporary, 2 register, 3 other processor space, 4 other.
    pub(super) fn class(&self, v: &VarnodeData) -> u8 {
        let Some(sp) = v.space.as_ref() else { return 4 };
        match sp.get_type() {
            spacetype::IPTR_CONSTANT => 0,
            spacetype::IPTR_INTERNAL => 1,
            _ if Some(sp.get_index()) == self.reg => 2,
            spacetype::IPTR_PROCESSOR => 3,
            _ => 4,
        }
    }

    /// A storage location compared as a value (a register or a temporary).
    fn storage(&self, v: &VarnodeData) -> Option<(i32, u64)> {
        matches!(self.class(v), 1 | 2).then(|| (v.space.as_ref().map_or(-1, |s| s.get_index()), v.offset))
    }

    pub(super) fn is_code(&self, v: &VarnodeData) -> bool {
        v.space.as_ref().is_some_and(|s| s.get_index() == self.code.get_index())
    }

    pub(super) fn is_sp(&self, v: &VarnodeData) -> bool {
        self.sp.is_some_and(|sp| self.storage(v) == Some(sp))
    }

    /// The op-shape hash of an instruction: opcodes, operand classes and sizes.
    fn shape(&self, ops: &[Op]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |x: u64| {
            h ^= x;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        };
        for op in ops {
            mix(op.opc as u64 + 1);
            match &op.out {
                Some(v) => mix(0x100 | (u64::from(self.class(v)) << 32) | u64::from(v.size)),
                None => mix(0xff),
            }
            for v in &op.ins {
                mix((u64::from(self.class(v)) << 32) | u64::from(v.size));
            }
        }
        h
    }

    /// A stack-frame instruction: it moves the stack pointer by a constant and
    /// otherwise only pushes or pops registers (or sets flags from the stack
    /// pointer, as `sub rsp,0x18` does). A pushed constant is a call argument.
    pub(super) fn is_frame(&self, inst: &Inst) -> bool {
        let mut moves_sp = false;
        let mut from_sp: Vec<(i32, u64)> = Vec::new();
        let mut loaded: Vec<(i32, u64)> = Vec::new();
        let mut tainted: Vec<(i32, u64)> = Vec::new();
        let mut consts: Vec<(i32, u64)> = Vec::new();
        let sp_like = |v: &VarnodeData, from_sp: &[(i32, u64)]| {
            self.is_sp(v) || self.storage(v).is_some_and(|k| from_sp.contains(&k))
        };
        let constant = |v: &VarnodeData, consts: &[(i32, u64)]| {
            self.class(v) == 0 || self.storage(v).is_some_and(|k| consts.contains(&k))
        };
        for op in &inst.ops {
            match op.opc {
                OpCode::CPUI_STORE => {
                    if !op.ins.get(1).is_some_and(|a| sp_like(a, &from_sp))
                        || op.ins.get(2).is_some_and(|v| constant(v, &consts))
                    {
                        return false;
                    }
                    continue;
                }
                OpCode::CPUI_LOAD => {
                    let (Some(out), Some(a)) = (op.out.as_ref(), op.ins.get(1)) else { return false };
                    if !sp_like(a, &from_sp) || self.class(out) != 1 {
                        return false;
                    }
                    loaded.extend(self.storage(out));
                    continue;
                }
                _ => {}
            }
            let Some(out) = op.out.as_ref() else { return false };
            let reads_reg = op.ins.iter().any(|v| {
                (self.class(v) == 2 && !self.is_sp(v))
                    || self.storage(v).is_some_and(|k| tainted.contains(&k))
            });
            if self.is_sp(out) {
                let step = matches!(op.opc, OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB)
                    && op.ins.first().is_some_and(|v| sp_like(v, &from_sp))
                    && op.ins.get(1).is_some_and(|v| self.class(v) == 0);
                if !step {
                    return false;
                }
                moves_sp = true;
            } else if self.class(out) == 1 {
                let key = self.storage(out).unwrap_or((-1, 0));
                if reads_reg {
                    tainted.push(key);
                } else if op.ins.iter().any(|v| sp_like(v, &from_sp)) {
                    from_sp.push(key);
                } else if op.opc == OpCode::CPUI_COPY && op.ins.first().is_some_and(|v| constant(v, &consts)) {
                    consts.push(key);
                }
            } else if self.class(out) == 2 {
                let pop = op.opc == OpCode::CPUI_COPY
                    && op.ins.first().and_then(|v| self.storage(v)).is_some_and(|k| loaded.contains(&k));
                if !pop && reads_reg {
                    return false;
                }
            } else {
                return false;
            }
        }
        moves_sp
    }
}

/// Lift the body of the function entered at `entry`: every instruction reached
/// by direct branches and fall-through, in address order. `complete` is false
/// when an indirect jump or a decode failure hid part of it; `None` when the
/// entry does not decode or the body is too large.
fn walk<T: Translate + ?Sized>(
    tr: &T,
    sp: &Spaces,
    entry: u64,
    entries: &BTreeSet<u64>,
    no_return: &dyn Fn(u64) -> bool,
) -> Option<(Vec<Inst>, bool)> {
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    let mut out: Vec<Inst> = Vec::new();
    let mut todo = vec![entry];
    let mut complete = true;
    while let Some(at) = todo.pop() {
        if (at != entry && entries.contains(&at)) || !seen.insert(at) {
            continue;
        }
        if seen.len() > MAX_BODY_INSTRUCTIONS {
            return None;
        }
        let mut emit = Collect::default();
        let len = match tr.one_instruction(&mut emit, &Address::new(sp.code.clone(), at)) {
            Ok(n) if n > 0 => n as u64,
            _ if at == entry => return None,
            _ => {
                complete = false;
                continue;
            }
        };
        let ops = emit.0;
        let skips = ops.iter().any(|o| {
            o.opc == OpCode::CPUI_CBRANCH && o.ins.first().is_some_and(|v| sp.class(v) == 0)
        });
        let mut falls = true;
        for op in &ops {
            match op.opc {
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                    if let Some(dest) = op.ins.first().filter(|v| sp.is_code(v)) {
                        todo.push(dest.offset);
                    }
                }
                OpCode::CPUI_BRANCHIND => complete = false,
                OpCode::CPUI_CALL => {
                    if op.ins.first().is_some_and(|v| sp.is_code(v) && no_return(v.offset)) && !skips {
                        falls = false;
                    }
                }
                _ => {}
            }
        }
        if let Some(last) = ops.last() {
            let ends = match last.opc {
                OpCode::CPUI_BRANCH => last.ins.first().is_some_and(|v| sp.class(v) != 0),
                OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN => true,
                _ => false,
            };
            if ends && !skips {
                falls = false;
            }
        }
        if falls {
            todo.push(at.wrapping_add(len));
        }
        let shape = sp.shape(&ops);
        out.push(Inst { addr: at, len, ops, shape, falls });
    }
    out.sort_by_key(|i| i.addr);
    Some((out, complete))
}

/// A twin in the index: its entry and the op shapes of its matched body.
struct Twin {
    entry: u64,
    shapes: Vec<u64>,
}

/// The image-wide twin index, built once and keyed by the entry set.
pub struct TwinIndex {
    params: TwinParams,
    stamp: Cell<usize>,
    entries: Rc<BTreeSet<u64>>,
    twins: Vec<Twin>,
    by_first: HashMap<u64, Vec<usize>>,
}

impl TwinIndex {
    /// Every function entry of the image.
    pub(super) fn entries(&self) -> &BTreeSet<u64> {
        &self.entries
    }
}

/// One walked function, split for matching.
pub(super) struct Body {
    pub(super) entry: u64,
    pub(super) insts: Vec<Inst>,
    pub(super) complete: bool,
}

impl Body {
    /// Instructions that carry ops.
    fn seq(&self) -> Vec<&Inst> {
        self.insts.iter().filter(|i| !i.ops.is_empty()).collect()
    }

    /// The matched body of a twin: no return, no frame instructions.
    pub(super) fn core<'a>(&'a self, sp: &Spaces) -> Vec<&'a Inst> {
        self.seq().into_iter().filter(|i| !i.returns() && !sp.is_frame(i)).collect()
    }

    fn eligible(&self, sp: &Spaces, params: &TwinParams) -> bool {
        if !self.complete || self.insts.iter().filter(|i| i.returns()).count() != 1 {
            return false;
        }
        let core = self.core(sp);
        let ops: usize = core.iter().map(|i| i.ops.len()).sum();
        core.len() >= 2 && core.len() <= MAX_TWIN_INSTRUCTIONS && ops >= params.min_ops
    }
}

pub(super) fn walk_body(arch: &Architecture, sp: &Spaces, entry: u64, entries: &BTreeSet<u64>) -> Option<Body> {
    let code = sp.code.clone();
    let no_return = |off: u64| arch.symboltab.function_is_no_return_across_scopes(&Address::new(code.clone(), off));
    walk(arch.translate(), sp, entry, entries, &no_return).map(|(insts, complete)| Body { entry, insts, complete })
}

fn build_index(
    arch: &Architecture,
    sp: &Spaces,
    stamp: usize,
    entries: Rc<BTreeSet<u64>>,
    params: TwinParams,
) -> TwinIndex {
    let mut twins = Vec::new();
    let mut by_first: HashMap<u64, Vec<usize>> = HashMap::new();
    for &entry in entries.iter() {
        let Some(body) = walk_body(arch, sp, entry, &entries) else { continue };
        if !body.eligible(sp, &params) {
            continue;
        }
        let shapes: Vec<u64> = body.core(sp).iter().map(|i| i.shape).collect();
        by_first.entry(shapes[0]).or_default().push(twins.len());
        twins.push(Twin { entry, shapes });
    }
    TwinIndex { params, stamp: Cell::new(stamp), entries, twins, by_first }
}

/// A value: storage, and which write of it.
type Value = (i32, u64, u32);

/// The running state of one alignment.
#[derive(Clone, Default)]
struct State {
    bver: HashMap<(i32, u64), u32>,
    aver: HashMap<(i32, u64), u32>,
    next: u32,
    fwd: HashMap<Value, Value>,
    rev: HashMap<Value, Value>,
    agree: u64,
    total: u64,
    /// Branch targets to check once the alignment is known: (B's, A's).
    branches: Vec<(u64, u64)>,
    /// A call reached another callee, a constant other than a stack
    /// displacement differed, or an interleaved instruction changed a value B
    /// still reads: the region is other code, whatever its agreement.
    fatal: bool,
    /// Values wider than a byte that interleaved instructions of A wrote since
    /// the last instruction that ends a path, with the value a register copy
    /// repeats.
    overwritten: HashMap<Value, Value>,
}

pub(super) fn is_commutative(opc: OpCode) -> bool {
    matches!(
        opc,
        OpCode::CPUI_INT_ADD
            | OpCode::CPUI_INT_MULT
            | OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_OR
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_EQUAL
            | OpCode::CPUI_INT_NOTEQUAL
            | OpCode::CPUI_INT_CARRY
            | OpCode::CPUI_INT_SCARRY
            | OpCode::CPUI_BOOL_AND
            | OpCode::CPUI_BOOL_OR
            | OpCode::CPUI_BOOL_XOR
            | OpCode::CPUI_FLOAT_ADD
            | OpCode::CPUI_FLOAT_MULT
            | OpCode::CPUI_FLOAT_EQUAL
            | OpCode::CPUI_FLOAT_NOTEQUAL
    )
}

impl State {
    fn read_b(&self, k: (i32, u64)) -> Value {
        (k.0, k.1, self.bver.get(&k).copied().unwrap_or(0))
    }
    fn read_a(&self, k: (i32, u64)) -> Value {
        (k.0, k.1, self.aver.get(&k).copied().unwrap_or(0))
    }
    fn write(&mut self, side_b: bool, k: (i32, u64)) -> Value {
        self.next += 1;
        let v = self.next;
        if side_b {
            self.bver.insert(k, v);
        } else {
            self.aver.insert(k, v);
        }
        (k.0, k.1, v)
    }

    /// Does B's value `vb` stand for A's `va`, given the bindings so far and
    /// the ones `extra` proposes?
    fn binds(&self, vb: Value, va: Value, extra: &[(Value, Value)]) -> Option<bool> {
        let fwd = self.fwd.get(&vb).copied().or_else(|| extra.iter().find(|e| e.0 == vb).map(|e| e.1));
        match fwd {
            Some(x) => Some(x == va),
            None => {
                let taken = self.rev.contains_key(&va) || extra.iter().any(|e| e.1 == va);
                if taken { Some(false) } else { None }
            }
        }
    }

    /// Score the inputs of an op pair in the given order; returns the agreeing
    /// count and the bindings it would add.
    #[allow(clippy::too_many_arguments)]
    fn score_inputs(
        &self,
        sp: &Spaces,
        b: &Inst,
        bop: &Op,
        a: &Inst,
        aop: &Op,
        order: &[usize],
        stack_disp: bool,
        branches: &mut Vec<(u64, u64)>,
    ) -> (u64, Vec<(Value, Value)>, bool) {
        let mut agree = 0;
        let mut fatal = false;
        let mut extra: Vec<(Value, Value)> = Vec::new();
        for (slot, &ai) in order.iter().enumerate() {
            let (bv, av) = (&bop.ins[slot], &aop.ins[ai]);
            let flow = slot == 0
                && matches!(bop.opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_CALL);
            let ok = if flow && sp.is_code(bv) && sp.is_code(av) {
                if bv.offset == b.next() || av.offset == a.next() {
                    bv.offset == b.next() && av.offset == a.next()
                } else if bop.opc == OpCode::CPUI_CALL {
                    fatal |= bv.offset != av.offset;
                    bv.offset == av.offset
                } else {
                    branches.push((bv.offset, av.offset));
                    true
                }
            } else {
                match (sp.storage(bv), sp.storage(av)) {
                    (Some(kb), Some(ka)) => {
                        let (vb, va) = (self.read_b(kb), self.read_a(ka));
                        match self.binds(vb, va, &extra) {
                            Some(ok) => {
                                // B reads a value it shares with A, but A reads
                                // one its own instruction wrote over it.
                                fatal |= !ok
                                    && matches!(
                                        (self.overwritten.get(&va), self.fwd.get(&vb)),
                                        (Some(src), Some(bound)) if src != bound
                                    );
                                ok
                            }
                            None => {
                                extra.push((vb, va));
                                true
                            }
                        }
                    }
                    (None, None) => {
                        let same = (bv.offset == av.offset && bv.size == av.size)
                            || (bv.offset == b.next() && av.offset == a.next());
                        // An inlined copy addresses its own frame, so only a
                        // stack displacement may differ.
                        fatal |= !same && !stack_disp;
                        same
                    }
                    _ => false,
                }
            };
            agree += u64::from(ok);
        }
        (agree, extra, fatal)
    }

    /// Fold one aligned instruction pair into the state.
    fn pair(&mut self, sp: &Spaces, b: &Inst, a: &Inst) {
        // Temporaries of each instruction computed from the stack pointer.
        let mut framed_b: Vec<(i32, u64)> = Vec::new();
        let mut framed_a: Vec<(i32, u64)> = Vec::new();
        let frame = |op: &Op, framed: &mut Vec<(i32, u64)>| -> bool {
            let from_sp =
                op.ins.iter().any(|v| sp.is_sp(v) || sp.storage(v).is_some_and(|k| framed.contains(&k)));
            let arith = matches!(
                op.opc,
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB
            );
            if from_sp && (arith || op.opc == OpCode::CPUI_COPY) {
                if let Some(k) = op.out.as_ref().filter(|o| sp.class(o) == 1).and_then(|o| sp.storage(o)) {
                    framed.push(k);
                }
            }
            from_sp && arith
        };
        for (bop, aop) in b.ops.iter().zip(&a.ops) {
            let n = bop.ins.len();
            let disp_b = frame(bop, &mut framed_b);
            let disp_a = frame(aop, &mut framed_a);
            if bop.opc != aop.opc || n != aop.ins.len() {
                self.total += n as u64 + u64::from(bop.out.is_some());
                continue;
            }
            // A pointer argument may become the caller's frame once inlined.
            let disp = disp_b || disp_a;
            let straight: Vec<usize> = (0..n).collect();
            let mut br = Vec::new();
            let (mut agree, mut extra, mut fatal) =
                self.score_inputs(sp, b, bop, a, aop, &straight, disp, &mut br);
            if n == 2 && agree < 2 && is_commutative(bop.opc) && sp.class(&bop.ins[0]) == sp.class(&aop.ins[1])
                && sp.class(&bop.ins[1]) == sp.class(&aop.ins[0])
            {
                let mut br2 = Vec::new();
                let (agree2, extra2, fatal2) = self.score_inputs(sp, b, bop, a, aop, &[1, 0], disp, &mut br2);
                if agree2 > agree {
                    agree = agree2;
                    extra = extra2;
                    br = br2;
                    fatal = fatal2;
                }
            }
            self.fatal |= fatal;
            for (vb, va) in extra {
                self.fwd.insert(vb, va);
                self.rev.insert(va, vb);
            }
            self.branches.extend(br);
            self.agree += agree;
            self.total += n as u64;
            if let (Some(bo), Some(ao)) = (bop.out.as_ref(), aop.out.as_ref()) {
                self.total += 1;
                match (sp.storage(bo), sp.storage(ao)) {
                    (Some(kb), Some(ka)) => {
                        let vb = self.write(true, kb);
                        let va = self.write(false, ka);
                        self.fwd.insert(vb, va);
                        self.rev.insert(va, vb);
                        self.agree += 1;
                    }
                    (None, None) => self.agree += u64::from(bo.offset == ao.offset && bo.size == ao.size),
                    _ => {}
                }
            }
        }
        if sp.ends(a) {
            self.overwritten.clear();
        }
    }

    /// Fold an instruction of A that matches nothing in B.
    fn foreign(&mut self, sp: &Spaces, a: &Inst, penalize: bool) {
        if penalize {
            self.total += a.operands();
        }
        for op in &a.ops {
            let Some(out) = op.out.as_ref() else { continue };
            if let Some(k) = sp.storage(out) {
                // A register copy repeats its source's value.
                let src = op.ins.first().and_then(|v| sp.storage(v)).filter(|_| op.opc == OpCode::CPUI_COPY);
                let src = src.map(|s| self.read_a(s)).map(|v| self.overwritten.get(&v).copied().unwrap_or(v));
                let v = self.write(false, k);
                // Not a 1-byte write: SLEIGH re-reads a flag to keep it through
                // a shift by a constant, so a flag the caller set is read there.
                if out.size > 1 {
                    self.overwritten.insert(v, src.unwrap_or(v));
                }
            }
        }
        if sp.ends(a) {
            self.overwritten.clear();
        }
    }
}

/// One reported candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// Start of the region in the reporting function.
    pub start: u64,
    /// First address past the region's last matched instruction.
    pub end: u64,
    /// The twin's entry.
    pub twin: u64,
    /// P-code ops of the twin body.
    pub ops: usize,
    /// Operand agreement, in tenths of a percent.
    pub agreement: u32,
    /// Unrelated instructions inside the region.
    pub interleaved: usize,
}

/// A candidate and the address of the instruction that matches each of the
/// twin's.
pub(super) struct Found {
    pub(super) cand: Candidate,
    pub(super) at: Vec<u64>,
}

/// Align twin `b` against `a` from position `i0`, or `None` when its shapes do
/// not appear in order there.
fn align(sp: &Spaces, a: &[&Inst], i0: usize, b: &[&Inst]) -> Option<(Vec<usize>, State)> {
    let mut state = State::default();
    state.pair(sp, b[0], a[i0]);
    if state.fatal {
        return None;
    }
    let mut at = vec![i0];
    let mut pos = i0;
    for bj in &b[1..] {
        let mut best: Option<(usize, State, u64, u64)> = None;
        let last = (pos + 1 + MAX_GAP).min(a.len().saturating_sub(1));
        for x in pos + 1..=last {
            // The scheduler moves the caller's loads and moves into an inlined
            // body, not its calls.
            if a[pos + 1..x].iter().any(|f| f.calls()) {
                break;
            }
            if a[x].shape != bj.shape {
                continue;
            }
            let mut trial = state.clone();
            for f in &a[pos + 1..x] {
                trial.foreign(sp, f, !sp.is_frame(f));
            }
            let (agree0, total0) = (trial.agree, trial.total);
            trial.pair(sp, bj, a[x]);
            if trial.fatal {
                continue;
            }
            let (agree, total) = (trial.agree - agree0, trial.total - total0);
            let perfect = agree == total;
            if best.as_ref().is_none_or(|b| agree > b.2) {
                best = Some((x, trial, agree, total));
            }
            if perfect {
                break;
            }
        }
        let (x, trial, agree, total) = best?;
        if agree * 2 < total {
            return None;
        }
        state = trial;
        at.push(x);
        pos = x;
    }
    Some((at, state))
}

/// Is an interleaved instruction a conditional branch into the region (past
/// its first instruction)? That adds a path B lacks, such as an extra test in
/// a loop B also has: other code, not a copy.
fn adds_branch(sp: &Spaces, a: &[&Inst], at: &[usize]) -> bool {
    let (first, last) = (a[at[0]].addr, a[*at.last().unwrap()].addr);
    let matched: BTreeSet<usize> = at.iter().copied().collect();
    (at[0]..=*at.last().unwrap()).filter(|x| !matched.contains(x)).any(|x| {
        a[x].ops.iter().any(|o| {
            o.opc == OpCode::CPUI_CBRANCH
                && o.ins.first().is_some_and(|v| sp.is_code(v) && v.offset > first && v.offset <= last)
        })
    })
}

/// Does an interleaved instruction of the region set an argument of one of
/// its matched calls (a call, or a jump to another entry)? A raw call lists no
/// arguments, so the operand match cannot see this: the caller's instruction
/// writes an argument register that reaches the call unchanged, or pushes a
/// value. B's call would get another argument, so the region is a function
/// written like B (a sibling), not a copy of it.
fn sets_argument(sp: &Spaces, a: &[&Inst], at: &[usize], other_entry: &dyn Fn(u64) -> bool) -> bool {
    let (lo, hi) = (at[0], *at.last().unwrap());
    let index: HashMap<u64, usize> = (lo..=hi).map(|x| (a[x].addr, x)).collect();
    let matched: BTreeSet<usize> = at.iter().copied().collect();
    let is_call = |x: usize| {
        matched.contains(&x)
            && (a[x].calls()
                || a[x].ops.iter().any(|o| {
                    o.opc == OpCode::CPUI_BRANCH && o.ins.first().is_some_and(|v| sp.is_code(v) && other_entry(v.offset))
                }))
    };
    let writes = |x: usize, off: u64| {
        a[x].ops.iter().filter_map(|o| o.out.as_ref()).any(|o| sp.class(o) == 2 && o.offset == off)
    };
    // Follow control from `x` inside the region until `off` (if any) is
    // written again; true when a matched call is reached first.
    let reaches_call = |x: usize, off: Option<u64>| {
        let mut seen: BTreeSet<usize> = BTreeSet::new();
        let mut todo: Vec<usize> = sp.successors(a[x]).iter().filter_map(|t| index.get(t).copied()).collect();
        while let Some(y) = todo.pop() {
            if !seen.insert(y) {
                continue;
            }
            if is_call(y) {
                return true;
            }
            if a[y].returns() || off.is_some_and(|r| writes(y, r)) {
                continue;
            }
            todo.extend(sp.successors(a[y]).iter().filter_map(|t| index.get(t).copied()));
        }
        false
    };
    (lo..=hi).filter(|x| !matched.contains(x)).any(|x| {
        let mut regs = a[x]
            .ops
            .iter()
            .filter_map(|o| o.out.as_ref())
            .filter(|o| sp.class(o) == 2 && sp.is_param(o.offset, o.size));
        (sp.is_push(a[x]) && reaches_call(x, None)) || regs.any(|o| reaches_call(x, Some(o.offset)))
    })
}

/// Do B's shapes occur in order in A from `i0`, within the gap limit?
fn shapes_fit(a: &[&Inst], i0: usize, b: &[u64]) -> bool {
    let mut pos = i0;
    for &s in &b[1..] {
        let last = (pos + 1 + MAX_GAP).min(a.len().saturating_sub(1));
        match (pos + 1..=last).find(|&x| a[x].shape == s) {
            Some(x) => pos = x,
            None => return false,
        }
    }
    true
}

/// The body of the function entered at `entry` and every candidate in it, in
/// address order.
pub(super) fn matches(arch: &Architecture, sp: &Spaces, index: &TwinIndex, entry: u64) -> Option<(Body, Vec<Found>)> {
    let body = walk_body(arch, sp, entry, &index.entries)?;
    let a = body.seq();
    // A's own instructions: neither a return nor a stack-frame instruction.
    let a_core = a.iter().filter(|i| !i.returns() && !sp.is_frame(i)).count();
    let mut twin_bodies: HashMap<u64, Option<Body>> = HashMap::new();
    let mut found: Vec<Found> = Vec::new();
    for i0 in 0..a.len() {
        let Some(list) = index.by_first.get(&a[i0].shape) else { continue };
        for &t in list {
            let twin = &index.twins[t];
            if twin.entry == entry || a.len() - i0 < twin.shapes.len() || !shapes_fit(&a, i0, &twin.shapes) {
                continue;
            }
            let tb = twin_bodies
                .entry(twin.entry)
                .or_insert_with(|| walk_body(arch, sp, twin.entry, &index.entries));
            let Some(tb) = tb.as_ref() else { continue };
            let b = tb.core(sp);
            if b.len() != twin.shapes.len() {
                continue;
            }
            let Some((at, state)) = align(sp, &a, i0, &b) else { continue };
            // A copy of all of A is a duplicate of B, not an inline site.
            if at.len() >= a_core {
                continue;
            }
            let b_addrs: BTreeSet<u64> = tb.insts.iter().map(|i| i.addr).collect();
            if at.iter().any(|&x| b_addrs.contains(&a[x].addr)) {
                continue;
            }
            let (first, last) = (a[at[0]].addr, a[*at.last().unwrap()].addr);
            let mut agree = state.agree;
            let mut other_tail = false;
            for &(bt, att) in &state.branches {
                // A jump to another function is a tail call: like a call, it
                // must reach the same callee.
                if bt != twin.entry && index.entries.contains(&bt) {
                    other_tail |= att != bt;
                    continue;
                }
                let j = b.iter().position(|i| i.addr == bt);
                let ok = match j {
                    Some(j) => {
                        let lo = if j == 0 { 0 } else { a[at[j - 1]].addr + 1 };
                        att >= lo && att <= a[at[j]].addr
                    }
                    None => att < first || att > last,
                };
                if !ok {
                    agree = agree.saturating_sub(1);
                }
            }
            if other_tail || state.total == 0 || agree * 100 < u64::from(index.params.min_agreement) * state.total {
                continue;
            }
            if adds_branch(sp, &a, &at) || sets_argument(sp, &a, &at, &|t| t != twin.entry && index.entries.contains(&t)) {
                continue;
            }
            let ops: usize = b.iter().map(|i| i.ops.len()).sum();
            let cand = Candidate {
                start: first,
                end: a[*at.last().unwrap()].next(),
                twin: twin.entry,
                ops,
                agreement: ((agree * 1000) / state.total) as u32,
                interleaved: at.last().unwrap() - at[0] + 1 - at.len(),
            };
            found.push(Found { cand, at: at.iter().map(|&x| a[x].addr).collect() });
        }
    }
    found.sort_by(|x, y| {
        let (x, y) = (&x.cand, &y.cand);
        y.ops.cmp(&x.ops).then(y.agreement.cmp(&x.agreement)).then(x.twin.cmp(&y.twin)).then(x.start.cmp(&y.start))
    });
    let mut kept: Vec<Found> = Vec::new();
    for c in found {
        if kept.iter().all(|k| c.cand.end <= k.cand.start || c.cand.start >= k.cand.end) {
            kept.push(c);
        }
    }
    kept.sort_by_key(|c| c.cand.start);
    drop(a);
    Some((body, kept))
}

/// The image's index under `params`, built or reused on `arch`.
pub(super) fn index_for(arch: &mut Architecture, params: TwinParams) -> Option<(Spaces, Rc<TwinIndex>)> {
    let sp = Spaces::of(arch)?;
    let stamp = arch.symboltab.function_map_points();
    let current = arch.kuna_outline_twins.clone().filter(|ix| ix.params == params);
    if !current.as_ref().is_some_and(|ix| ix.stamp.get() == stamp) {
        let entries: BTreeSet<u64> = arch.symboltab.function_entry_offsets(&sp.code).into_iter().collect();
        match current {
            // A map point at an entry the index already holds.
            Some(ix) if *ix.entries == entries => ix.stamp.set(stamp),
            _ => {
                let index = build_index(arch, &sp, stamp, Rc::new(entries), params);
                arch.kuna_outline_twins = Some(Rc::new(index));
            }
        }
    }
    Some((sp, arch.kuna_outline_twins.clone()?))
}

/// The candidates for `entry` under `params`.
pub fn report_for(arch: &mut Architecture, entry: u64, params: TwinParams) -> Vec<Candidate> {
    let Some((sp, index)) = index_for(arch, params) else { return Vec::new() };
    matches(arch, &sp, &index, entry).map_or(Vec::new(), |(_, found)| found.into_iter().map(|f| f.cand).collect())
}

/// The name the twin entered at `twin` prints with.
pub(super) fn twin_name(arch: &Architecture, twin: u64) -> String {
    arch.manage()
        .get_default_code_space()
        .and_then(|code| arch.symboltab.function_display_name_across_scopes(&Address::new(code.clone(), twin)))
        .unwrap_or_else(|| format!("sub_{twin:x}"))
}

/// The header line for one candidate.
pub fn describe(arch: &Architecture, c: &Candidate) -> String {
    let name = twin_name(arch, c.twin);
    let between = match c.interleaved {
        1 => "1 interleaved instruction".to_string(),
        n => format!("{n} interleaved instructions"),
    };
    format!(
        "outline report: 0x{:x}-0x{:x} repeats {} at 0x{:x}: {} ops, {}.{}% agreement, {}, saves {} ops",
        c.start,
        c.end,
        name,
        c.twin,
        c.ops,
        c.agreement / 10,
        c.agreement % 10,
        between,
        c.ops.saturating_sub(1)
    )
}

/// The drive's hook: with `outline report` on, state each candidate of `fd`
/// in its header.
pub fn report(arch: &mut Architecture, fd: &mut Funcdata) {
    let Some(params) = crate::p8_structure::kuna_outline::OutlineSpec::parse(&arch.outline_spec)
        .ok()
        .and_then(|s| s.report)
    else {
        return;
    };
    let entry = fd.get_address().get_offset();
    for c in report_for(arch, entry, params) {
        let line = describe(arch, &c);
        fd.warning_header(&line);
    }
}
