//! (kuna `vftableshape`) What a function does to the object it is passed in the
//! `this` register ([`Effect`]): the bytes it writes, the vftable addresses it
//! stores there, and whether its first word holds one at every return.
//!
//! Every path of the function is followed, through the functions it passes the
//! object on to. What cannot be followed (an indirect or imported call, an
//! undecoded instruction, a jump through a table, more than [`MAX_INSNS`]
//! instructions) or puts the object's address anywhere but the function's own
//! frame makes the effect `opaque`: more may happen to the object than it says.
//! A call nothing follows makes it `blind`, whatever that call is passed.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_decomp::fspec::effect_type;
use kuna_decomp::kuna_vftabletype::Effect;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use super::kuna_itaniumctors::{is_constant, key_of, truncate, Key, Ops, Walker};
use crate::listing::Listing;

/// The most instructions of one function followed.
const MAX_INSNS: usize = 4000;
/// The deepest chain of calls followed.
const MAX_DEPTH: usize = 12;
/// The most separate writes one effect lists before it counts as writing anywhere.
const MAX_WRITES: usize = 64;
/// The outgoing stack words read for the object's address at a call.
const STACK_ARGS: i64 = 8;
/// A write at an offset the function computes.
const ANYWHERE: (i64, i64) = (i64::MIN, i64::MAX);

/// What a register or frame slot holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Val {
    Const(u64),
    /// The address of one of several tables.
    Table,
    /// The object's address plus a byte offset.
    This(i64),
    /// A value computed from the object's address in some other way.
    Near,
    /// The entry stack pointer plus a byte offset.
    Sp(i64),
}

impl Val {
    fn object(self) -> bool {
        matches!(self, Val::This(_) | Val::Near)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    regs: BTreeMap<Key, Val>,
    frame: BTreeMap<(i64, u32), Val>,
    /// The slots of the table the object's first word points at, the fewest of
    /// several, where a path stored one.
    head: Option<usize>,
}

fn join_maps<K: Ord + Copy>(a: &mut BTreeMap<K, Val>, b: &BTreeMap<K, Val>, table: &dyn Fn(Val) -> bool) {
    let keys: BTreeSet<K> = a.keys().chain(b.keys()).copied().collect();
    for k in keys {
        let (x, y) = (a.get(&k).copied(), b.get(&k).copied());
        if x == y {
            continue;
        }
        if x.is_some_and(Val::object) || y.is_some_and(Val::object) {
            a.insert(k, Val::Near);
        } else if x.is_some_and(table) || y.is_some_and(table) {
            a.insert(k, Val::Table);
        } else {
            a.remove(&k);
        }
    }
}

impl State {
    fn join(&mut self, other: &State, table: &dyn Fn(Val) -> bool) {
        join_maps(&mut self.regs, &other.regs, table);
        join_maps(&mut self.frame, &other.frame, table);
        self.head = self.head.zip(other.head).map(|(a, b)| a.min(b));
    }

    fn value(&self, vn: &VarnodeData) -> Option<Val> {
        if is_constant(vn) {
            return Some(Val::Const(vn.offset));
        }
        let (space, off, size) = key_of(vn)?;
        if let Some(v) = self.regs.get(&(space, off, size)) {
            return Some(*v);
        }
        let over = |k: &Key| k.0 == space && k.1 < off + u64::from(size) && off < k.1 + u64::from(k.2);
        self.regs.iter().any(|(k, v)| v.object() && over(k)).then_some(Val::Near)
    }

    fn set(&mut self, vn: &VarnodeData, v: Option<Val>) {
        let Some((space, off, size)) = key_of(vn) else { return };
        self.regs.retain(|k, _| k.0 != space || k.1 >= off + u64::from(size) || off >= k.1 + u64::from(k.2));
        if let Some(v) = v {
            self.regs.insert((space, off, size), v);
        }
    }

