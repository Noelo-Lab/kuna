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
//! unproven jump is still followed, with a warning, where every path read brings it an address or where the block's
//! handler comes after it. Any other keeps what it was without this rule.
//!
//! What the rule relies on:
//! - A call pops what its callee's own returns prove or state, or what an import's declaration does
//!   ([`kuna_calleepurge`](crate::kuna_calleepurge)). Any other call, one through a pointer included, may have moved
//!   the stack pointer, so every slot is forgotten there, and so it is where the stack pointer is loaded or computed.
//! - Nothing writes a pushed slot but an instruction that addresses it from the stack pointer or a register holding
//!   a stack address, or code handed a stack address, which reaches upward from there: every slot at or above one
//!   that is copied to another register or to memory is forgotten. An index added to either is taken to stay off the
//!   slot. After a call that may have popped anything, a store below the frame register may go to any slot, and the
//!   jump that takes one is unproven.
//! - The exception handler enters the cleanup by a `jmp` after the block, with a return address of the runtime's in
//!   the slot. No normal path reaches that `jmp`, so the jump then returns to the runtime, outside this function.
//!   Nor does the walk see an `except` body, which only the runtime enters, push an address for an outer cleanup.
//!
//! A jump the walk lost or never read is known by the handler after it, whose own next address is the one pushed. A
//! `ret` with no such handler that one path brings no address reads as the function's return: another path's may be
//! what a call that does not return was to take (`push offset message; call fatal`). A jump to another function is a
//! tail call, and the walk ends there, though that function may return to the address pushed.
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

/// What the walks of one function's flow may take together, one after each round of recovered jump tables. A
/// function with hundreds of blocks the walk does not prove has as many rounds.
pub(crate) const FLOW_BUDGET: usize = 1 << 18;

/// What reading a callee takes of the budget.
const CALLEE: usize = 32;

/// How far above the stack pointer, in bytes, a slot is still followed.
const REACH: i64 = 0x100;

/// Constants a slot or register is followed with, at most.
const CONSTANTS: usize = 16;

/// The registers a call keeps: EBX, EBP, ESI and EDI.
const KEPT: [u64; 4] = [0xc, 0x14, 0x18, 0x1c];

/// What a slot or register holds, shared by the states that agree on it.
type Constants = Rc<Held>;

/// Constants pushed, one of which a place holds.
#[derive(Clone, Debug, PartialEq)]
struct Held {
    any: BTreeSet<uintb>,
    /// No store off a frame register whose distance from the slot is lost may have replaced it.
    sure: bool,
}

/// Where a jump or return goes that takes an address its function pushed, or appears to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Targets {
    /// The addresses some path brings it.
    pub known: BTreeSet<uintb>,
    /// It takes no other.
    pub proven: bool,
}

/// The jumps and returns, by address, that take an address their function pushed.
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
            || !["Jump taken to go on at ", "Function flow out of bounds: ", "Function flows out of bounds"]
                .iter()
                .any(|text| c.text.contains(text))
            || pending.iter().any(|(tp, at, text)| *tp == c.tp && *at == c.addr && *text == c.text)
    });
}

/// The pushed-address jumps of the function at `entry`, whose tables known so far are `cases`; none off 32-bit
/// Windows x86. The walk takes from `budget`, [`BUDGET`] at most.
pub(crate) fn of_function(arch: &Architecture, entry: &Address, cases: &Cases, budget: &mut usize) -> PushedJumps {
    let walk = |code| within(budget, |own| walk_function(&code, entry.get_offset(), cases, own).0);
    Program::new(arch, entry).map(walk).unwrap_or_default()
}

/// Run `walk` on a budget of its own, [`BUDGET`] at most, taken off `budget`.
fn within<T>(budget: &mut usize, walk: impl FnOnce(&mut usize) -> T) -> T {
    let mut own = BUDGET.min(*budget);
    *budget -= own;
    let found = walk(&mut own);
    *budget += own;
    found
}

