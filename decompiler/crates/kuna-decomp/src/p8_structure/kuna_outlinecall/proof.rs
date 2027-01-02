//! The twin and the region run side by side, byte by byte ([`Proof`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use super::effects::{inert, plain_jump, Bytes, Effect, Facts, Regs};
use crate::architecture::Architecture;
use crate::p8_structure::kuna_outlinetwin::{self as twins, Body, Inst, Op, Spaces};

/// What one byte holds, on either side of a pair. Two bytes hold the same
/// value when they hold the same `Value` other than `Junk`, `Param`, `Private`
/// and `Gone`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Value {
    /// The caller's register byte as the region starts.
    Before(u32),
    /// Byte `.1` of what op `.0` last wrote, equal on both sides.
    Def(u32, u32),
    /// The values that meet at node `.0`, named by one byte that holds them.
    Meet(u32, u32),
    Const(u8),
    /// Register byte `.1` as the caller's instruction `.0` inside the region
    /// left it.
    Own(u32, u32),
    /// The twin's incoming parameter byte, not yet seen on the caller's side.
    Param(u32),
    /// A register the twin was handed no value in.
    Private,
    /// What a call left in a register that carries no result.
    Gone,
    Junk,
}

impl Value {
    pub(super) fn is_known(self) -> bool {
        !matches!(self, Value::Junk | Value::Param(_) | Value::Private | Value::Gone)
    }
}

/// What an op's output holds when its inputs alone say so, byte by byte: a
/// copy, an extension, a part, and the bytes a constant settles (the flags a
/// shift by a constant keeps, `xor eax,eax`). `None` is a byte the op computes.
pub(super) fn fold(op: &Op, same: bool, ins: &[Vec<Value>]) -> Vec<Option<Value>> {
    use Value::Const;
    let size = op.out.as_ref().map_or(0, |o| o.size as usize);
    let zero = |k: usize| vec![Some(Const(0)); k];
    let number = |v: &[Value]| {
        v.iter().enumerate().try_fold(0u128, |n, (i, b)| match b {
            Const(c) if i < 16 => Some(n | u128::from(*c) << (8 * i)),
            _ => None,
        })
    };
    let boolean = |b: bool| vec![Some(Const(u8::from(b)))];
    let some = |v: &[Value]| v.iter().copied().map(Some).collect::<Vec<_>>();
    let mut out = match op.opc {
        OpCode::CPUI_COPY => some(&ins[0]),
        OpCode::CPUI_INT_ZEXT => {
            let mut v = some(&ins[0]);
            v.extend(zero(size.saturating_sub(v.len())));
            v
        }
        OpCode::CPUI_SUBPIECE => match number(&ins[1]) {
            Some(n) => some(ins[0].get(n as usize..).unwrap_or(&[])),
            None => Vec::new(),
        },
        OpCode::CPUI_PIECE => some(&[ins[1].clone(), ins[0].clone()].concat()),
        OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB if same => zero(size),
        OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL => {
            let equal = if same { Some(true) } else { number(&ins[0]).zip(number(&ins[1])).map(|(a, b)| a == b) };
            equal.map_or(Vec::new(), |e| boolean(e == (op.opc == OpCode::CPUI_INT_EQUAL)))
        }
        OpCode::CPUI_BOOL_NEGATE => number(&ins[0]).map_or(Vec::new(), |n| boolean(n == 0)),
        OpCode::CPUI_BOOL_AND | OpCode::CPUI_BOOL_OR | OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR => {
            let and = matches!(op.opc, OpCode::CPUI_BOOL_AND | OpCode::CPUI_INT_AND);
            let ones = if matches!(op.opc, OpCode::CPUI_BOOL_AND | OpCode::CPUI_BOOL_OR) { 1 } else { 0xff };
            let (keeps, settles) = if and { (ones, 0) } else { (0, ones) };
            ins[0]
                .iter()
                .zip(&ins[1])
                .map(|(&a, &b)| match (a, b) {
                    (Const(a), Const(b)) => Some(Const(if and { a & b } else { a | b })),
                    (Const(c), x) | (x, Const(c)) if c == keeps => Some(x),
                    (Const(c), _) | (_, Const(c)) if c == settles => Some(Const(c)),
                    _ => None,
                })
                .collect()
        }
        _ => Vec::new(),
    };
    out.resize(size, None);
    out
}