    fn load_frame(&self, at: i64, size: u32) -> Option<Val> {
        if let Some(v) = self.frame.get(&(at, size)) {
            return Some(*v);
        }
        let over = |k: &(i64, u32)| k.0 < at + i64::from(size) && at < k.0 + i64::from(k.1);
        self.frame.iter().any(|(k, v)| v.object() && over(k)).then_some(Val::Near)
    }

    fn store_frame(&mut self, at: i64, size: u32, v: Option<Val>) {
        self.frame.retain(|k, _| k.0 >= at + i64::from(size) || at >= k.0 + i64::from(k.1));
        if let Some(v) = v {
            self.frame.insert((at, size), v);
        }
    }
}

/// An effect, the ranges of the object's offsets written, and the stack pointer's
/// distance from entry at the return.
#[derive(Clone, Debug)]
struct Summary {
    effect: Effect,
    writes: Vec<(i64, i64)>,
    pops: Option<i64>,
}

impl Summary {
    fn opaque() -> Summary {
        Summary { effect: Effect { opaque: true, blind: true, ..Effect::default() }, writes: Vec::new(), pops: None }
    }
}

/// Where control goes after one instruction.
#[derive(Default)]
struct Flow {
    /// The states that leave for another address of the function.
    to: Vec<(u64, State)>,
    /// The state that falls through, `None` after a jump or return.
    next: Option<State>,
}

/// The effects of an image's functions, each computed once.
pub(super) struct Effects<'a> {
    walker: &'a Walker<'a>,
    listing: &'a Listing,
    /// Each recovered table and its slot count.
    tables: &'a BTreeMap<u64, usize>,
    /// Every address that may be a table's.
    maybe: BTreeSet<u64>,
    ptr: u32,
    done: RefCell<BTreeMap<u64, Option<Rc<Summary>>>>,
}

/// What one function's paths do besides moving its state.
#[derive(Default)]
struct Tally {
    effect: Effect,
    writes: Vec<(i64, i64)>,
    /// The first word and the stack pointer at the returns seen.
    exit: Option<(Option<usize>, Option<i64>)>,
}

impl Tally {
    fn write(&mut self, range: (i64, i64)) {
        if !self.writes.contains(&ANYWHERE) && !self.writes.contains(&range) {
            self.writes.push(range);
        }
        if self.writes.len() > MAX_WRITES {
            self.writes = vec![ANYWHERE];
        }
    }
}

impl<'a> Effects<'a> {
    pub(super) fn new(
        walker: &'a Walker<'a>,
        listing: &'a Listing,
        tables: &'a BTreeMap<u64, usize>,
        maybe: BTreeSet<u64>,
        ptr: u64,
    ) -> Self {
        Effects { walker, listing, tables, maybe, ptr: ptr as u32, done: RefCell::default() }
    }

    /// What the function at `f` does to the object it is passed.
    pub(super) fn of(&self, f: u64) -> Effect {
        self.summary(f, 0).effect.clone()
    }

    /// The functions the one at `f` calls directly, as far as it can be read.
    pub(super) fn callees(&self, f: u64) -> BTreeSet<u64> {
        let (mut out, mut seen, mut work) = (BTreeSet::new(), BTreeSet::new(), vec![f]);
        while let Some(at) = work.pop().filter(|_| seen.len() < MAX_INSNS) {
            if !seen.insert(at) {
                continue;
            }
            let Some((ops, len)) = self.walker.lift(at).filter(|i| i.1 > 0) else { continue };
            let mut falls = true;
            for (opc, _, ins) in &ops {
                let target = ins.first().filter(|t| !is_constant(t)).map(|t| t.offset);
                match opc {
                    OpCode::CPUI_CALL => out.extend(target),
                    OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCH => {
                        let (leave, stay): (Vec<u64>, Vec<u64>) = target.iter().partition(|&&t| self.leaves(f, t));
                        out.extend(leave);
                        work.extend(stay);
                        falls &= *opc == OpCode::CPUI_CBRANCH || target.is_none();
                    }
                    OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN => falls = false,
                    _ => {}
                }
            }
            if falls {
                work.push(at + len);
            }
        }
        out
    }

