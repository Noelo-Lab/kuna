//! (kuna) Whether the targets of a table jump are blocks of the jumping function.
//!
//! A range-checked jump through a table is a switch or a table of tail calls, and
//! the gap walk accepts the case blocks of the first and the handlers of the
//! second alike. Two facts only a switch shows tell them apart
//! ([`Frames::shares_body`]), both read from the code of the jumping function up
//! to the jump and of one target:
//!
//! - **It ends the function's frame.** At the jump the stack pointer is off its
//!   value at the entry, and a path through the target brings it back exactly at
//!   a return. A tail call is made after the frame is torn down, and a function
//!   leaves the stack as it found it.
//! - **It goes back before the jump.** A path through the target branches to an
//!   address between the entry and the jump that the function's own path to the
//!   jump runs through: the loop around the switch. The address must be shown to
//!   be the function's own ([`Edge::own`]): a dispatcher that only tail calls
//!   reach is in no function list, so it counts as code of the function before
//!   it, and its handlers tail-call it as a loop's blocks go back.
//!
//! Neither fact holding proves nothing: a function without a frame dispatches to
//! its blocks and to other functions in the same way.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::Translate;

use super::xrefs::{decode, FullCapture, FullOp};

/// The instructions one path search may read.
const MAX_INSNS: usize = 4000;

/// A stack address: how far it is above the stack pointer at the entry, or an
/// aligned copy of one (`and esp,-16`), whose distance is not known.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slot {
    At(i64),
    Aligned,
}

/// The registers and temporaries that hold a stack address, by space, offset and
/// size.
type State = Vec<((i32, u64, u32), Slot)>;

/// What a call leaves the stack pointer at, relative to its value before the
/// call instruction pushed its return address.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Abi {
    /// The call pushes nothing.
    Link,
    /// The call pushes an address of this size; a callee that is not decoded is
    /// taken to pop just that (`true`) or an unknown amount of arguments too.
    Push(i64, bool),
}

/// What a path takes a call for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Calls {
    /// It returns, and a callee whose return is not found pops what [`Abi`] says.
    Return,
    /// The path ends at it, as another function may follow a call that does not
    /// return, unless the callee is seen to return, at most this many calls deep.
    Seen(u8),
}

/// How many calls deep a callee is read to see that it returns.
const MAX_CALL_DEPTH: u8 = 8;

/// The stack model of one image.
pub(super) struct Frames<'a> {
    translate: &'a dyn Translate,
    code_space: &'a Rc<AddrSpace>,
    exec: &'a [(u64, u64)],
    preserved: &'a [(u64, u64)],
    continues: &'a dyn Fn(u64) -> bool,
    sp: VarnodeData,
    abi: Abi,
    /// The argument bytes each callee pops, by whether its return must be seen.
    purges: HashMap<(u64, bool), Option<i64>>,
}

/// One instruction run over a state.
struct Ran {
    len: u32,
    before: State,
    after: State,
    branches: Vec<u64>,
    calls: Vec<u64>,
    is_call: bool,
    returns: bool,
    falls: bool,
    /// It jumps to the next instruction, which `falls` covers as well.
    jumps_next: bool,
}

/// One step of a function's code towards a table jump.
struct Edge {
    from: u64,
    /// The step stays in the function. A fall-through does, unless a call before
    /// it does not return; so does a branch made while the stack pointer is off
    /// its value at the entry. Any other branch, conditional ones included, can
    /// be a tail call.
    own: bool,
}

impl<'a> Frames<'a> {
    /// `None` where the stack pointer or a call's effect on it is not modelled.
    /// `continues` says whether the call at an address returns.
    pub(super) fn new(
        file: &object::File,
        arch: &Architecture,
        translate: &'a dyn Translate,
        code_space: &'a Rc<AddrSpace>,
        exec: &'a [(u64, u64)],
        preserved: &'a [(u64, u64)],
        continues: &'a dyn Fn(u64) -> bool,
    ) -> Option<Self> {
        use object::{Architecture as A, Object};
        let abi = match file.architecture() {
            A::I386 => Abi::Push(4, file.format() == object::BinaryFormat::Elf),
            A::X86_64 => Abi::Push(8, true),
            A::Arm | A::Aarch64 | A::Mips | A::Mips64 | A::PowerPc | A::PowerPc64 | A::Riscv32 | A::Riscv64
            | A::LoongArch64 => Abi::Link,
            _ => return None,
        };
        let sp = arch.manage().get_stack_space()?.get_spacebase(0).ok()?;
        let sp = VarnodeData { space: sp.space, offset: sp.offset, size: sp.size };
        Some(Frames { translate, code_space, exec, preserved, continues, sp, abi, purges: HashMap::new() })
    }

