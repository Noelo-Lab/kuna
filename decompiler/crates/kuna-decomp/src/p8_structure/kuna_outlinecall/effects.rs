//! What one instruction, one callee and one whole body read and write: the facts
//! [`super`] places the caller's instructions and the kept values by.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use super::proof::{fold, same_inputs, Value};
use crate::architecture::Architecture;
use crate::fspec::effect_type;
use crate::p8_structure::kuna_outlinetwin::{self as twins, Inst, Op, Spaces};

/// Callees followed below a call, to see which registers they read and write.
pub(super) const MAX_CALLEE_DEPTH: u32 = 4;

/// Past this register offset nothing holds a program value.
pub(super) const REGISTER_LIMIT: u64 = 0x3000;

/// A set of register bytes.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Bytes(Vec<u64>);

impl Bytes {
    pub(super) fn all() -> Bytes {
        Bytes(vec![u64::MAX; (REGISTER_LIMIT / 64) as usize])
    }
    pub(super) fn insert(&mut self, b: u64) {
        let i = (b / 64) as usize;
        if self.0.len() <= i {
            self.0.resize(i + 1, 0);
        }
        self.0[i] |= 1 << (b % 64);
    }
    pub(super) fn extend(&mut self, off: u64, size: u64) {
        (off..off + size).for_each(|b| self.insert(b));
    }
    pub(super) fn contains(&self, b: u64) -> bool {
        self.0.get((b / 64) as usize).is_some_and(|w| w >> (b % 64) & 1 == 1)
    }
    pub(super) fn union(&mut self, o: &Bytes) -> bool {
        if self.0.len() < o.0.len() {
            self.0.resize(o.0.len(), 0);
        }
        let mut grew = false;
        for (w, x) in self.0.iter_mut().zip(&o.0) {
            grew |= *x & !*w != 0;
            *w |= x;
        }
        grew
    }
    pub(super) fn minus(&self, o: &Bytes) -> Bytes {
        Bytes(self.0.iter().enumerate().map(|(i, w)| w & !o.0.get(i).copied().unwrap_or(0)).collect())
    }
    pub(super) fn and(&self, o: &Bytes) -> Bytes {
        Bytes(self.0.iter().zip(&o.0).map(|(a, b)| a & b).collect())
    }
    pub(super) fn is_empty(&self) -> bool {
        self.0.iter().all(|w| *w == 0)
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = u64> + '_ {
        (0..self.0.len() as u64 * 64).filter(|&b| self.contains(b))
    }
}

pub(super) fn range(off: u64, size: u64) -> Bytes {
    let mut b = Bytes::default();
    b.extend(off, size);
    b
}

/// The x86-64 register file as the proof sees it.
pub(super) struct Regs {
    pub(super) space: Rc<AddrSpace>,
    pub(super) unique: Rc<AddrSpace>,
    pub(super) constant: Rc<AddrSpace>,
    pub(super) sp: u64,
    /// General, vector and flag registers a call may change.
    pub(super) scratch: Bytes,
    /// General registers a call keeps.
    pub(super) kept: Bytes,
    /// Registers that can carry an argument.
    pub(super) params: Bytes,
    /// Registers that can carry a result.
    pub(super) results: Bytes,
    pub(super) rax: Bytes,
    pub(super) vector_result: Bytes,
}

impl Regs {
    pub(super) fn of(arch: &Architecture) -> Option<Regs> {
        if !arch.archid.starts_with("x86:LE:64") {
            return None;
        }
        let tr = arch.translate();
        let at = |n: &str| tr.get_register(n).ok().map(|v| v.offset);
        let manage = arch.manage();
        let space = manage.get_space_by_name("register")?.clone();
        let model = arch.default_fp()?.clone();
        let addr = |o: u64| Address::new(Rc::clone(&space), o);
        let sp = at("RSP")?;
        let (mut scratch, mut kept, mut params) = (Bytes::default(), Bytes::default(), Bytes::default());
        for o in (at("RAX")?..at("RAX")? + 64).chain(at("R8")?..at("R8")? + 64).step_by(8) {
            if o == sp {
                continue;
            }
            let unaffected = model.has_effect(&addr(o), 8) == effect_type::UNAFFECTED;
            if unaffected { &mut kept } else { &mut scratch }.extend(o, 8);
            if model.possible_input_param(&addr(o), 8) {
                params.extend(o, 8);
            }
        }
        for n in ["CF", "PF", "AF", "ZF", "SF", "OF"] {
            scratch.insert(at(n)?);
        }
        let (x0, step) = (at("XMM0")?, at("XMM1")? - at("XMM0")?);
        for i in 0..32 {
            let o = x0 + i * step;
            let low = if model.has_effect(&addr(o), 16) == effect_type::UNAFFECTED { 16 } else { 0 };
            kept.extend(o, low);
            scratch.extend(o + low, step - low);
            if model.possible_input_param(&addr(o), 8) {
                params.extend(o, 16);
            }
        }
        let mut results = range(at("RAX")?, 8);
        for (n, s) in [("RDX", 8), ("XMM0", 16), ("XMM1", 16)] {
            results.extend(at(n)?, s);
        }
        Some(Regs {
            unique: manage.get_unique_space()?.clone(),
            constant: manage.get_constant_space()?.clone(),
            rax: range(at("RAX")?, 8),
            vector_result: range(x0, 16),
            space, sp, scratch, kept, params, results,
        })
    }