    fn summary(&self, f: u64, depth: usize) -> Rc<Summary> {
        if let Some(s) = self.done.borrow().get(&f) {
            return s.clone().unwrap_or_else(|| Rc::new(Summary::opaque()));
        }
        if depth > MAX_DEPTH {
            return Rc::new(Summary::opaque());
        }
        self.done.borrow_mut().insert(f, None);
        let s = Rc::new(self.follow(f, depth).unwrap_or_else(Summary::opaque));
        self.done.borrow_mut().insert(f, Some(Rc::clone(&s)));
        s
    }

    fn follow(&self, f: u64, depth: usize) -> Option<Summary> {
        let (code, leaders) = self.lift(f)?;
        let Tally { mut effect, writes, exit } = self.paths(f, depth, &code, &leaders)?;
        let (head, pops) = exit?;
        effect.leaves = head;
        Some(Summary { effect, writes, pops })
    }

    /// Lift every instruction the function reaches, and the addresses a jump
    /// goes to.
    #[allow(clippy::type_complexity)]
    fn lift(&self, f: u64) -> Option<(BTreeMap<u64, (Ops, u64)>, BTreeSet<u64>)> {
        let mut code = BTreeMap::new();
        let mut leaders = BTreeSet::from([f]);
        let mut work = vec![f];
        while let Some(at) = work.pop() {
            if code.contains_key(&at) {
                continue;
            }
            if code.len() >= MAX_INSNS {
                return None;
            }
            let (ops, len) = self.walker.lift(at).filter(|i| i.1 > 0)?;
            let mut falls = true;
            for (opc, _, ins) in &ops {
                let target = ins.first().filter(|t| !is_constant(t)).map(|t| t.offset);
                match opc {
                    OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCH => {
                        if let Some(t) = target.filter(|&t| !self.leaves(f, t)) {
                            leaders.insert(t);
                            work.push(t);
                        }
                        falls &= *opc == OpCode::CPUI_CBRANCH || target.is_none();
                    }
                    OpCode::CPUI_BRANCHIND => return None,
                    OpCode::CPUI_RETURN => falls = false,
                    _ => {}
                }
            }
            // A jump some path of the instruction skips.
            falls |= ops.iter().any(|(o, _, ins)| *o == OpCode::CPUI_CBRANCH && ins.first().is_some_and(is_constant));
            if falls {
                work.push(at + len);
            }
            code.insert(at, (ops, len));
        }
        Some((code, leaders))
    }

    /// Is a jump from `f` to `t` a tail call?
    fn leaves(&self, f: u64, t: u64) -> bool {
        t != f && self.listing.function_at(t).is_some()
    }

    fn paths(
        &self,
        f: u64,
        depth: usize,
        code: &BTreeMap<u64, (Ops, u64)>,
        leaders: &BTreeSet<u64>,
    ) -> Option<Tally> {
        let mut tally = Tally::default();
        let mut start = State { regs: BTreeMap::new(), frame: BTreeMap::new(), head: None };
        start.regs.insert(self.walker.sp, Val::Sp(0));
        start.regs.insert(self.walker.this_reg?, Val::This(0));
        let mut states = BTreeMap::from([(f, start)]);
        let mut work = BTreeSet::from([f]);
        let mut budget = MAX_INSNS * 8;
        while let Some(leader) = work.pop_first() {
            let mut at = leader;
            let mut st = states.get(&leader)?.clone();
            loop {
                budget = budget.checked_sub(1)?;
                let (ops, len) = code.get(&at)?;
                let flow = self.step(f, st, ops, depth, &mut tally)?;
                let next = at + len;
                let falls = flow.next.map(|s| (next, s));
                let through = falls.as_ref().filter(|(n, _)| !leaders.contains(n)).is_some();
                let (on, jumps) = if through { (falls, flow.to) } else { (None, flow.to.into_iter().chain(falls).collect()) };
                for (to, s) in jumps {
                    let merged = match states.get(&to) {
                        Some(old) => {
                            let mut m = old.clone();
                            m.join(&s, &|v| self.is_table(v));
                            if m == *old {
                                continue;
                            }
                            m
                        }
                        None => s,
                    };
                    states.insert(to, merged);
                    work.insert(to);
                }
                let Some((n, s)) = on else { break };
                (at, st) = (n, s);
            }
        }
        Some(tally)
    }