    /// Whether some target in `cases` of the table jump at `jump` is a block of
    /// the function at `entry`, which holds the jump.
    pub(super) fn shares_body(&mut self, entry: u64, jump: u64, cases: &[u64]) -> bool {
        // A wrong height on i386 makes a tail call look like a branch of the function's
        // own, so a way past calls that are seen to return is preferred there.
        let proven = matches!(self.abi, Abi::Push(4, _)).then(|| self.reach(entry, jump, Calls::Seen(MAX_CALL_DEPTH)));
        let reached = proven.flatten().or_else(|| self.reach(entry, jump, Calls::Return));
        let Some((state, body)) = reached else { return false };
        let framed = matches!(self.sp_of(&state), Some(slot) if slot != Slot::At(0));
        let mut seen = HashSet::new();
        cases.iter().any(|&case| {
            seen.insert(case)
                && self.search(case, entry, state.clone(), |ran, balanced| {
                    (framed && ran.returns && balanced)
                        || ran.branches.iter().any(|&to| to > entry && to <= jump && body.contains(&to))
                })
        })
    }

    /// The state after the jump at `jump` on a static path from `entry`, and the
    /// addresses on the way to it that are shown to be the function's own.
    fn reach(&mut self, entry: u64, jump: u64, calls: Calls) -> Option<(State, HashSet<u64>)> {
        let start = vec![(self.key(&self.sp)?, Slot::At(0))];
        let mut found = None;
        let mut edges: HashMap<u64, Vec<Edge>> = HashMap::new();
        let sp = self.key(&self.sp)?;
        let continues = self.continues;
        self.walk(&[entry], start, None, calls, |at, ran, next| {
            let framed = ran.after.iter().any(|&(k, slot)| k == sp && slot != Slot::At(0));
            let after = at.wrapping_add(u64::from(ran.len));
            for &to in next {
                let falls = to == after && !ran.jumps_next && (!ran.is_call || continues(at));
                edges.entry(to).or_default().push(Edge { from: at, own: framed && !ran.is_call || falls });
            }
            if at == jump {
                found = Some(ran.after.clone());
            }
            false
        });
        let state = found?;
        let mut path = HashSet::from([jump]);
        let mut work = vec![jump];
        while let Some(at) = work.pop() {
            for edge in edges.get(&at).into_iter().flatten() {
                if path.insert(edge.from) {
                    work.push(edge.from);
                }
            }
        }
        let mut own: HashMap<u64, Vec<u64>> = HashMap::new();
        for (&to, from) in &edges {
            for edge in from.iter().filter(|edge| edge.own) {
                own.entry(edge.from).or_default().push(to);
            }
        }
        let mut body = closure(&own, &[entry]);
        body.retain(|at| path.contains(at));
        Some((state, body))
    }

    /// Whether `done(instruction, balanced)` holds for one on a static path from
    /// `at` that does not go on through `entry`, where `balanced` says the stack
    /// pointer is the entry's at a return.
    fn search(&mut self, at: u64, entry: u64, state: State, done: impl Fn(&Ran, bool) -> bool) -> bool {
        let sp = self.key(&self.sp);
        let pushes = matches!(self.abi, Abi::Push(..));
        self.walk(&[at], state, Some(entry), Calls::Return, |_, ran, _| {
            let state = if pushes { &ran.before } else { &ran.after };
            let balanced = state.iter().any(|&(k, slot)| Some(k) == sp && slot == Slot::At(0));
            done(ran, balanced)
        })
    }

    /// The code that `cases`, blocks of the function at `entry` that the jump at
    /// `jump` leads to, run into inside that function: by falling through, and by
    /// branches made while the stack pointer is off its value at the entry. Both
    /// the way to the jump and the way from it pass only calls that are seen to
    /// return, so no other function's code and no wrong stack height gets in.
    pub(super) fn case_code(&mut self, entry: u64, jump: u64, cases: &[u64]) -> HashSet<u64> {
        let calls = Calls::Seen(MAX_CALL_DEPTH);
        let (Some((state, _)), Some(sp)) = (self.reach(entry, jump, calls), self.key(&self.sp)) else {
            return HashSet::new();
        };
        let mut own: HashMap<u64, Vec<u64>> = HashMap::new();
        self.walk(cases, state, Some(entry), calls, |at, ran, next| {
            let framed = !ran.is_call && ran.after.iter().any(|&(k, slot)| k == sp && slot != Slot::At(0));
            let falls = (ran.falls && !ran.jumps_next).then(|| at.wrapping_add(u64::from(ran.len)));
            own.entry(at).or_default().extend(next.iter().copied().filter(|&to| framed || Some(to) == falls));
            false
        });
        closure(&own, cases)
    }