/// Which output bytes the two sides compute alike. An input byte that differs
/// reaches only the output bytes at and above it where carries move up, and
/// only its own where the op is bitwise.
pub(super) fn agreement(op: &Op, b: &[Vec<Value>], a: &[Vec<Value>], same: bool) -> Vec<bool> {
    let size = op.out.as_ref().map_or(0, |o| o.size as usize);
    let alike = |i: usize, k: usize, n: usize| {
        b[i].get(n).zip(a[k].get(n)).is_some_and(|(x, y)| x == y && x.is_known())
    };
    let bytes = |pairs: &[(usize, usize)], carries: bool| -> Vec<bool> {
        let mut so_far = true;
        (0..size)
            .map(|n| {
                let here = pairs.iter().all(|&(i, k)| alike(i, k, n));
                so_far &= here;
                if carries { so_far } else { here }
            })
            .collect()
    };
    let carries = match op.opc {
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_MULT | OpCode::CPUI_INT_2COMP | OpCode::CPUI_INT_LEFT => true,
        OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_NEGATE => false,
        _ => return vec![same; size],
    };
    if same {
        return vec![true; size];
    }
    match op.ins.len() {
        1 => bytes(&[(0, 0)], carries),
        // The shift count is a whole number.
        2 if op.opc == OpCode::CPUI_INT_LEFT => {
            let count = b[1].len() == a[1].len() && (0..b[1].len()).all(|n| alike(1, 1, n));
            if count { bytes(&[(0, 0)], true) } else { vec![false; size] }
        }
        2 => {
            let straight = bytes(&[(0, 0), (1, 1)], carries);
            if !twins::is_commutative(op.opc) {
                return straight;
            }
            straight.iter().zip(bytes(&[(0, 1), (1, 0)], carries)).map(|(x, y)| *x || y).collect()
        }
        _ => vec![false; size],
    }
}

pub(super) fn same_inputs(op: &Op) -> bool {
    op.ins.len() == 2 && op.ins[0] == op.ins[1]
}

/// The registers both sides of a pair hold, by byte. The register bytes are
/// those an instruction of the pair names ([`Proof::bytes`]); temporaries live
/// for one instruction.
#[derive(Clone, PartialEq, Eq, Default)]
pub(super) struct State {
    pub(super) b: Vec<Value>,
    pub(super) a: Vec<Value>,
    pub(super) ub: BTreeMap<u64, Value>,
    pub(super) ua: BTreeMap<u64, Value>,
}

/// Where control goes after an instruction of one side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Next {
    /// The pair at this index.
    Pair(usize),
    /// Out of the twin by its return, or out of the region to this address.
    Exit(u64),
    /// A jump to another function.
    Tail(u64),
}

/// A pair and an op in it, the exit being `EXIT`.
pub(super) type Node = (usize, usize);

pub(super) const EXIT: Node = (usize::MAX, 0);

pub(super) enum Stop {
    /// A parameter's register became known: run again.
    Again,
    Refused(String),
}

pub(super) fn refuse<T>(why: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Refused(why.into()))
}