    /// Run one instruction. `None` when its control flow cannot be followed.
    fn step(&self, f: u64, mut st: State, ops: &Ops, depth: usize, tally: &mut Tally) -> Option<Flow> {
        let mut flow = Flow::default();
        // The states a branch inside the instruction skips ahead with, by the
        // operation it lands on.
        let mut skipped: BTreeMap<usize, State> = BTreeMap::new();
        let mut ended = false;
        for (i, (opc, out, ins)) in ops.iter().enumerate() {
            if let Some(s) = skipped.remove(&i) {
                if ended {
                    st = s;
                    ended = false;
                } else {
                    st.join(&s, &|v| self.is_table(v));
                }
            }
            if ended {
                continue;
            }
            match opc {
                OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCH => {
                    let t = ins.first()?;
                    if is_constant(t) {
                        // Relative to this operation; only forward ones are followed.
                        let by = signed(t.offset, t.size);
                        let to = usize::try_from(by).ok().filter(|&n| n > 0)? + i;
                        match skipped.get_mut(&to) {
                            Some(s) => s.join(&st, &|v| self.is_table(v)),
                            None => {
                                skipped.insert(to, st.clone());
                            }
                        }
                    } else if self.leaves(f, t.offset) {
                        let mut s = st.clone();
                        self.call(&mut s, Some(t.offset), depth, tally, true);
                        let pops = self.sp(&s);
                        self.exit(tally, s.head, pops);
                    } else {
                        flow.to.push((t.offset, st.clone()));
                    }
                    ended = *opc == OpCode::CPUI_BRANCH;
                }
                OpCode::CPUI_BRANCHIND => return None,
                OpCode::CPUI_RETURN => {
                    let pops = self.sp(&st);
                    self.exit(tally, st.head, pops);
                    ended = true;
                }
                OpCode::CPUI_CALL => {
                    let target = ins.first().filter(|t| !is_constant(t)).map(|t| t.offset);
                    self.call(&mut st, target, depth, tally, false);
                }
                OpCode::CPUI_CALLIND => self.call(&mut st, None, depth, tally, false),
                OpCode::CPUI_STORE => {
                    let (addr, v) = (ins.get(1)?, ins.get(2)?);
                    let value = st.value(v);
                    self.store(&mut st, addr, v.size, value, tally);
                }
                _ => self.compute(&mut st, *opc, out.as_ref(), ins, tally),
            }
        }
        for s in skipped.into_values() {
            if ended {
                st = s;
                ended = false;
            } else {
                st.join(&s, &|v| self.is_table(v));
            }
        }
        if ended {
            return Some(flow);
        }
        flow.next = Some(st);
        Some(flow)
    }

    fn sp(&self, st: &State) -> Option<i64> {
        match st.regs.get(&self.walker.sp) {
            Some(Val::Sp(o)) => Some(*o),
            _ => None,
        }
    }

    fn exit(&self, tally: &mut Tally, head: Option<usize>, pops: Option<i64>) {
        tally.exit = Some(match tally.exit {
            Some((h, p)) => (h.zip(head).map(|(a, b)| a.min(b)), p.filter(|_| p == pops)),
            None => (head, pops),
        });
    }

    /// May the value be a table's address?
    fn is_table(&self, v: Val) -> bool {
        v == Val::Table || matches!(v, Val::Const(c) if self.maybe.contains(&c))
    }