    /// Run each instruction reached from `starts` but `barred` once, until
    /// `visit(address, instruction, successors)` says to stop, which is then the
    /// result.
    fn walk(
        &mut self,
        starts: &[u64],
        state: State,
        barred: Option<u64>,
        calls: Calls,
        mut visit: impl FnMut(u64, &Ran, &[u64]) -> bool,
    ) -> bool {
        let mut seen: HashSet<u64> = barred.into_iter().collect();
        let mut work: Vec<(u64, State)> = starts.iter().map(|&at| (at, state.clone())).collect();
        let mut cap = FullCapture::default();
        while let Some((at, state)) = work.pop() {
            if seen.len() >= MAX_INSNS || !self.executable(at) || !seen.insert(at) {
                continue;
            }
            let Some(mut ran) = self.run(at, state, &mut cap) else { continue };
            if ran.is_call {
                self.return_from_call(&mut ran, calls);
            }
            let mut next = ran.branches.clone();
            next.extend(ran.falls.then(|| at.wrapping_add(u64::from(ran.len))));
            if visit(at, &ran, &next) {
                return true;
            }
            work.extend(next.into_iter().map(|to| (to, ran.after.clone())));
        }
        false
    }

    /// Keep what a call preserves and give the stack pointer its value after it,
    /// or end the path there when `calls` asks to see the callee return and it is not.
    fn return_from_call(&mut self, ran: &mut Ran, calls: Calls) {
        let Some(sp) = self.key(&self.sp) else { return };
        let pushed = match self.abi {
            Abi::Link => 0,
            Abi::Push(address, _) => address,
        };
        let popped = self.popped_args(ran, calls).map(|args| pushed + args);
        ran.falls &= calls == Calls::Return || popped.is_some();
        let preserved = self.preserved;
        ran.after.retain(|&((_, off, size), _)| {
            preserved.iter().any(|&(lo, hi)| off >= lo && off.saturating_add(u64::from(size)) <= hi)
        });
        let before = ran.before.iter().find(|(k, _)| *k == sp).map(|&(_, slot)| slot);
        ran.after.retain(|(k, _)| *k != sp);
        let slot = match (before, popped) {
            (Some(Slot::At(at)), Some(popped)) => Some(Slot::At(at - pushed + popped)),
            (Some(Slot::Aligned), _) => Some(Slot::Aligned),
            _ => None,
        };
        ran.after.extend(slot.map(|slot| (sp, slot)));
    }

    /// The argument bytes the call `ran` takes off the stack.
    fn popped_args(&mut self, ran: &Ran, calls: Calls) -> Option<i64> {
        match ran.calls[..] {
            [callee] => self.purge(callee, calls),
            _ => self.unread_purge(calls),
        }
    }

    /// The argument bytes a callee this image does not show pops.
    fn unread_purge(&self, calls: Calls) -> Option<i64> {
        match (self.abi, calls) {
            (Abi::Push(_, false), _) | (_, Calls::Seen(_)) => None,
            _ => Some(0),
        }
    }

    /// The argument bytes the function at `callee` pops at its return.
    fn purge(&mut self, callee: u64, calls: Calls) -> Option<i64> {
        if !matches!(self.abi, Abi::Push(4, _)) {
            return self.unread_purge(calls);
        }
        let seen_only = calls != Calls::Return;
        if let Some(&known) = self.purges.get(&(callee, seen_only)) {
            return known;
        }
        let deeper = match calls {
            Calls::Return => Calls::Return,
            Calls::Seen(0) => return None,
            Calls::Seen(depth) => Calls::Seen(depth - 1),
        };
        // A `call` to the next instruction pushes an address its `pop` takes.
        let unread = self.unread_purge(calls);
        self.purges.insert((callee, seen_only), unread);
        let sp = self.key(&self.sp);
        let mut popped = None;
        let mut seen = HashSet::new();
        let mut work = vec![callee];
        let mut cap = FullCapture::default();
        while let (Some(at), None) = (work.pop(), popped) {
            if seen.len() >= MAX_INSNS || !self.executable(at) || !seen.insert(at) {
                continue;
            }
            let start = sp.map(|sp| (sp, Slot::At(0))).into_iter().collect();
            let Some(ran) = self.run(at, start, &mut cap) else { continue };
            if ran.returns {
                // `int3` is lifted as a return too, but takes no return address off.
                popped = ran.after.iter().find(|(k, _)| Some(*k) == sp).and_then(|&(_, slot)| match slot {
                    Slot::At(n) if n >= 4 => Some(n - 4),
                    _ => None,
                });
                continue;
            }
            if seen_only && ran.is_call && self.popped_args(&ran, deeper).is_none() {
                continue;
            }
            work.extend(ran.branches.iter().copied());
            work.extend(ran.falls.then(|| at.wrapping_add(u64::from(ran.len))));
        }
        let purge = popped.or(unread);
        self.purges.insert((callee, seen_only), purge);
        purge
    }