/// The twin and the region run side by side.
pub(super) struct Proof<'p> {
    pub(super) sp: &'p Spaces,
    pub(super) regs: &'p Regs,
    pub(super) a: &'p [&'p Inst],
    pub(super) effects: &'p [Effect],
    pub(super) at: &'p [usize],
    pub(super) twin: &'p Body,
    pub(super) core: &'p [&'p Inst],
    /// The registers the twin's prototype takes.
    pub(super) listed: &'p Bytes,
    /// The registers that may hold a value someone put there as the region starts.
    pub(super) held: &'p Bytes,
    /// What the caller holds where the twin reads each parameter byte.
    pub(super) guess: BTreeMap<u32, Value>,
    pub(super) bytes: Vec<u32>,
    pub(super) slot: HashMap<u32, usize>,
    pub(super) states: HashMap<Node, State>,
    pub(super) todo: Vec<Node>,
    pub(super) exit: Option<u64>,
    pub(super) tails: bool,
    /// Caller instructions control passes between two pairs, and the jumps and
    /// `nop`s that join pairs.
    pub(super) passed: BTreeSet<usize>,
    pub(super) joins: BTreeSet<usize>,
}

/// The side of a pair.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Twin,
    Caller,
}

impl<'p> Proof<'p> {
    pub(super) fn run(&mut self, facts: &mut Facts) -> Result<(), Stop> {
        let mut named = self.regs.results.clone();
        for v in self.core.iter().chain(self.at.iter().map(|&x| &self.a[x])).flat_map(|i| &i.ops) {
            for v in v.ins.iter().chain(&v.out).filter(|v| self.sp.class(v) == 2) {
                named.extend(v.offset, v.size.into());
            }
        }
        named.union(self.listed);
        self.bytes = named.iter().map(|b| b as u32).collect();
        self.slot = self.bytes.iter().enumerate().map(|(i, b)| (*b, i)).collect();
        for _ in 0..=self.bytes.len() {
            self.states.clear();
            self.exit = None;
            self.tails = false;
            self.passed.clear();
            self.joins.clear();
            let start = State {
                b: self.bytes.iter().map(|&r| self.incoming(r)).collect(),
                a: self.bytes.iter().map(|&r| Value::Before(r)).collect(),
                ..State::default()
            };
            let mut start = start;
            if self.next_twin(self.twin.entry, &mut start)? != Next::Pair(0) {
                return refuse("the match starts past the twin's entry");
            }
            self.reach((0, 0), start);
            let mut stopped = Ok(());
            let mut steps = 0;
            while let Some(n) = self.todo.pop() {
                steps += 1;
                if steps > 200_000 {
                    return refuse("the proof does not settle");
                }
                let s = self.states[&n].clone();
                stopped = self.follow(facts, n, s);
                if stopped.is_err() {
                    break;
                }
            }
            self.todo.clear();
            match stopped {
                Err(Stop::Again) => continue,
                other => return other,
            }
        }
        refuse("the proof does not settle")
    }

    /// The twin's register byte `r` at its entry.
    pub(super) fn incoming(&self, r: u32) -> Value {
        let b = u64::from(r);
        if let Some(&s) = self.guess.get(&r) {
            s
        } else if self.listed.contains(b) {
            Value::Param(r)
        } else if self.regs.scratch.contains(b) || self.regs.kept.contains(b) {
            Value::Private
        } else {
            // A segment base or the direction flag: a call leaves it alone.
            Value::Before(r)
        }
    }

    /// The pair the twin reaches from `t`, past its frame instructions: a
    /// register one pops is the twin's caller's again, and nothing is known of
    /// what else one writes.
    pub(super) fn next_twin(&self, mut t: u64, s: &mut State) -> Result<Next, Stop> {
        for _ in 0..=self.twin.insts.len() {
            if let Some(j) = self.core.iter().position(|i| i.addr == t) {
                return Ok(Next::Pair(j));
            }
            match self.twin.insts.iter().find(|i| i.addr == t) {
                None => return Ok(Next::Tail(t)),
                Some(i) if i.returns() => return Ok(Next::Exit(0)),
                Some(i) => {
                    for v in i.ops.iter().filter_map(|o| o.out.as_ref()).filter(|v| self.sp.class(v) == 2 && !self.sp.is_sp(v)) {
                        for b in v.offset..v.offset + u64::from(v.size) {
                            if let Some(&k) = self.slot.get(&(b as u32)) {
                                s.b[k] = if self.regs.kept.contains(b) { Value::Private } else { Value::Junk };
                            }
                        }
                    }
                    t = i.next();
                }
            }
        }
        refuse("the twin loops over its frame instructions")
    }