    pub(super) fn reg(&self, offset: u64, size: u32) -> VarnodeData {
        VarnodeData { space: Some(Rc::clone(&self.space)), offset, size }
    }
    pub(super) fn uniq(&self, offset: u64, size: u32) -> VarnodeData {
        VarnodeData { space: Some(Rc::clone(&self.unique)), offset, size }
    }
    pub(super) fn cons(&self, offset: u64, size: u32) -> VarnodeData {
        VarnodeData { space: Some(Rc::clone(&self.constant)), offset, size }
    }
}

/// A memory access of the caller: a fixed address, or anywhere.
#[derive(Clone, Copy)]
pub(super) struct Access {
    pub(super) at: Option<(u64, u64)>,
    pub(super) writes: bool,
}

impl Access {
    pub(super) fn conflicts(&self, o: &Access) -> bool {
        (self.writes || o.writes)
            && match (self.at, o.at) {
                (Some((a, n)), Some((b, m))) => a < b + m && b < a + n,
                _ => true,
            }
    }
}

/// What one instruction reads and writes.
#[derive(Clone, Default)]
pub(super) struct Effect {
    pub(super) reads: Bytes,
    pub(super) writes: Bytes,
    /// The part of `writes` that is written whatever path the instruction takes.
    pub(super) always: Bytes,
    /// The part of `reads` that is only an unknown callee's possible argument.
    pub(super) assumed: Bytes,
    pub(super) memory: Vec<Access>,
    /// It names the stack pointer.
    pub(super) names_sp: bool,
    /// It lowers the stack pointer, or raises it.
    pub(super) lowers_sp: bool,
    pub(super) raises_sp: bool,
}

impl Effect {
    /// May the two instructions change places, apart from the register bytes
    /// both write?
    pub(super) fn independent(&self, o: &Effect) -> bool {
        self.writes.and(&o.reads).is_empty()
            && self.reads.and(&o.writes).is_empty()
            && !(self.names_sp && o.moves_sp() || self.moves_sp() && o.names_sp)
            && !self.clashes(o)
    }

    fn moves_sp(&self) -> bool {
        self.lowers_sp || self.raises_sp
    }

    /// May one write memory the other uses?
    pub(super) fn clashes(&self, o: &Effect) -> bool {
        self.memory.iter().any(|a| o.memory.iter().any(|b| a.conflicts(b)))
    }
}

/// Which registers a callee reads from its caller and may change.
#[derive(Clone)]
pub(super) struct Callee {
    pub(super) reads: Bytes,
    pub(super) writes: Bytes,
    /// `reads` is what the callee reads, not what it might.
    pub(super) exact: bool,
}

/// The facts about one image the proof asks for.
pub(super) struct Facts<'a> {
    pub(super) arch: &'a Architecture,
    pub(super) sp: &'a Spaces,
    pub(super) regs: &'a Regs,
    pub(super) entries: &'a BTreeSet<u64>,
    pub(super) callees: HashMap<u64, Callee>,
}