    fn store(&self, st: &mut State, addr: &VarnodeData, size: u32, value: Option<Val>, tally: &mut Tally) {
        match st.value(addr) {
            Some(Val::Sp(at)) => st.store_frame(at, size, value),
            Some(Val::This(at)) => {
                // A pointer inside the object to a later part of it never
                // reaches its first word.
                tally.effect.opaque |= match value {
                    Some(Val::This(o)) => o < i64::from(self.ptr),
                    v => v == Some(Val::Near),
                };
                tally.write((at, at.saturating_add(i64::from(size))));
                if value.is_some_and(|v| self.is_table(v)) && !tally.effect.tables.contains(&at) {
                    tally.effect.tables.push(at);
                }
                if at < i64::from(self.ptr) && at.saturating_add(i64::from(size)) > 0 {
                    let whole = at == 0 && size == self.ptr;
                    st.head = match value {
                        Some(Val::Const(t)) if whole => self.tables.get(&t).copied(),
                        _ => None,
                    };
                }
            }
            Some(Val::Near) => {
                tally.effect.opaque |= value.is_some_and(Val::object);
                tally.writes = vec![ANYWHERE];
            }
            _ => {
                tally.effect.opaque |= value.is_some_and(Val::object);
                tally.effect.builds |= value.is_some_and(|v| self.is_table(v));
            }
        }
    }