    /// The pair the region reaches from `t`, past the caller's instructions,
    /// which leave their own values in `s`; its exit where the twin returned.
    pub(super) fn next_caller(&mut self, mut t: u64, end: bool, s: &mut State) -> Result<Next, Stop> {
        let (lo, hi) = (self.at[0], self.at[self.at.len() - 1]);
        let (mut over, mut joins) = (Vec::new(), Vec::new());
        for _ in 0..=self.a.len() {
            if let Some(j) = self.at.iter().position(|&x| self.a[x].addr == t) {
                for &x in &over {
                    let x: usize = x;
                    for b in self.effects[x].writes.iter() {
                        if let Some(&k) = self.slot.get(&(b as u32)) {
                            s.a[k] = Value::Own(x as u32, b as u32);
                        }
                    }
                }
                self.passed.extend(over);
                self.joins.extend(joins);
                return Ok(Next::Pair(j));
            }
            let Some(x) = self.a.iter().position(|i| i.addr == t) else { return Ok(Next::Exit(t)) };
            let jump = plain_jump(self.sp, self.a[x]).or_else(|| inert(self.sp, self.a[x]).then(|| self.a[x].next()));
            match jump {
                Some(to) => {
                    joins.push(x);
                    t = to;
                }
                None if end => return Ok(Next::Exit(t)),
                None if x < lo || x > hi || self.sp.successors(self.a[x]) != [self.a[x].next()] => {
                    return refuse(format!("control leaves the copy at 0x{t:x}"));
                }
                None => {
                    over.push(x);
                    t = self.a[x].next();
                }
            }
        }
        refuse("the copy loops over the caller's instructions")
    }

    /// Follow one edge of the pair: `tb` on the twin's side, `ta` on the caller's.
    pub(super) fn edge(&mut self, facts: &mut Facts, tb: u64, ta: u64, mut s: State) -> Result<(), Stop> {
        s.ub.clear();
        s.ua.clear();
        match self.next_twin(tb, &mut s)? {
            Next::Pair(j) => match self.next_caller(ta, false, &mut s)? {
                Next::Pair(k) if j == k => self.reach((j, 0), s),
                _ => return refuse(format!("a branch of the copy to 0x{ta:x} leaves the twin's path")),
            },
            Next::Exit(_) => match self.next_caller(ta, true, &mut s)? {
                Next::Exit(e) => {
                    if self.exit.is_some_and(|x| x != e) {
                        return refuse("the copy leaves by more than one exit");
                    }
                    self.exit = Some(e);
                    self.reach(EXIT, s);
                }
                _ => return refuse("the copy goes on where the twin returns"),
            },
            Next::Tail(g) => {
                if ta != g {
                    return refuse("the twin ends in a jump to another function the copy does not take");
                }
                self.call(facts, ta, Some(g), u32::MAX - 1, &mut s)?;
                self.tails = true;
                self.reach(EXIT, s);
            }
        }
        Ok(())
    }

    pub(super) fn reach(&mut self, n: Node, s: State) {
        let id = if n == EXIT { u32::MAX } else { (n.0 as u32) << 12 | n.1 as u32 };
        let merged = match self.states.get(&n) {
            None => s,
            Some(old) => {
                let m = meet(id, old, &s);
                if m == *old {
                    return;
                }
                m
            }
        };
        self.states.insert(n, merged);
        if n != EXIT {
            self.todo.push(n);
        }
    }

    pub(super) fn read(&self, side: Side, v: &VarnodeData, s: &State) -> Vec<Value> {
        let (regs, temps) = match side {
            Side::Twin => (&s.b, &s.ub),
            Side::Caller => (&s.a, &s.ua),
        };
        (0..u64::from(v.size))
            .map(|i| match self.sp.class(v) {
                0 => Value::Const(if i < 8 { (v.offset >> (8 * i)) as u8 } else { 0 }),
                1 => temps.get(&(v.offset + i)).copied().unwrap_or(Value::Junk),
                2 => self.slot.get(&((v.offset + i) as u32)).map_or(Value::Junk, |&k| regs[k]),
                _ => Value::Junk,
            })
            .collect()
    }