/// [`of_function`] on any code, and each instruction read that pushes a constant.
fn walk_function(code: &impl Code, entry: uintb, cases: &Cases, budget: &mut usize) -> (PushedJumps, BTreeSet<uintb>) {
    let mut walk = Walk::run(code, entry, Some(cases), budget);
    for (at, &end) in &walk.lost {
        let listed = |(cleanup, after)| walk.seen.contains_key(&cleanup) && walk.pushed.values().any(|&to| to == after);
        let block = cleanup_of(code, entry, end).filter(|&block| pushes_before(code, block) || listed(block));
        if let Some((_, after)) = block {
            walk.jumps.entry(*at).or_default().known.insert(after);
            walk.complete = false;
        } else {
            // One path may bring it what a call that never comes back was to take.
            walk.jumps.remove(at);
        }
    }
    let complete = walk.complete;
    let jumps = walk.jumps.into_iter().map(|(at, to)| (at, Targets { proven: to.proven && complete, ..to })).collect();
    (jumps, walk.pushed.into_keys().collect())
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

/// The jump or return that leaves the finally block `target` is the address after, for a jump [`Listed::from_push`] does
/// not find: a call through a pointer in the cleanup, say, may have popped anything.
pub fn before_handler(arch: &Architecture, target: &Address) -> Option<uintb> {
    Program::new(arch, target).and_then(|code| exit_before(&code, target.get_offset())).map(|(at, _)| at)
}

/// [`before_handler`] for a `target` listed as a function, where one of [`exits_before`] is code that was read: the
/// function it goes on in is the one with that jump. The cleanup must not be a function of its own, which `is_entry`
/// tells, as the jump is its return then.
pub fn goes_on_at(arch: &Architecture, target: &Address, is_entry: &dyn Fn(uintb) -> bool) -> Option<uintb> {
    let (at, cleanup) = Program::new(arch, target).and_then(|code| exit_before(&code, target.get_offset()))?;
    (!is_entry(cleanup)).then_some(at)
}

/// The instruction that pushes the address a finally block goes on at and runs into its cleanup, for a `cleanup` listed
/// as a function: the runtime calls one for an exception, but it is part of the function that push is in.
pub fn enters_cleanup(arch: &Architecture, cleanup: &Address) -> Option<uintb> {
    Program::new(arch, cleanup).and_then(|code| {
        let block = cleanup.get_offset();
        let (push, after) = (1..=PUSH).find_map(|length| {
            let insn = code.decode(block.wrapping_sub(length)).filter(|insn| insn.1 == length)?;
            Some((block.wrapping_sub(length), step(&insn.0, code.esp(), State::default()).pushed?))
        })?;
        exit_before(&code, after).filter(|&(_, own)| own == block).map(|_| push)
    })
}

/// Where the jump or return that leaves a finally block can be when the block goes on at `target`: before a handler
/// of two jumps of 2 or 5 bytes, a `ret` or a `jmp` by a register.
pub fn exits_before(target: uintb) -> impl Iterator<Item = uintb> {
    let lengths = [5, 2].into_iter().flat_map(|back| [5, 2].map(|out| back + out));
    lengths.flat_map(move |handler| [1, 2].map(|exit| target.wrapping_sub(handler + exit)))
}

/// [`before_handler`] on any code, with the cleanup it leaves.
fn exit_before(code: &impl Code, target: uintb) -> Option<(uintb, uintb)> {
    exits_before(target).find_map(|at| {
        let insn = code.decode(at)?;
        step(&insn.0, code.esp(), State::default()).leaves?;
        let block = cleanup_of(code, target, at.wrapping_add(insn.1)).filter(|&block| pushes_before(code, block));
        block.filter(|&(_, after)| after == target).map(|(cleanup, _)| (at, cleanup))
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

/// The functions a program has before its symbols name them, and what their walks found.
pub struct Listed<'a> {
    arch: &'a Architecture,
    is_entry: &'a dyn Fn(uintb) -> bool,
    walks: BTreeMap<uintb, (PushedJumps, BTreeSet<uintb>)>,
}

impl<'a> Listed<'a> {
    pub fn new(arch: &'a Architecture, is_entry: &'a dyn Fn(uintb) -> bool) -> Listed<'a> {
        Listed { arch, is_entry, walks: BTreeMap::new() }
    }

    fn program(&self, at: &Address) -> Option<Program<'a>> {
        Some(Program { listed: Some(self.is_entry), ..Program::new(self.arch, at)? })
    }

    /// The jumps that go to `target`, a constant the instruction at `push` pushes. Only that value is followed, from
    /// the push on, so each jump does go there, but another path may bring it another address. What the walk
    /// takes, [`BUDGET`] at most, comes off `budget`, and at 0 nothing more is read.
    pub fn from_push(&self, push: &Address, target: uintb, budget: &mut usize) -> Vec<uintb> {
        let code = self.program(push);
        code.map(|code| jumps_to(&code, push.get_offset(), target, budget)).unwrap_or_default()
    }

    /// Does the function at `entry` go on at `target` by one of `jumps`, as [`of_function`] will tell its flow? One
    /// whose walk does not reach the instruction at `push` says nothing against it. Takes from `budget` as
    /// [`Self::from_push`] does, and says no at 0.
    pub fn agrees(&mut self, entry: &Address, push: uintb, target: uintb, jumps: &[uintb], budget: &mut usize) -> bool {
        let at = entry.get_offset();
        if !self.walks.contains_key(&at) {
            let Some(code) = self.program(entry).filter(|_| *budget > 0) else { return false };
            let walk = within(budget, |own| walk_function(&code, at, &Cases::new(), own));
            self.walks.insert(at, walk);
        }
        let (known, pushes) = &self.walks[&at];
        !pushes.contains(&push) || jumps.iter().any(|jump| known.get(jump).is_some_and(|to| to.known.contains(&target)))
    }
}

/// [`from_push`] on any code.
fn jumps_to(code: &impl Code, push: uintb, target: uintb, budget: &mut usize) -> Vec<uintb> {
    let jumps = within(budget, |own| Walk::run(code, push, None, own).jumps);
    jumps.into_iter().filter(|(_, to)| to.proven && to.known.contains(&target)).map(|(at, _)| at).collect()
}

/// What is known between two instructions.
#[derive(Clone, Debug, Default, PartialEq)]
struct State {
    /// The constants a 4-byte stack slot can hold, by its distance above the stack pointer.
    slots: BTreeMap<i64, Constants>,
    /// The same for a general register, by its offset, loaded from such a slot.
    regs: BTreeMap<u64, Constants>,
    /// The registers that hold a stack address, by offset, with its distance above the stack pointer: `None` once a
    /// call that may have popped anything lost that.
    frames: BTreeMap<u64, Option<i64>>,
}

impl State {
    /// What holds on both paths: a place both know, with the constants of either.
    fn meet(&self, other: &State) -> State {
        fn both<K: Ord + Copy>(a: &BTreeMap<K, Constants>, b: &BTreeMap<K, Constants>) -> BTreeMap<K, Constants> {
            let join = |x: &Constants, y: &Constants| {
                if Rc::ptr_eq(x, y) || (y.any.is_subset(&x.any) && (y.sure || !x.sure)) {
                    return Rc::clone(x);
                }
                Rc::new(Held { any: &x.any | &y.any, sure: x.sure && y.sure })
            };
            let met = a.iter().filter_map(|(&k, x)| Some((k, join(x, b.get(&k)?))));
            met.filter(|(_, c)| c.any.len() <= CONSTANTS).collect()
        }
        // A register one path keeps a stack address in may hold it.
        let mut frames = self.frames.clone();
        for (&reg, &at) in &other.frames {
            frames.entry(reg).and_modify(|to| *to = to.filter(|_| *to == at)).or_insert(None);
        }
        for (reg, at) in &mut frames {
            *at = at.filter(|_| other.frames.contains_key(reg));
        }
        State { slots: both(&self.slots, &other.slots), regs: both(&self.regs, &other.regs), frames }
    }

    /// The stack pointer moved up by `by` bytes: rename the slots and drop the popped ones.
    fn move_stack(&mut self, by: i64) {
        let slots = std::mem::take(&mut self.slots);
        self.slots = slots.into_iter().map(|(at, c)| (at - by, c)).filter(|(at, _)| (0..REACH).contains(at)).collect();
        self.frames.values_mut().flatten().for_each(|at| *at -= by);
    }

    /// Nothing is known of where the stack pointer is any more.
    fn lose_stack(&mut self) {
        self.slots.clear();
        self.frames.values_mut().for_each(|at| *at = None);
    }

    /// A callee returned having moved the stack pointer up by `pop`, its return address included, if that is known.
    fn return_from_call(&mut self, pop: Option<i64>) {
        match pop {
            Some(pop) => self.move_stack(pop),
            None => self.lose_stack(),
        }
        self.regs.clear();
        self.frames.retain(|reg, _| KEPT.contains(reg));
    }

    /// Something was stored below a stack address whose distance is lost: each slot may be what it went to.
    fn doubt(&mut self) {
        for held in self.slots.values_mut().filter(|held| held.sure) {
            *held = Rc::new(Held { sure: false, ..Held::clone(held) });
        }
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
    /// This far above a stack address whose distance from the stack pointer is lost.
    Lost(i64),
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
    let before = state.frames.clone();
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
            _ => match s.state.frames.get(&v.offset) {
                Some(at) => Some(at.map_or(Val::Lost(0), Val::Stack)),
                None => s.state.regs.get(&v.offset).cloned().map(Val::Pushed),
            },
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
            (OpCode::CPUI_INT_ADD, [Some(Val::Lost(at)), Some(Val::Constant(by))]) => {
                result = Some(Val::Lost(at + i64::from(*by as u32 as i32)));
            }
            (OpCode::CPUI_STORE, [_, Some(Val::Lost(at)), _]) if *at < 0 => s.state.doubt(),
            (OpCode::CPUI_LOAD, [_, Some(Val::Stack(at))]) if out.as_ref().is_some_and(|o| o.size == 4) => {
                result = s.state.slots.get(at).cloned().map(Val::Pushed);
            }
            (OpCode::CPUI_STORE, [_, Some(Val::Stack(at)), stored]) => {
                let size = i64::from(ins[2].size);
                s.state.slots.retain(|&slot, _| slot + 4 <= *at || at + size <= slot);
                let constants = match stored {
                    Some(Val::Constant(c)) => {
                        s.pushed = Some(*c);
                        Some(Rc::new(Held { any: BTreeSet::from([*c]), sure: true }))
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
            s.state.frames.retain(|&reg, _| !overlaps(out, reg));
            match result {
                Some(Val::Stack(at)) if out.offset == esp.offset && out.size == 4 => sp = Some(at),
                _ if overlaps(out, esp.offset) => {
                    sp = None;
                    s.state.lose_stack();
                }
                Some(Val::Pushed(c)) if out.size == 4 => {
                    s.state.regs.insert(out.offset, c);
                }
                Some(Val::Stack(at)) => {
                    s.state.expose(at);
                    if out.size == 4 {
                        s.state.frames.insert(out.offset, sp.map(|_| at));
                    }
                }
                Some(Val::Lost(_)) if out.size == 4 => {
                    s.state.frames.insert(out.offset, None);
                }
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
        let by = sp.unwrap_or(0);
        s.state.frames.retain(|reg, at| before.get(reg).is_some_and(|was| was.map(|was| was - by) == *at));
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
    /// What tells the functions while the symbols do not name them yet.
    listed: Option<&'a dyn Fn(uintb) -> bool>,
}

impl Program<'_> {
    /// The program `at` is an address of, if it is 32-bit Windows x86.
    fn new<'a>(arch: &'a Architecture, at: &Address) -> Option<Program<'a>> {
        let space = at.get_space().filter(|_| applies(arch))?.clone();
        Some(Program { arch, space, esp: arch.translate().get_register_data("ESP").ok()?, listed: None })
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
        self.listed.is_some_and(|listed| listed(at)) || kuna_calleepurge::is_entry(self.arch, &self.space, at)
    }
}

/// A finished walk.
#[derive(Default)]
struct Walk {
    start: uintb,
    seen: HashMap<uintb, Rc<State>>,
    /// The jumps and returns a path brings constants, proven where each path the walk read does.
    jumps: PushedJumps,
    /// The jumps and returns that a path brings no known constant, with the address after each.
    lost: BTreeMap<uintb, uintb>,
    /// Every constant stored to the stack, by the instruction that does.
    pushed: BTreeMap<uintb, uintb>,
    /// Every path was read to its end.
    complete: bool,
}

impl Walk {
    /// Walk `code` from `start`, with nothing known there, until `budget` runs out ([`BUDGET`]). With no `cases` to
    /// follow, a path ends where no slot or register holds a pushed constant any more.
    fn run(code: &impl Code, start: uintb, cases: Option<&Cases>, budget: &mut usize) -> Walk {
        let mut w = Walk { start, complete: true, ..Walk::default() };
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
        self.pushed.extend(s.pushed.map(|to| (at, to)));
        if let Some(target) = s.call {
            if target.is_some_and(|target| code.is_no_return(target)) {
                return false;
            }
            s.state.return_from_call(target.and_then(|target| code.callee_pop(target)));
        }
        let is_code = |&target: &uintb| code.decode(target).is_some();
        match s.leaves.map(|(op, to)| (op, to.filter(|to| to.any.iter().all(is_code)))) {
            Some((_, Some(to))) => {
                s.targets.extend(to.any.iter());
                let lost = self.lost.contains_key(&at);
                self.complete &= !lost;
                let proven = to.sure && !lost;
                let jump = self.jumps.entry(at).or_default();
                jump.known.extend(to.any.iter());
                jump.proven = proven;
            }
            Some((op, None)) => {
                s.targets.extend(table.into_iter().flatten());
                self.complete &= op == OpCode::CPUI_RETURN;
                self.lost.insert(at, next);
                if let Some(jump) = self.jumps.get_mut(&at) {
                    jump.proven = false;
                    self.complete = false;
                }
            }
            None => {}
        }
        // A jump to another function is a tail call, whose return this function does not see.
        s.targets.retain(|&target| target == self.start || !code.is_entry(target));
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
