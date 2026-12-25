//! (kuna) A jump to an address the function itself pushed.
//!
//! 32-bit Delphi compiles `try … finally … end` so that the normal path pushes the address of the code after the
//! block, falls into the cleanup and leaves it by jumping there, by `pop eax; jmp eax` or, in older compilers, by
//! `ret`. Read alone, that jump goes nowhere known, that `ret` leaves the function, and the pushed address looks
//! like a callback's.
//!
//! The walk follows the function from its entry and keeps, for each instruction, which constants the stack slots
//! above the stack pointer and the registers popped from them can hold. Slots are named by their distance from the
//! stack pointer, so what the code before a push did to the stack does not matter. Where paths meet, a slot keeps
//! the constants of all of them, and is forgotten when one path does not know it: exits that push different
//! addresses to one cleanup give the jump each of them, and a nested block has its own slot. A jump is proven to go
//! nowhere else only when every path that reaches it brings a pushed constant and the walk read every path of the
//! function: one computed jump or cleanup's `ret` it cannot follow, code it cannot decode, or a path that runs into
//! another function, past a call that does not return, could lead to the cleanup with another address. A switch is
//! followed to the cases the flow knows, but others may be missing, so a jump in its function stays unproven. An
//! unproven jump is still followed to the addresses known, or their code would be in no function.
//!
//! What the rule relies on:
//! - A call pops what its callee's own returns prove or state, or what an import's declaration does
//!   ([`kuna_calleepurge`](crate::kuna_calleepurge)). Any other call, one through a pointer included, may have moved
//!   the stack pointer, so every slot is forgotten there, and so it is where the stack pointer is loaded or computed.
//! - Nothing writes a pushed slot but an instruction that addresses it from the stack pointer, or code handed a
//!   stack address, which reaches upward from there: every slot at or above one that is copied to another register
//!   or to memory is forgotten. An index added to the stack pointer is taken to stay off the slot.
//! - The exception handler enters the cleanup by a `jmp` after the block, with a return address of the runtime's in
//!   the slot. No normal path reaches that `jmp`, so the jump then returns to the runtime, outside this function.
//!   Nor does the walk see an `except` body, which only the runtime enters, push an address for an outer cleanup.
//!
//! A jump the walk lost or never read is known by the handler after it, whose own next address is the one pushed. A
//! `ret` with no such handler reads as the function's return. A
//! return is taken for a jump where one path brings it an address a call was not known to use up or not to return
//! from (`push offset message; call fatal`).
//!
//! A pushed address some call takes as its argument is popped by that call or removed after it, so it never becomes
//! a jump's target, and a real callback stays one. A `push` of another function's address with a `ret` right after
//! it never asks here, as [`kuna_pushimmediateret`](crate::kuna_pushimmediateret) states that jump first. Any other
//! jump to a known function's entry is left unresolved by the flow.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::uintb;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use crate::architecture::Architecture;
use crate::kuna_fasthash::FxHashMap as HashMap;
use crate::p4_calls::{kuna_calleenoreturn, kuna_calleepurge};

/// Instructions one walk keeps the state of, at most.
const INSTRUCTIONS: usize = 8192;

/// The length of a `push imm32`, the longest push of a constant.
const PUSH: uintb = 5;

/// The budget of a function's walk, and of one push's. Each visit of an instruction, a second one after paths met
/// included, takes 1, 1 for each slot it carries and 1 for each successor it queues.
const BUDGET: usize = 1 << 16;

/// What reading a callee takes of the budget.
const CALLEE: usize = 32;

/// How far above the stack pointer, in bytes, a slot is still followed.
const REACH: i64 = 0x100;

/// Constants a slot or register is followed with, at most.
const CONSTANTS: usize = 16;

/// Constants pushed, one of which a slot or register holds, shared by the states that agree on them.
type Constants = Rc<BTreeSet<uintb>>;

/// Where a jump or return goes that takes an address its function pushed, or appears to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Targets {
    /// The addresses some path brings it.
    pub known: BTreeSet<uintb>,
    /// It takes no other.
    pub proven: bool,
}