    pub(super) fn write(&self, side: Side, v: &VarnodeData, values: &[Value], s: &mut State) {
        let (regs, temps) = match side {
            Side::Twin => (&mut s.b, &mut s.ub),
            Side::Caller => (&mut s.a, &mut s.ua),
        };
        for (b, &x) in (v.offset..).zip(values) {
            match self.sp.class(v) {
                1 => {
                    temps.insert(b, x);
                }
                2 => regs[self.slot[&(b as u32)]] = x,
                _ => {}
            }
        }
    }

    /// Do the two sides hold the same value? Settles the register of a
    /// parameter the twin reads for the first time.
    pub(super) fn equal(&mut self, b: &[Value], a: &[Value]) -> Result<bool, Stop> {
        let mut settled = false;
        let mut same = b.len() == a.len();
        for (&vb, &va) in b.iter().zip(a) {
            match (vb, va) {
                (Value::Param(r), Value::Before(_) | Value::Own(..)) => {
                    self.guess.insert(r, va);
                    settled = true;
                }
                _ => same &= vb == va && vb.is_known(),
            }
        }
        if settled { Err(Stop::Again) } else { Ok(same) }
    }

    /// Do operands `i` of the twin's op and `k` of the caller's agree?
    #[allow(clippy::too_many_arguments)]
    pub(super) fn operand(&mut self, b: &Op, i: usize, a: &Op, k: usize, vb: &[Vec<Value>], va: &[Vec<Value>]) -> Result<bool, Stop> {
        let (bv, av) = (&b.ins[i], &a.ins[k]);
        match (self.sp.class(bv), self.sp.class(av)) {
            (3, 3) => Ok(bv == av),
            (3, _) | (_, 3) => Ok(false),
            _ => self.equal(&vb[i], &va[k]),
        }
    }