impl Facts<'_> {
    pub(super) fn code(&self, off: u64) -> Address {
        Address::new(Rc::clone(&self.sp.code), off)
    }

    /// Does the instruction move the stack pointer or read memory through it?
    pub(super) fn touches_stack(&self, i: &Inst) -> bool {
        i.ops.iter().any(|o| o.ins.iter().chain(o.out.as_ref()).any(|v| self.sp.is_sp(v)))
    }

    /// Does the body keep values below its stack pointer, where a call would
    /// push? Only a function that calls nothing may.
    pub(super) fn uses_red_zone(&self, insts: &[&Inst], effects: &[Effect]) -> bool {
        let from = |o: &Op, base: &dyn Fn(&VarnodeData) -> bool| {
            let down = o.ins.get(1).is_some_and(|c| self.sp.class(c) == 0 && (c.offset as i64).is_negative());
            o.opc == OpCode::CPUI_INT_ADD && down && o.ins.first().is_some_and(base)
        };
        let accesses = |i: &Inst| i.ops.iter().any(|o| matches!(o.opc, OpCode::CPUI_LOAD | OpCode::CPUI_STORE));
        let below = |base: &dyn Fn(&VarnodeData) -> bool| {
            insts.iter().any(|i| !self.sp.is_frame(i) && i.ops.iter().any(|o| from(o, base) && (accesses(i) || o.out.as_ref().is_some_and(|v| self.sp.class(v) == 2))))
        };
        if below(&|v| self.sp.is_sp(v)) {
            return true;
        }
        // Through a frame pointer, where no frame is allocated under it.
        let copies = insts.iter().flat_map(|i| &i.ops).filter(|o| o.opc == OpCode::CPUI_COPY && o.ins.first().is_some_and(|v| self.sp.is_sp(v)));
        let frame: Vec<&VarnodeData> = copies.filter_map(|o| o.out.as_ref()).filter(|v| self.sp.class(v) == 2).collect();
        let allocates = insts.iter().zip(effects).any(|(i, e)| e.lowers_sp && !accesses(i));
        !allocates && !insts.iter().any(|i| i.calls()) && below(&|v| frame.contains(&v))
    }

    pub(super) fn declared(&self, g: u64) -> Option<Callee> {
        let pieces = self.arch.symboltab.function_proto_pieces_across_scopes(&self.code(g))?;
        if pieces.first_var_arg_slot >= 0 {
            return None;
        }
        let mut reads = Bytes::default();
        for (a, n) in crate::p4_calls::kuna_protoorder::model_storage(pieces, self.arch)? {
            if a.get_space().is_some_and(|s| s.get_index() == self.regs.space.get_index()) {
                reads.extend(a.get_offset(), n.max(0) as u64);
            }
        }
        Some(Callee { reads, writes: self.regs.scratch.clone(), exact: true })
    }

    /// The callee entered at `g`, by its declaration or its own instructions.
    pub(super) fn callee(&mut self, g: u64, depth: u32) -> Callee {
        if let Some(c) = self.callees.get(&g) {
            return c.clone();
        }
        let mut unknown = self.regs.params.clone();
        unknown.union(&self.regs.rax);
        let unknown = Callee { reads: unknown, writes: self.regs.scratch.clone(), exact: false };
        // A cycle of calls answers from what is known outside it.
        self.callees.insert(g, unknown.clone());
        let body = if depth < MAX_CALLEE_DEPTH { twins::walk_body(self.arch, self.sp, g, self.entries) } else { None };
        let found = match (self.declared(g), body) {
            (declared, Some(body)) if body.complete => {
                let insts: Vec<&Inst> = body.insts.iter().collect();
                let effects: Vec<Effect> = insts.iter().map(|i| self.effect(i, depth + 1)).collect();
                let mut writes = Bytes::default();
                effects.iter().for_each(|e| {
                    writes.union(&e.writes);
                });
                // A tail call's callee, or code the walk did not reach.
                for t in insts.iter().flat_map(|i| self.sp.successors(i)) {
                    if t == g || insts.iter().any(|i| i.addr == t) {
                        continue;
                    }
                    let known = self.entries.contains(&t);
                    let left = if known { self.callee(t, depth + 1).writes } else { self.regs.scratch.clone() };
                    writes.union(&left);
                }
                // What a callee saves it puts back.
                let writes = writes.and(&self.regs.scratch);
                let live = self.live_in(&insts, &effects, &Bytes::default(), false);
                let reads = live.first().zip(insts.first()).filter(|(_, i)| i.addr == g).map(|(l, _)| l.and(&self.regs.params));
                match declared {
                    Some(d) => Callee { writes, ..d },
                    None => reads.map_or(unknown, |reads| Callee { reads, writes, exact: true }),
                }
            }
            (Some(d), _) => d,
            _ => unknown,
        };
        self.callees.insert(g, found.clone());
        found
    }

    /// The register and memory effect of `i`, a call's callee included.
    pub(super) fn effect(&mut self, i: &Inst, depth: u32) -> Effect {
        let mut e = Effect::default();
        let mut known: BTreeMap<(u8, u64), Value> = BTreeMap::new();
        let mut settled = true;
        for op in &i.ops {
            let moves = op.out.as_ref().is_some_and(|v| self.sp.is_sp(v));
            let down = op.ins.get(1).is_some_and(|c| {
                self.sp.class(c) == 0 && (op.opc == OpCode::CPUI_INT_SUB) != (c.offset as i64).is_negative()
            });
            e.names_sp |= moves || op.ins.iter().any(|v| self.sp.is_sp(v));
            e.lowers_sp |= moves && down;
            e.raises_sp |= moves && !down;
            let ins: Vec<Vec<Value>> = op.ins.iter().map(|v| {
                let class = self.sp.class(v);
                (0..u64::from(v.size)).map(|b| match class {
                    0 => Value::Const(if b < 8 { (v.offset >> (8 * b)) as u8 } else { 0 }),
                    _ => known.get(&(class, v.offset + b)).copied().unwrap_or(Value::Junk),
                }).collect()
            }).collect();
            let out = fold(op, same_inputs(op), &ins);
            let constant = !out.is_empty() && out.iter().all(|v| matches!(v, Some(Value::Const(_))));
            for v in op.ins.iter().filter(|_| !constant) {
                match self.sp.class(v) {
                    2 if !self.sp.is_sp(v) => e.reads.union(&range(v.offset, v.size.into()).minus(&e.always)),
                    3 if !matches!(op.opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_CALL) => {
                        e.memory.push(Access { at: Some((v.offset, v.size.into())), writes: false });
                        true
                    }
                    _ => true,
                };
            }
            match op.opc {
                OpCode::CPUI_LOAD => e.memory.push(Access { at: None, writes: false }),
                OpCode::CPUI_STORE => e.memory.push(Access { at: None, writes: true }),
                OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCH => settled = false,
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER => {
                    e.memory.push(Access { at: None, writes: true });
                    if op.opc == OpCode::CPUI_CALLOTHER && op.out.is_none() {
                        // A system call, or an instruction nothing is known of.
                        e.reads = Bytes::all();
                        e.writes.union(&self.regs.scratch);
                    } else if op.opc != OpCode::CPUI_CALLOTHER {
                        let target = op.ins.first().filter(|v| op.opc == OpCode::CPUI_CALL && self.sp.is_code(v));
                        let callee = self.callee(target.map_or(u64::MAX, |v| v.offset), depth);
                        let reads = callee.reads.minus(&e.always);
                        if !callee.exact {
                            e.assumed = reads.minus(&e.reads);
                        }
                        e.reads.union(&reads);
                        e.writes.union(&callee.writes);
                        if settled {
                            e.always.union(&callee.writes);
                        }
                    }
                }
                _ => {}
            }
            let Some(o) = op.out.as_ref() else { continue };
            let class = self.sp.class(o);
            for (b, v) in (o.offset..).zip(&out) {
                known.insert((class, b), v.filter(|_| settled).unwrap_or(Value::Junk));
            }
            match class {
                2 if !self.sp.is_sp(o) => {
                    e.writes.extend(o.offset, o.size.into());
                    if settled {
                        e.always.extend(o.offset, o.size.into());
                    }
                }
                3 => e.memory.push(Access { at: Some((o.offset, o.size.into())), writes: true }),
                _ => {}
            }
        }
        e
    }

    /// The register bytes live before each of `insts`, in the body that
    /// returns `returned`; with `sure`, not counting what is only assumed to be
    /// read.
    pub(super) fn live_in(&mut self, insts: &[&Inst], effects: &[Effect], returned: &Bytes, sure: bool) -> Vec<Bytes> {
        let index: HashMap<u64, usize> = insts.iter().enumerate().map(|(x, i)| (i.addr, x)).collect();
        let mut live: Vec<Bytes> = vec![Bytes::default(); insts.len()];
        let mut outside: Vec<Bytes> = Vec::with_capacity(insts.len());
        for i in insts {
            let mut o = Bytes::default();
            if i.returns() {
                o.union(returned);
                o.union(&self.regs.kept);
            }
            // A tail call through a pointer.
            if i.ops.iter().any(|o| o.opc == OpCode::CPUI_BRANCHIND) {
                if !sure {
                    o.union(&self.regs.params);
                    o.union(&self.regs.rax);
                }
                o.union(&self.regs.kept);
            }
            for t in self.sp.successors(i) {
                if index.contains_key(&t) {
                    continue;
                }
                if self.entries.contains(&t) {
                    let callee = self.callee(t, 1);
                    if callee.exact || !sure {
                        o.union(&callee.reads);
                    }
                    o.union(&self.regs.kept);
                } else {
                    o = Bytes::all();
                }
            }
            outside.push(o);
        }
        let mut changed = true;
        while changed {
            changed = false;
            for x in (0..insts.len()).rev() {
                let mut out = outside[x].clone();
                for t in self.sp.successors(insts[x]) {
                    if let Some(&y) = index.get(&t) {
                        out.union(&live[y]);
                    }
                }
                let mut before = out.minus(&effects[x].always);
                before.union(&effects[x].reads);
                if sure {
                    before = before.minus(&effects[x].assumed.minus(&out.minus(&effects[x].always)));
                }
                changed |= live[x].union(&before);
            }
        }
        live
    }

    /// The register bytes that may hold a value someone put there as
    /// instruction `x` starts: an instruction's, a call's result or one of the
    /// function's parameters `taken`. What a call left over is none.
    pub(super) fn held_at(&self, insts: &[&Inst], effects: &[Effect], taken: &Bytes, x: usize) -> Bytes {
        let index: HashMap<u64, usize> = insts.iter().enumerate().map(|(x, i)| (i.addr, x)).collect();
        let mut held = vec![Bytes::default(); insts.len()];
        held[0] = taken.clone();
        let mut todo = vec![0];
        let mut seen = BTreeSet::from([0]);
        while let Some(y) = todo.pop() {
            let e = &effects[y];
            let mut out = held[y].clone();
            if insts[y].calls() {
                out = out.minus(&e.writes);
                out.union(&e.writes.and(&self.regs.rax));
                out.union(&e.writes.and(&self.regs.vector_result));
            } else {
                out.union(&e.writes);
            }
            for t in self.sp.successors(insts[y]) {
                if let Some(&z) = index.get(&t) {
                    if held[z].union(&out) | seen.insert(z) {
                        todo.push(z);
                    }
                }
            }
        }
        held.swap_remove(x)
    }
}