/// The jumps and returns, by address, that take an address their function pushed. A return among these must not be
/// read as the function's end, whether or not its targets are known.
pub type PushedJumps = BTreeMap<uintb, Targets>;

/// The addresses each recovered jump table goes to, by the address of its jump.
pub type Cases = BTreeMap<uintb, BTreeSet<uintb>>;

/// Is `arch` one this rule reads, 32-bit x86 under a Windows model?
pub fn applies(arch: &Architecture) -> bool {
    kuna_calleepurge::applies(arch)
}

/// Drop the warnings of an earlier flow of the function at `entry` that the flow raising `pending` does not repeat:
/// that a jump goes on at a pushed address, and that the flow leaves the declared extent, which following one can
/// cause. A flow the caller states at the jump replaces one that followed it.
pub(crate) fn clear_stale_warnings(arch: &mut Architecture, entry: &Address, pending: &[(u32, Address, String)]) {
    if !applies(arch) {
        return;
    }
    arch.commentdb.retain_comments(|c| {
        &c.func_addr != entry
            || !["Jump taken to go on at 0x", "Function flow out of bounds: ", "Function flows out of bounds"]
                .iter()
                .any(|text| c.text.contains(text))
            || pending.iter().any(|(tp, at, text)| *tp == c.tp && *at == c.addr && *text == c.text)
    });
}

/// The pushed-address jumps of the function at `entry`, whose tables known so far are `cases`; none off 32-bit
/// Windows x86.
pub(crate) fn of_function(arch: &Architecture, entry: &Address, cases: &Cases) -> PushedJumps {
    Program::new(arch, entry).map(|code| proven_jumps(&code, entry.get_offset(), cases)).unwrap_or_default()
}

/// [`of_function`] on any code.
fn proven_jumps(code: &impl Code, entry: uintb, cases: &Cases) -> PushedJumps {
    let mut walk = Walk::run(code, entry, Some(cases), &mut { BUDGET });
    for (at, &(op, end)) in &walk.lost {
        let listed = |(cleanup, after)| walk.seen.contains_key(&cleanup) && walk.pushed.contains(&after);
        let block = cleanup_of(code, entry, end).filter(|&block| pushes_before(code, block) || listed(block));
        if op == OpCode::CPUI_RETURN {
            // A path that brings a return a constant may be one a call never comes back on.
            walk.jumps.entry(*at).and_modify(|to| to.known.clear());
        }
        if let Some((_, after)) = block {
            walk.jumps.entry(*at).or_default().known.insert(after);
            walk.complete = false;
        }
    }
    let complete = walk.complete;
    walk.jumps.into_iter().map(|(at, to)| (at, Targets { proven: to.proven && complete, ..to })).collect()
}

/// The address after the finally block of the function at `entry` that the jump or return at `at` leaves, if it does.
/// [`of_function`] says nothing of it, as the walk may not have reached it.
pub(crate) fn leaves_block(arch: &Architecture, entry: &Address, at: &Address) -> Option<uintb> {
    Program::new(arch, at).and_then(|code| after_block(&code, entry.get_offset(), at.get_offset()))
}

/// [`leaves_block`] on any code.
fn after_block(code: &impl Code, entry: uintb, at: uintb) -> Option<uintb> {
    let end = at.wrapping_add(code.decode(at)?.1);
    cleanup_of(code, entry, end).filter(|&block| pushes_before(code, block)).map(|(_, after)| after)
}

/// The jump or return that leaves the finally block `target` is the address after, for a jump [`from_push`] does not
/// find: a call through a pointer in the cleanup, say, may have popped anything.
pub fn before_handler(arch: &Architecture, target: &Address) -> Option<uintb> {
    Program::new(arch, target).and_then(|code| exit_before(&code, target.get_offset()))
}