    /// Run the pair from op `n.1` in state `s`.
    pub(super) fn follow(&mut self, facts: &mut Facts, n: Node, mut s: State) -> Result<(), Stop> {
        let (b, a) = (self.core[n.0], self.a[self.at[n.0]]);
        let call = b.calls();
        if !call && (facts.touches_stack(b) || facts.touches_stack(a)) {
            return refuse(format!("the copy uses the stack at 0x{:x}", a.addr));
        }
        let mut k = n.1;
        while k < b.ops.len() {
            let (bop, aop) = (&b.ops[k], &a.ops[k]);
            if bop.opc != aop.opc || bop.ins.len() != aop.ins.len() {
                return refuse(format!("the copy differs at 0x{:x}", a.addr));
            }
            // A call's own push of its return address.
            let pushes = |o: &Op| {
                o.out.as_ref().is_some_and(|v| self.sp.is_sp(v))
                    || (o.opc == OpCode::CPUI_STORE && o.ins.get(1).is_some_and(|v| self.sp.is_sp(v)))
            };
            if call && pushes(bop) && pushes(aop) {
                k += 1;
                continue;
            }
            if bop.ins.iter().chain(&aop.ins).any(|v| self.sp.is_sp(v)) {
                return refuse(format!("the copy uses the stack at 0x{:x}", a.addr));
            }
            let vb: Vec<Vec<Value>> = bop.ins.iter().map(|v| self.read(Side::Twin, v, &s)).collect();
            let va: Vec<Vec<Value>> = aop.ins.iter().map(|v| self.read(Side::Caller, v, &s)).collect();
            let node = (n.0 as u32) << 12 | k as u32;
            match bop.opc {
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                    let cond = bop.opc == OpCode::CPUI_CBRANCH;
                    if cond && !self.operand(bop, 1, aop, 1, &vb, &va)? {
                        return refuse(format!("the test at 0x{:x} is not the twin's", a.addr));
                    }
                    let (tb, ta) = (&bop.ins[0], &aop.ins[0]);
                    if self.sp.class(tb) == 0 {
                        let to = (k as u64).wrapping_add(tb.offset) as u32 as usize;
                        if tb.offset != ta.offset || to > b.ops.len() {
                            return refuse(format!("the copy differs at 0x{:x}", a.addr));
                        }
                        if to == b.ops.len() {
                            self.edge(facts, b.next(), a.next(), s.clone())?;
                        } else {
                            self.reach((n.0, to), s.clone());
                        }
                    } else {
                        self.edge(facts, tb.offset, ta.offset, s.clone())?;
                    }
                    if !cond {
                        return Ok(());
                    }
                }
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    let same = if bop.opc == OpCode::CPUI_CALL { bop.ins[0] == aop.ins[0] } else { self.operand(bop, 0, aop, 0, &vb, &va)? };
                    if !same {
                        return refuse(format!("the call at 0x{:x} reaches another function", a.addr));
                    }
                    let target = (bop.opc == OpCode::CPUI_CALL).then(|| bop.ins[0].offset);
                    self.call(facts, a.addr, target, node, &mut s)?;
                }
                OpCode::CPUI_CALLOTHER | OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN | OpCode::CPUI_NEW | OpCode::CPUI_CPOOLREF => {
                    return refuse(format!("an instruction at 0x{:x} the proof does not model", a.addr));
                }
                _ => {
                    let mut same = true;
                    for i in 0..bop.ins.len() {
                        same &= self.operand(bop, i, aop, i, &vb, &va)?;
                    }
                    if !same && bop.ins.len() == 2 && twins::is_commutative(bop.opc) {
                        same = self.operand(bop, 0, aop, 1, &vb, &va)? && self.operand(bop, 1, aop, 0, &vb, &va)?;
                    }
                    let memory = matches!(bop.opc, OpCode::CPUI_LOAD | OpCode::CPUI_STORE)
                        || bop.ins.iter().chain(&aop.ins).chain(&bop.out).chain(&aop.out).any(|v| self.sp.class(v) == 3);
                    if memory && !same {
                        return refuse(format!("the memory access at 0x{:x} is not the twin's", a.addr));
                    }
                    if let (Some(bo), Some(ao)) = (&bop.out, &aop.out) {
                        if self.sp.class(bo) == 3 || self.sp.class(ao) == 3 {
                            if bo != ao {
                                return refuse(format!("the memory access at 0x{:x} is not the twin's", a.addr));
                            }
                        } else {
                            let (fb, fa) = (fold(bop, same_inputs(bop), &vb), fold(aop, same_inputs(aop), &va));
                            let agree = agreement(bop, &vb, &va, same);
                            for v in s.b.iter_mut().chain(&mut s.a).chain(s.ub.values_mut()).chain(s.ua.values_mut()) {
                                if matches!(v, Value::Def(m, _) if *m == node) {
                                    *v = Value::Junk;
                                }
                            }
                            let stale = |v: Value| if matches!(v, Value::Def(m, _) if m == node) { Value::Junk } else { v };
                            let fill = |f: Vec<Option<Value>>| -> Vec<Value> {
                                f.into_iter()
                                    .enumerate()
                                    .map(|(i, v)| match v {
                                        // A copy from fixed memory reads as junk here.
                                        Some(v) if !memory => stale(v),
                                        _ if agree[i] => Value::Def(node, i as u32),
                                        _ => Value::Junk,
                                    })
                                    .collect()
                            };
                            let (fb, fa) = (fill(fb), fill(fa));
                            self.write(Side::Twin, bo, &fb, &mut s);
                            self.write(Side::Caller, ao, &fa, &mut s);
                        }
                    }
                }
            }
            k += 1;
        }
        if b.falls != a.falls {
            return refuse(format!("the call at 0x{:x} returns on one side only", a.addr));
        }
        if b.falls {
            self.edge(facts, b.next(), a.next(), s)?;
        }
        Ok(())
    }

    /// Both sides call `g` (`None`: through an equal pointer), the region at `at`.
    /// Each register the callee reads, or may read when nothing tells its
    /// parameters, must hold one value on both sides or on neither.
    fn call(&mut self, facts: &mut Facts, at: u64, g: Option<u64>, node: u32, s: &mut State) -> Result<(), Stop> {
        let callee = facts.callee(g.unwrap_or(u64::MAX), 1);
        for (i, r) in self.bytes.clone().into_iter().enumerate().filter(|(_, r)| callee.reads.contains((*r).into())) {
            let (b, a) = (s.b[i], s.a[i]);
            if !callee.exact && matches!(b, Value::Private | Value::Gone) {
                // AL counts a variable list's vector registers: the twin has none.
                let empty = self.regs.rax.contains(r.into()) || match a {
                    Value::Gone => true,
                    Value::Before(x) => x == r && !self.held.contains(r.into()),
                    _ => false,
                };
                if !empty {
                    return refuse(format!("the call at 0x{at:x} may read {}, which the copy sets and the twin does not", register_name(facts.arch, facts.regs, r.into())));
                }
            } else if !self.equal(&[b], &[a])? {
                let reads = if callee.exact { "takes" } else { "may read" };
                return refuse(format!("the call at 0x{at:x} {reads} {}, where the copy does not hold the twin's value", register_name(facts.arch, facts.regs, r.into())));
            }
        }
        for (i, &r) in self.bytes.iter().enumerate() {
            let b = u64::from(r);
            for v in [&mut s.b[i], &mut s.a[i]] {
                if matches!(v, Value::Def(m, _) if *m == node) {
                    *v = Value::Junk;
                }
            }
            // A register the callee is seen to leave alone keeps its value.
            if !callee.writes.contains(b) {
                continue;
            }
            if self.regs.results.contains(b) {
                (s.b[i], s.a[i]) = (Value::Def(node, r), Value::Def(node, r));
            } else if self.regs.scratch.contains(b) {
                (s.b[i], s.a[i]) = (Value::Gone, Value::Gone);
            }
        }
        Ok(())
    }
}