    fn executable(&self, at: u64) -> bool {
        self.exec.iter().any(|&(lo, hi)| (lo..hi).contains(&at))
    }

    fn sp_of(&self, state: &State) -> Option<Slot> {
        let sp = self.key(&self.sp)?;
        state.iter().find(|(k, _)| *k == sp).map(|&(_, slot)| slot)
    }

    fn key(&self, vn: &VarnodeData) -> Option<(i32, u64, u32)> {
        Some((vn.space.as_ref()?.get_index(), vn.offset, vn.size))
    }

    /// Run the instruction at `at` over `state`.
    fn run(&self, at: u64, state: State, cap: &mut FullCapture) -> Option<Ran> {
        let len = decode(self.translate, at, self.code_space, cap)?;
        let ops = cap.ops();
        let next = at.wrapping_add(u64::from(len));
        let mut ran = Ran {
            len,
            before: state.clone(),
            after: state,
            branches: Vec::new(),
            calls: Vec::new(),
            is_call: false,
            returns: false,
            falls: super::kuna_switchtable::falls_through(ops),
            jumps_next: false,
        };
        let mut skips = false;
        for op in ops {
            let target = op.ins.first().filter(|vn| vn.space.as_ref().is_some_and(|s| !constant(s)));
            match op.opcode {
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => match target.map(|vn| vn.offset) {
                    Some(to) if to != next => ran.branches.push(to),
                    to => {
                        ran.jumps_next |= to.is_some() && op.opcode == OpCode::CPUI_BRANCH;
                        skips = true;
                        ran.falls = true;
                    }
                },
                OpCode::CPUI_CALL => {
                    ran.is_call = true;
                    ran.calls.extend(target.map(|vn| vn.offset));
                }
                OpCode::CPUI_CALLIND => ran.is_call = true,
                OpCode::CPUI_RETURN => ran.returns = true,
                _ => self.step(op, &mut ran.after),
            }
        }
        // What an instruction that may be skipped changed is not known after it,
        // unless it returned.
        if skips {
            let before = &ran.before;
            if ran.returns {
                ran.falls = true;
            } else {
                ran.after.retain(|entry| before.contains(entry));
            }
        }
        Some(ran)
    }

    fn step(&self, op: &FullOp, state: &mut State) {
        let Some(out) = op.out.as_ref().and_then(|vn| self.key(vn)) else { return };
        let get = |i: usize| {
            let key = self.key(op.ins.get(i)?)?;
            state.iter().find(|(k, _)| *k == key).map(|&(_, slot)| slot)
        };
        let number = |i: usize| {
            let vn = op.ins.get(i)?;
            let shift = 64 - 8 * vn.size.clamp(1, 8);
            constant(vn.space.as_ref()?).then_some(((vn.offset << shift) as i64) >> shift)
        };
        let moved = |slot: Slot, by: i64| match slot {
            Slot::At(at) => Slot::At(at.wrapping_add(by)),
            Slot::Aligned => Slot::Aligned,
        };
        let value = match op.opcode {
            OpCode::CPUI_COPY => get(0),
            OpCode::CPUI_INT_ADD => match (get(0), number(1), number(0), get(1)) {
                (Some(slot), Some(by), _, _) | (_, _, Some(by), Some(slot)) => Some(moved(slot, by)),
                _ => None,
            },
            OpCode::CPUI_INT_SUB => get(0).zip(number(1)).map(|(slot, by)| moved(slot, by.wrapping_neg())),
            OpCode::CPUI_INT_AND => match (get(0), number(1), number(0), get(1)) {
                (Some(slot), Some(mask), _, _) | (_, _, Some(mask), Some(slot)) => match (slot, mask) {
                    (slot, -4..=-1) => Some(slot),
                    (_, mask) if mask < 0 => Some(Slot::Aligned),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let (space, lo, size) = out;
        let hi = lo.saturating_add(u64::from(size));
        state.retain(|&((s, off, sz), _)| s != space || off >= hi || off.saturating_add(u64::from(sz)) <= lo);
        state.extend(value.map(|slot| (out, slot)));
    }
}

/// The addresses `steps` lead to from `starts`, which are among them.
fn closure(steps: &HashMap<u64, Vec<u64>>, starts: &[u64]) -> HashSet<u64> {
    let mut reached: HashSet<u64> = starts.iter().copied().collect();
    let mut work = starts.to_vec();
    while let Some(at) = work.pop() {
        work.extend(steps.get(&at).into_iter().flatten().filter(|&&to| reached.insert(to)));
    }
    reached
}

fn constant(space: &Rc<AddrSpace>) -> bool {
    space.get_type() == kuna_base::space::spacetype::IPTR_CONSTANT
}