    fn compute(&self, st: &mut State, opc: OpCode, out: Option<&VarnodeData>, ins: &[VarnodeData], tally: &mut Tally) {
        let of = |i: usize| ins.get(i).and_then(|v| st.value(v));
        let size = ins.first().map_or(8, |v| v.size);
        let signed = |c: u64| signed(c, size);
        let value = match opc {
            OpCode::CPUI_COPY => of(0),
            OpCode::CPUI_INT_ZEXT => match of(0) {
                Some(Val::This(_)) => Some(Val::Near),
                v => v.filter(|v| !matches!(v, Val::Sp(_))),
            },
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
                let sub = opc == OpCode::CPUI_INT_SUB;
                let by = |c: u64| if sub { signed(c).wrapping_neg() } else { signed(c) };
                match (of(0), of(1)) {
                    (Some(Val::Const(a)), Some(Val::Const(b))) => {
                        let r = if sub { a.wrapping_sub(b) } else { a.wrapping_add(b) };
                        Some(Val::Const(truncate(r, size.saturating_mul(8))))
                    }
                    (Some(Val::This(o)), Some(Val::Const(c))) => Some(Val::This(o.wrapping_add(by(c)))),
                    (Some(Val::Sp(o)), Some(Val::Const(c))) => Some(Val::Sp(o.wrapping_add(by(c)))),
                    (Some(Val::Const(c)), Some(Val::This(o))) if !sub => Some(Val::This(o.wrapping_add(signed(c)))),
                    (Some(Val::Const(c)), Some(Val::Sp(o))) if !sub => Some(Val::Sp(o.wrapping_add(signed(c)))),
                    (a, b) => [a, b].into_iter().flatten().any(Val::object).then_some(Val::Near),
                }
            }
            OpCode::CPUI_LOAD => match of(1) {
                Some(Val::Sp(at)) => st.load_frame(at, out.map_or(0, |o| o.size)),
                _ => None,
            },
            // A comparison or test of the address says nothing of where it is.
            _ if out.is_some_and(|o| o.size == 1) => None,
            _ => (0..ins.len()).filter_map(of).any(Val::object).then_some(Val::Near),
        };
        if opc == OpCode::CPUI_CALLOTHER && (0..ins.len()).filter_map(of).any(Val::object) {
            tally.effect.opaque = true;
        }
        let Some(out) = out else { return };
        let memory = out.space.as_ref().is_some_and(|s| {
            self.walker.ctx.arch.manage().get_default_code_space().is_some_and(|c| c.get_index() == s.get_index())
        });
        if memory {
            tally.effect.opaque |= value.is_some_and(Val::object);
            tally.effect.builds |= value.is_some_and(|v| self.is_table(v));
            return;
        }
        st.set(out, value);
    }

    /// A call to `target`, or a jump to it as the function's last act (`tail`).
    fn call(&self, st: &mut State, target: Option<u64>, depth: usize, tally: &mut Tally, tail: bool) {
        let ptr = i64::from(self.ptr);
        let this = self.walker.this_reg.and_then(|k| st.regs.get(&k).copied());
        let callee = target.map(|t| self.summary(t, depth + 1));
        let sp = self.sp(st);
        // The object's address in any place an argument goes but `this`. A frame
        // address may lead to it too, where the frame holds it.
        let held = st.frame.values().any(|v| v.object());
        let shadow = if ptr == 8 { 4 * ptr } else { 0 };
        let outgoing = sp.map(|s| s + ptr + shadow..s + ptr + shadow + STACK_ARGS * ptr);
        let on_stack = match &outgoing {
            Some(range) => st.frame.iter().any(|(k, v)| v.object() && range.contains(&k.0)),
            None => held,
        };
        let skip = [Some(self.walker.sp), self.walker.this_reg, self.walker.ret_reg];
        let in_register = st.regs.iter().any(|(k, v)| {
            !skip.contains(&Some(*k)) && self.clobbered(k) && (v.object() || held && matches!(v, Val::Sp(_)))
        });
        let frame = held && matches!(this, Some(Val::Sp(_)));
        // A jump out of the middle of a frame is no tail call.
        let inside = sp != Some(0) || st.regs.iter().any(|(k, v)| v.object() && !skip.contains(&Some(*k)));
        let passed = if tail { inside } else { on_stack || in_register || frame };
        tally.effect.opaque |= passed;
        tally.effect.blind |= callee.as_ref().is_none_or(|c| c.effect.blind);
        match (this, &callee) {
            (Some(Val::This(d)), Some(c)) => {
                let e = &c.effect;
                tally.effect.opaque |= e.opaque;
                for &(lo, hi) in &c.writes {
                    let moved = (lo.saturating_add(d), hi.saturating_add(d));
                    tally.write(if (lo, hi) == ANYWHERE { ANYWHERE } else { moved });
                }
                for at in e.tables.iter().map(|t| t + d) {
                    if !tally.effect.tables.contains(&at) {
                        tally.effect.tables.push(at);
                    }
                }
                let over = |&(lo, hi): &(i64, i64)| lo < ptr - d && -d < hi;
                if d == 0 && e.leaves.is_some() {
                    st.head = e.leaves;
                } else if !e.tables.contains(&-d) && c.writes.iter().any(|w| *w != ANYWHERE && over(w)) {
                    st.head = None;
                }
            }
            (Some(v), _) if v.object() => tally.effect.opaque = true,
            _ => {}
        }
        // A table stored in an object that is not this one, nor of this frame.
        let elsewhere = !matches!(this, Some(Val::This(_) | Val::Near | Val::Sp(_)));
        tally.effect.builds |= callee.as_ref().is_some_and(|c| c.effect.builds || elsewhere && !c.effect.tables.is_empty());
        st.regs.retain(|k, _| !self.clobbered(k));
        // Only a callee that is known says how much a 32-bit call pops.
        let pops = callee.as_ref().and_then(|c| c.pops).or((ptr == 8).then_some(self.walker.extrapop));
        let sp = sp.zip(pops).map(|(s, p)| s + p);
        st.frame.retain(|k, _| sp.is_none_or(|s| k.0 >= s));
        match sp {
            Some(s) => st.regs.insert(self.walker.sp, Val::Sp(s)),
            None => st.regs.remove(&self.walker.sp),
        };
    }

    /// May a call change the register?
    fn clobbered(&self, &(space, off, size): &Key) -> bool {
        let arch = self.walker.ctx.arch;
        let (Some(model), Some(spc)) = (arch.default_fp(), arch.manage().get_space(space as i32)) else { return true };
        if spc.get_type() == spacetype::IPTR_INTERNAL {
            return false;
        }
        model.has_effect(&Address::new(Rc::clone(spc), off), size as i32) != effect_type::UNAFFECTED
    }
}

fn signed(v: u64, size: u32) -> i64 {
    let shift = 64 - size.saturating_mul(8).clamp(1, 64);
    ((v << shift) as i64) >> shift
}