/// [`before_handler`] on any code. The handler is two jumps of 2 or 5 bytes, after a `ret` or a `jmp` by a register.
fn exit_before(code: &impl Code, target: uintb) -> Option<uintb> {
    let lengths = [5, 2].into_iter().flat_map(|back| [5, 2].map(|out| back + out));
    let mut exits = lengths.flat_map(|handler| [1, 2].map(|exit| target.wrapping_sub(handler + exit)));
    exits.find(|&at| {
        let leaves = |insn: kuna_calleepurge::Decoded| step(&insn.0, code.esp(), State::default()).leaves.is_some();
        code.decode(at).is_some_and(leaves) && after_block(code, target, at) == Some(target)
    })
}

/// The cleanup of the finally block whose exception handler starts at `end`, right after the jump that leaves it,
/// and the address after the handler. The handler is a jump to the runtime and a jump back to the cleanup. A
/// cleanup at `entry` is a function of its own, whose return is one.
fn cleanup_of(code: &impl Code, entry: uintb, end: uintb) -> Option<(uintb, uintb)> {
    let jump = |at: uintb| {
        let insn = code.decode(at)?;
        let s = step(&insn.0, code.esp(), State::default());
        let target = s.targets.first().copied().filter(|_| !s.falls_through)?;
        Some((target, at.wrapping_add(insn.1)))
    };
    jump(end).and_then(|(_, at)| jump(at)).filter(|&(cleanup, _)| cleanup != entry)
}

/// Does the instruction right before `cleanup` push `after`, the address its block goes on at?
fn pushes_before(code: &impl Code, (cleanup, after): (uintb, uintb)) -> bool {
    (1..=PUSH).any(|length| {
        let insn = code.decode(cleanup.wrapping_sub(length)).filter(|insn| insn.1 == length);
        insn.is_some_and(|insn| step(&insn.0, code.esp(), State::default()).pushed == Some(after))
    })
}

/// The jumps that go to `target`, a constant the instruction at `push` pushes. Only that value is followed, from
/// the push on, so each jump does go there, but another path may bring it another address. What the walk
/// takes, [`BUDGET`] at most, comes off `budget`, and at 0 nothing more is read.
pub fn from_push(arch: &Architecture, push: &Address, target: uintb, budget: &mut usize) -> Vec<uintb> {
    Program::new(arch, push).map(|code| jumps_to(&code, push.get_offset(), target, budget)).unwrap_or_default()
}

/// [`from_push`] on any code.
fn jumps_to(code: &impl Code, push: uintb, target: uintb, budget: &mut usize) -> Vec<uintb> {
    let mut own = BUDGET.min(*budget);
    *budget -= own;
    let jumps = Walk::run(code, push, None, &mut own).jumps;
    *budget += own;
    jumps.into_iter().filter(|(_, to)| to.proven && to.known.contains(&target)).map(|(at, _)| at).collect()
}

/// What is known between two instructions.
#[derive(Clone, Debug, Default, PartialEq)]
struct State {
    /// The constants a 4-byte stack slot can hold, by its distance above the stack pointer.
    slots: BTreeMap<i64, Constants>,
    /// The same for a general register, by its offset, loaded from such a slot.
    regs: BTreeMap<u64, Constants>,
}

impl State {
    /// What holds on both paths: a place both know, with the constants of either.
    fn meet(&self, other: &State) -> State {
        fn both<K: Ord + Copy>(a: &BTreeMap<K, Constants>, b: &BTreeMap<K, Constants>) -> BTreeMap<K, Constants> {
            let join = |x: &Constants, y: &Constants| {
                if Rc::ptr_eq(x, y) || y.is_subset(x) { Rc::clone(x) } else { Rc::new(&**x | &**y) }
            };
            let met = a.iter().filter_map(|(&k, x)| Some((k, join(x, b.get(&k)?))));
            met.filter(|(_, c)| c.len() <= CONSTANTS).collect()
        }
        State { slots: both(&self.slots, &other.slots), regs: both(&self.regs, &other.regs) }
    }

    /// The stack pointer moved up by `by` bytes: rename the slots and drop the popped ones.
    fn move_stack(&mut self, by: i64) {
        let slots = std::mem::take(&mut self.slots);
        self.slots = slots.into_iter().map(|(at, c)| (at - by, c)).filter(|(at, _)| (0..REACH).contains(at)).collect();
    }