/// The register that holds byte `b`.
pub(super) fn register_name(arch: &Architecture, regs: &Regs, b: u64) -> String {
    let named = |(b, size)| arch.translate().get_register_name(&regs.space, b, size);
    let name = [(b, 1), (b & !7, 8)].map(named).into_iter().find(|n| !n.is_empty());
    name.unwrap_or_else(|| format!("the register at 0x{b:x}"))
}

/// The values of two states that meet at node `id`: bytes that held equal
/// values in both still do.
pub(super) fn meet(id: u32, x: &State, y: &State) -> State {
    let mut names: HashMap<(Value, Value), u32> = HashMap::new();
    let mut count = 0u32;
    let mut join = |p: Value, q: Value| -> Value {
        count += 1;
        match (p, q) {
            (Value::Const(_) | Value::Before(_) | Value::Own(..) | Value::Private | Value::Gone | Value::Param(_), _) if p == q => p,
            (Value::Private, Value::Gone) | (Value::Gone, Value::Private) => Value::Gone,
            _ if !p.is_known() || !q.is_known() => Value::Junk,
            _ => Value::Meet(id, *names.entry((p, q)).or_insert(count)),
        }
    };
    let mut out = State::default();
    out.b = x.b.iter().zip(&y.b).map(|(p, q)| join(*p, *q)).collect();
    out.a = x.a.iter().zip(&y.a).map(|(p, q)| join(*p, *q)).collect();
    for (o, p, q) in [(&mut out.ub, &x.ub, &y.ub), (&mut out.ua, &x.ua, &y.ua)] {
        *o = p.iter().filter_map(|(k, v)| q.get(k).map(|w| (*k, join(*v, *w)))).collect();
    }
    out
}