/// The target of an instruction that only jumps.
pub(super) fn plain_jump(sp: &Spaces, i: &Inst) -> Option<u64> {
    match i.ops.as_slice() {
        [o] if o.opc == OpCode::CPUI_BRANCH => o.ins.first().filter(|v| sp.is_code(v)).map(|v| v.offset),
        _ => None,
    }
}

/// Does instruction `x` jump to the address one fixed memory word holds, read
/// by it or into a register on the straight line before it?
pub(super) fn through_fixed_pointer(sp: &Spaces, a: &[&Inst], x: usize) -> bool {
    let mut want = a[x].ops.iter().find(|o| o.opc == OpCode::CPUI_BRANCHIND).and_then(|o| o.ins.first());
    for y in (0..=x).rev() {
        for o in a[y].ops.iter().rev().filter(|o| o.opc != OpCode::CPUI_BRANCHIND) {
            let Some(v) = want.filter(|v| sp.class(v) != 3) else { break };
            match (&o.out, o.opc) {
                (Some(out), OpCode::CPUI_COPY) if out == v => want = o.ins.first(),
                (Some(out), OpCode::CPUI_LOAD) if out == v => return o.ins.get(1).is_some_and(|p| sp.class(p) == 0),
                (Some(out), _) if sp.class(out) == sp.class(v) && out.offset < v.offset + u64::from(v.size) && v.offset < out.offset + u64::from(out.size) => return false,
                _ => {}
            }
        }
        if want.is_some_and(|v| sp.class(v) == 3) {
            return true;
        }
        let straight = y > 0 && a[y - 1].next() == a[y].addr && sp.successors(a[y - 1]) == [a[y].addr];
        if !straight || a[y - 1].calls() || a.iter().enumerate().any(|(z, i)| z + 1 != y && sp.successors(i).contains(&a[y].addr)) {
            return false;
        }
    }
    false
}

/// Does the instruction change nothing (a `nop` that forms an address)?
pub(super) fn inert(sp: &Spaces, i: &Inst) -> bool {
    i.falls && i.ops.iter().all(|o| o.opc != OpCode::CPUI_LOAD && o.out.as_ref().is_some_and(|v| sp.class(v) == 1))
}