    /// A stack address went where other code can write through it: forget the slots from there up.
    fn expose(&mut self, at: i64) {
        self.slots.retain(|&slot, _| slot + 4 <= at);
    }

    fn holds_nothing(&self) -> bool {
        self.slots.is_empty() && self.regs.is_empty()
    }
}

/// A value inside one instruction.
#[derive(Clone, Debug)]
enum Val {
    /// This far above the stack pointer the instruction started with.
    Stack(i64),
    Constant(uintb),
    Pushed(Constants),
}

/// What one instruction does.
#[derive(Debug, Default)]
struct Step {
    state: State,
    /// Direct branch targets.
    targets: Vec<uintb>,
    falls_through: bool,
    /// A call, with its target when that is direct. `state` is the one the callee starts with.
    call: Option<Option<uintb>>,
    /// A computed jump or a return, with the pushed constants it can go to.
    leaves: Option<(OpCode, Option<Constants>)>,
    /// A constant stored to the stack.
    pushed: Option<uintb>,
}

fn kind(v: &VarnodeData) -> Option<spacetype> {
    v.space.as_ref().map(|s| s.get_type())
}

/// The code address a direct branch or call names; `None` for a branch inside the instruction's own p-code.
fn code_target(v: &VarnodeData) -> Option<uintb> {
    (kind(v) != Some(spacetype::IPTR_CONSTANT)).then_some(v.offset)
}

/// Interpret one instruction's p-code from `state`. `esp` is the stack pointer register.
fn step(ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)], esp: &VarnodeData, state: State) -> Step {
    let space = |v: &VarnodeData| v.space.as_ref().map(|s| s.get_index());
    let overlaps = |v: &VarnodeData, reg: u64| v.offset < reg + 4 && reg < v.offset + u64::from(v.size);
    let mut s = Step { state, falls_through: true, ..Step::default() };
    let mut sp = Some(0i64);
    let mut temps: BTreeMap<uintb, Val> = BTreeMap::new();
    let mut skips = false;
    for (code, out, ins) in ops {
        let value = |v: &VarnodeData| match kind(v)? {
            spacetype::IPTR_CONSTANT => Some(Val::Constant(v.offset)),
            spacetype::IPTR_INTERNAL => temps.get(&v.offset).cloned(),
            _ if v.size != 4 || space(v) != space(esp) => None,
            _ if v.offset == esp.offset => sp.map(Val::Stack),
            _ => s.state.regs.get(&v.offset).cloned().map(Val::Pushed),
        };
        let vals: Vec<Option<Val>> = ins.iter().map(value).collect();
        if let (OpCode::CPUI_STORE, [_, _, Some(Val::Stack(address))]) = (code, vals.as_slice()) {
            s.state.expose(*address);
        }
        let mut result = None;
        match (code, vals.as_slice()) {
            (OpCode::CPUI_COPY, [v]) => result = v.clone(),
            (OpCode::CPUI_INT_ADD, [Some(Val::Stack(at)), Some(Val::Constant(by))]) => {
                result = Some(Val::Stack(at + i64::from(*by as u32 as i32)));
            }
            (OpCode::CPUI_INT_SUB, [Some(Val::Stack(at)), Some(Val::Constant(by))]) => {
                result = Some(Val::Stack(at - i64::from(*by as u32 as i32)));
            }
            (OpCode::CPUI_LOAD, [_, Some(Val::Stack(at))]) if out.as_ref().is_some_and(|o| o.size == 4) => {
                result = s.state.slots.get(at).cloned().map(Val::Pushed);
            }
            (OpCode::CPUI_STORE, [_, Some(Val::Stack(at)), stored]) => {
                let size = i64::from(ins[2].size);
                s.state.slots.retain(|&slot, _| slot + 4 <= *at || at + size <= slot);
                let constants = match stored {
                    Some(Val::Constant(c)) => {
                        s.pushed = Some(*c);
                        Some(Rc::new(BTreeSet::from([*c])))
                    }
                    Some(Val::Pushed(c)) => Some(c.clone()),
                    _ => None,
                };
                if let Some(c) = constants.filter(|_| size == 4) {
                    s.state.slots.insert(*at, c);
                }
            }
            (OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH, _) => match code_target(&ins[0]) {
                Some(target) => {
                    s.targets.push(target);
                    s.falls_through &= *code == OpCode::CPUI_CBRANCH;
                }
                None => skips = true,
            },
            (OpCode::CPUI_CALL, _) => s.call = Some(code_target(&ins[0])),
            (OpCode::CPUI_CALLIND, _) => s.call = Some(None),
            (OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN, [to, ..]) => {
                let to = match to {
                    Some(Val::Pushed(c)) => Some(c.clone()),
                    _ => None,
                };
                s.leaves = Some((*code, to));
                s.falls_through = false;
            }
            _ => {}
        }
        let Some(out) = out else { continue };
        if kind(out) == Some(spacetype::IPTR_INTERNAL) {
            temps.remove(&out.offset);
            temps.extend(result.map(|v| (out.offset, v)));
        } else if space(out) == space(esp) {
            s.state.regs.retain(|&reg, _| !overlaps(out, reg));
            match result {
                Some(Val::Stack(at)) if out.offset == esp.offset && out.size == 4 => sp = Some(at),
                _ if overlaps(out, esp.offset) => {
                    sp = None;
                    s.state.slots.clear();
                }
                Some(Val::Pushed(c)) if out.size == 4 => {
                    s.state.regs.insert(out.offset, c);
                }
                Some(Val::Stack(at)) => s.state.expose(at),
                _ => {}
            }
        } else if let Some(Val::Stack(at)) = result {
            s.state.expose(at);
        }
    }
    s.state.move_stack(sp.unwrap_or(0));
    if skips {
        // A write its own p-code can skip (`cmov`) may not have happened.
        s.state.regs.clear();
    }
    s
}

/// What the walk asks about the program, which the tests answer from their own code.
trait Code {
    /// The stack pointer register.
    fn esp(&self) -> &VarnodeData;
    /// The instruction at `at`: its p-code and its length.
    fn decode(&self, at: uintb) -> Option<kuna_calleepurge::Decoded>;
    /// What a call to `target` adds to the stack pointer, its return address included, where that is known.
    fn callee_pop(&self, target: uintb) -> Option<i64>;
    /// Does a call to `target` never come back?
    fn is_no_return(&self, target: uintb) -> bool;
    /// Does a known function start at `at`?
    fn is_entry(&self, at: uintb) -> bool;
}

/// The loaded program.
struct Program<'a> {
    arch: &'a Architecture,
    space: Rc<AddrSpace>,
    esp: VarnodeData,
}

impl Program<'_> {
    /// The program `at` is an address of, if it is 32-bit Windows x86.
    fn new<'a>(arch: &'a Architecture, at: &Address) -> Option<Program<'a>> {
        let space = at.get_space().filter(|_| applies(arch))?.clone();
        Some(Program { arch, space, esp: arch.translate().get_register_data("ESP").ok()? })
    }

    fn address(&self, at: uintb) -> Address {
        Address::new(Rc::clone(&self.space), at)
    }
}

impl Code for Program<'_> {
    fn esp(&self) -> &VarnodeData {
        &self.esp
    }

    fn decode(&self, at: uintb) -> Option<kuna_calleepurge::Decoded> {
        kuna_calleepurge::decode(self.arch, &self.space, at)
    }

    /// The callee's code or an import's declaration says it. A callee that itself returns through a pushed address
    /// has a `ret` that is no return, so its pops say nothing.
    fn callee_pop(&self, target: uintb) -> Option<i64> {
        let target = self.address(target);
        if kuna_calleepurge::pushes_continuation(self.arch, &target) {
            return None;
        }
        let stated = || kuna_calleepurge::callee_return_pop(self.arch, &target).map(|pop| i64::from(pop) + 4);
        kuna_calleepurge::callee_extra_pop(self.arch, &target).map(i64::from).or_else(stated)
    }

    fn is_no_return(&self, target: uintb) -> bool {
        kuna_calleenoreturn::is_no_return(self.arch, &self.address(target))
    }

    fn is_entry(&self, at: uintb) -> bool {
        kuna_calleepurge::is_entry(self.arch, &self.space, at)
    }
}

/// A finished walk.
#[derive(Default)]
struct Walk {
    seen: HashMap<uintb, Rc<State>>,
    /// The jumps and returns a path brings constants, proven where each path the walk read does.
    jumps: PushedJumps,
    /// The jumps and returns that a path brings no known constant, with the address after each.
    lost: BTreeMap<uintb, (OpCode, uintb)>,
    /// Every constant stored to the stack.
    pushed: BTreeSet<uintb>,
    /// Every path was read to its end.
    complete: bool,
}

impl Walk {
    /// Walk `code` from `start`, with nothing known there, until `budget` runs out ([`BUDGET`]). With no `cases` to
    /// follow, a path ends where no slot or register holds a pushed constant any more.
    fn run(code: &impl Code, start: uintb, cases: Option<&Cases>, budget: &mut usize) -> Walk {
        let mut w = Walk { complete: true, ..Walk::default() };
        let mut work = vec![(start, Rc::new(State::default()))];
        while let Some((at, incoming)) = work.pop() {
            if cases.is_none() && at != start && incoming.holds_nothing() {
                continue;
            }
            let state = match w.seen.get(&at) {
                None => incoming,
                Some(old) => {
                    let met = old.meet(&incoming);
                    if met == **old {
                        continue;
                    }
                    Rc::new(met)
                }
            };
            if *budget == 0 || w.seen.len() == INSTRUCTIONS {
                w.complete = false;
                break;
            }
            w.seen.insert(at, Rc::clone(&state));
            let queued = work.len();
            let callee = w.visit(code, at, &state, cases.and_then(|cases| cases.get(&at)), &mut work);
            let read = if callee { CALLEE } else { 0 };
            *budget = budget.saturating_sub(1 + state.slots.len() + work.len() - queued + read);
        }
        w
    }

    /// Take the instruction at `at` from `state` and queue what follows it, for a computed jump its known `table`.
    /// Says whether it read a callee.
    fn visit(
        &mut self,
        code: &impl Code,
        at: uintb,
        state: &State,
        table: Option<&BTreeSet<uintb>>,
        work: &mut Vec<(uintb, Rc<State>)>,
    ) -> bool {
        let Some(insn) = code.decode(at) else {
            self.complete = false;
            return false;
        };
        let next = at.wrapping_add(insn.1);
        let mut s = step(&insn.0, code.esp(), state.clone());
        self.pushed.extend(s.pushed);
        if let Some(target) = s.call {
            if target.is_some_and(|target| code.is_no_return(target)) {
                return false;
            }
            match target.and_then(|target| code.callee_pop(target)) {
                Some(pop) => s.state.move_stack(pop),
                None => s.state.slots.clear(),
            }
            s.state.regs.clear();
        }
        let is_code = |&target: &uintb| code.decode(target).is_some();
        match s.leaves.map(|(op, to)| (op, to.filter(|to| to.iter().all(is_code)))) {
            Some((_, Some(to))) => {
                s.targets.extend(to.iter());
                let proven = !self.lost.contains_key(&at);
                let jump = self.jumps.entry(at).or_default();
                jump.known.extend(to.iter());
                jump.proven = proven;
            }
            Some((op, None)) => {
                s.targets.extend(table.into_iter().flatten());
                self.complete &= op == OpCode::CPUI_RETURN;
                self.lost.insert(at, (op, next));
                if let Some(jump) = self.jumps.get_mut(&at) {
                    jump.proven = false;
                    self.complete = false;
                }
            }
            None => {}
        }
        if s.falls_through {
            if !self.seen.contains_key(&next) && code.is_entry(next) {
                self.complete = false;
            } else {
                s.targets.push(next);
            }
        }
        let state = Rc::new(s.state);
        work.extend(s.targets.into_iter().map(|target| (target, Rc::clone(&state))));
        s.call.flatten().is_some()
    }
}

#[cfg(test)]
mod tests;
