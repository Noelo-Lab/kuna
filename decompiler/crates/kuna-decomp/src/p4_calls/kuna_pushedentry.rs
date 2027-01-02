//! (kuna `calleereginputs usercall`) Does an x86-32 function push the value its
//! caller left in EAX, ECX or EDX as an argument a call takes?
//!
//! In the finished body the slot a prologue `push ecx` reserves for a local and
//! a register pushed as a call's argument look the same: both are an entry
//! value read only as a stack argument (`kuna_calleereginputs.rs (reaches_use)`).
//! The instructions tell them apart. The walk follows every path from the
//! entry, tracking the stack pointer, the general registers and the slots
//! below the return address, and a pushed entry value is an argument only where
//! the slot still holds it at a call whose callee takes that very word:
//! its own code loads the word before writing it ([`words_read`]), or it is an
//! import whose declaration has a parameter there. A callee that pops fewer
//! words does not take it, nor one whose caller takes fewer off after the call
//! (`add esp,0ch`: a fourth word it may read is another caller's).
//!
//! What is no such argument: a slot that is written first (`push ecx; fstp
//! [esp]`, a local), one at or above an address the code forms (`lea
//! eax,[ebp-4]`, or `mov ecx,esp` for an object built in place), a word the
//! callee pops and never reads (an empty tag class), and one no call takes (the
//! reserved slot of a local). Where the walk loses the stack pointer (a call
//! whose pop is unknown, a stack-moving helper, an alignment) the path ends, so
//! what it cannot place it does not claim.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::uintb;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use crate::architecture::Architecture;
use crate::kuna_fasthash::FxHashSet as HashSet;
use crate::p4_calls::kuna_calleepurge::{self as purge, Effect, Regs, BP, SP};

/// Instruction visits per walk.
const STEPS: usize = 2048;
/// Instructions read after a call for the `add esp,N` that removes its words.
const REMOVED_SCAN: usize = 8;

/// What a register or a stack slot holds.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Held {
    /// This many bytes above the entry stack pointer.
    Stack(i64),
    /// What the caller left in general register 0 (EAX), 1 (ECX) or 2 (EDX).
    Entry(u8),
    Other,
}

/// The walk's state at an instruction boundary.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct State {
    regs: [Held; 8],
    /// The slots that hold an entry value, by offset.
    slots: Vec<(i64, u8)>,
    /// The argument words written so far.
    written: u32,
    /// The lowest stack address the code formed outside ESP and EBP: what lies
    /// at or above it may be written through it.
    formed: i64,
}

impl State {
    fn at_entry() -> State {
        let mut regs = [Held::Other; 8];
        regs[SP] = Held::Stack(0);
        for r in 0..3u8 {
            regs[r as usize] = Held::Entry(r);
        }
        State { regs, slots: Vec::new(), written: 0, formed: i64::MAX }
    }

    fn holds_entry(&self) -> bool {
        !self.slots.is_empty() || self.regs.iter().any(|h| matches!(h, Held::Entry(_)))
    }

    fn form(&mut self, at: i64) {
        self.formed = self.formed.min(at);
        self.slots.retain(|&(o, _)| o < at);
    }

    /// `size` bytes at `at` take `value`.
    fn store(&mut self, at: i64, size: u32, value: Held) {
        let end = at + size as i64;
        self.slots.retain(|&(o, _)| o + 4 <= at || o >= end);
        if size >= 4 {
            self.written |= words(at, size);
        }
        match value {
            Held::Entry(r) if size == 4 && at < self.formed => self.slots.push((at, r)),
            Held::Stack(to) => self.form(to),
            _ => {}
        }
        self.slots.sort_unstable();
    }
}

/// The argument words (bit `i`, the word at `4 + 4 * i`) among the `size` bytes
/// at entry-relative `at`.
fn words(at: i64, size: u32) -> u32 {
    (0..32).filter(|w| at < 8 + 4 * w && at + size as i64 > 4 + 4 * w).fold(0, |m, w| m | 1 << w)
}

/// The call an instruction makes.
enum Call {
    Direct(uintb),
    Slot(uintb),
    Unknown,
}

/// What one instruction does, beside moving the state on.
#[derive(Default)]
struct Step {
    /// The argument words loaded before they were written.
    loads: u32,
    /// The registers whose pushed entry value is loaded back into another.
    reloads: u8,
    targets: Vec<uintb>,
    falls: bool,
    call: Option<Call>,
    /// The address-table slot an indirect jump goes through.
    tail: Option<uintb>,
}

fn kind(v: &VarnodeData) -> Option<spacetype> {
    v.space.as_ref().map(|s| s.get_type())
}

fn konst(v: &VarnodeData) -> Option<i64> {
    (kind(v) == Some(spacetype::IPTR_CONSTANT)).then_some(v.offset as u32 as i32 as i64)
}

fn step(ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)], regs: &Regs, state: &mut State) -> Step {
    let mut s = Step { falls: true, ..Step::default() };
    let unique = |v: &VarnodeData| kind(v) == Some(spacetype::IPTR_INTERNAL);
    let memory = |v: &VarnodeData| {
        kind(v) == Some(spacetype::IPTR_PROCESSOR) && v.space.as_ref().map(|s| s.get_index()) != Some(regs.space)
    };
    let mut temps: Vec<(u64, u32, Held, Option<uintb>)> = Vec::new();
    let mut loaded = 0u8;
    for (opc, out, ins) in ops {
        let temp = |v: &VarnodeData| {
            if !unique(v) { return None }
            temps.iter().rev().find(|&&(o, size, ..)| o == v.offset && size == v.size).copied()
        };
        let held = |v: &VarnodeData, state: &State| match regs.exact(v) {
            Some(r) => state.regs[r],
            None => temp(v).map_or(Held::Other, |t| t.2),
        };
        // The address-table slot a call or jump target was read from.
        let slot_of = |d: &VarnodeData| if memory(d) { Some(d.offset) } else { temp(d).and_then(|t| t.3) };
        let sp = state.regs[SP];
        let code = |v: &VarnodeData| (kind(v) != Some(spacetype::IPTR_CONSTANT)).then_some(v.offset);
        let mut from = None;
        let mut value = Held::Other;
        match (opc, ins.as_slice()) {
            (OpCode::CPUI_COPY, [v]) => {
                value = held(v, state);
                from = Some(v).filter(|v| memory(v)).map(|v| v.offset);
            }
            (OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB, [a, b]) => {
                let plus = *opc == OpCode::CPUI_INT_ADD;
                value = match (held(a, state), held(b, state), konst(a), konst(b)) {
                    (Held::Stack(o), _, _, Some(k)) => Held::Stack(if plus { o + k } else { o - k }),
                    (_, Held::Stack(o), Some(k), _) if plus => Held::Stack(o + k),
                    (held, _, _, Some(0)) => held,
                    (Held::Stack(_), Held::Stack(_), ..) => Held::Other,
                    // An address inside the frame at an index the walk does not know.
                    (Held::Stack(o), ..) | (_, Held::Stack(o), ..) => {
                        let low = match sp { Held::Stack(sp) => sp.min(o), _ => i64::MIN };
                        state.form(low);
                        Held::Other
                    }
                    _ => Held::Other,
                };
            }
            // An aligned stack address lies at or below the address it came from.
            (OpCode::CPUI_INT_AND, [a, b]) => {
                if matches!(held(a, state), Held::Stack(_)) || matches!(held(b, state), Held::Stack(_)) {
                    state.form(i64::MIN);
                }
            }
            (OpCode::CPUI_LOAD, [_, at]) => {
                from = konst(at).map(|k| k as u32 as uintb);
                if let (Held::Stack(at), Some(o)) = (held(at, state), out) {
                    s.loads |= words(at, o.size) & !state.written;
                    let slot = state.slots.iter().find(|&&(o, _)| o == at);
                    value = slot.filter(|_| o.size == 4).map_or(Held::Other, |&(_, r)| Held::Entry(r));
                    loaded |= slot.map_or(0, |&(_, r)| 1 << r);
                }
            }
            (OpCode::CPUI_STORE, [_, at, v]) => {
                let stored = held(v, state);
                match (held(at, state), stored) {
                    (Held::Stack(at), stored) => state.store(at, v.size, stored),
                    (_, Held::Stack(to)) => state.form(to),
                    _ => {}
                }
            }
            (OpCode::CPUI_BRANCH, [d, ..]) => {
                if let Some(t) = code(d) {
                    s.targets.push(t);
                    s.falls = false;
                }
            }
            (OpCode::CPUI_CBRANCH, [d, ..]) => s.targets.extend(code(d)),
            (OpCode::CPUI_CALL, [d, ..]) => s.call = code(d).map(Call::Direct),
            (OpCode::CPUI_CALLIND, [d, ..]) => s.call = Some(slot_of(d).map_or(Call::Unknown, Call::Slot)),
            (OpCode::CPUI_BRANCHIND, [d, ..]) => {
                s.tail = slot_of(d);
                s.falls = false;
            }
            (OpCode::CPUI_RETURN, _) => s.falls = false,
            // A software interrupt: what follows may not be this function's.
            (OpCode::CPUI_CALLOTHER, _) if out.as_ref().is_some_and(unique) => s.falls = false,
            _ => {}
        }
        let Some(o) = out else { continue };
        if let Some(r) = regs.exact(o) {
            match value {
                Held::Stack(at) if r != SP && r != BP => state.form(at),
                _ => {}
            }
            state.regs[r] = value;
        } else if unique(o) {
            temps.push((o.offset, o.size, value, from));
        } else {
            for r in regs.partial(o) {
                state.regs[r] = Held::Other;
            }
        }
    }
    // `pop ecx` puts the saved value back where it came from.
    s.reloads = (0..3).filter(|&r| loaded & (1 << r) != 0 && state.regs[r as usize] != Held::Entry(r)).fold(0, |m, r| m | 1 << r);
    s
}

/// Walk the code from `entry`. `each` sees the state at each call with the
/// call and the address after it, before the call moves the stack; the walk
/// returns the argument words loaded before they are written, those an import
/// the code tail-jumps to takes included, and the registers whose pushed entry
/// value is loaded back into another. `entry_values` ends a path that holds
/// no entry value any more, and visits an instruction again in every state it is
/// reached in.
fn walk(arch: &Architecture, entry: &Address, entry_values: bool, mut each: impl FnMut(&State, i64, &Call, uintb)) -> (u32, u8) {
    let (Some(space), Some(regs)) = (entry.get_space().cloned(), purge::registers(arch)) else { return (0, 0) };
    let (mut loads, mut reloads) = (0, 0);
    let mut seen: HashSet<(uintb, Option<State>)> = HashSet::default();
    let mut work = vec![(entry.get_offset(), State::at_entry())];
    for _ in 0..STEPS {
        let Some((at, mut state)) = work.pop() else { break };
        if entry_values && !state.holds_entry() || !seen.insert((at, entry_values.then(|| state.clone()))) {
            continue;
        }
        let Some(insn) = purge::decode(arch, &space, at) else { continue };
        let s = step(&insn.0, &regs, &mut state);
        loads |= s.loads;
        reloads |= s.reloads;
        if let Some(slot) = s.tail.filter(|_| state.regs[SP] == Held::Stack(0)) {
            loads |= purge::declared_import_words(arch, &Address::new(space.clone(), slot)) & !state.written;
        }
        let mut falls = s.falls;
        let next = at.wrapping_add(insn.1);
        if let Some(call) = s.call {
            let sp = match state.regs[SP] {
                Held::Stack(sp) => {
                    each(&state, sp, &call, next);
                    Some(sp)
                }
                _ => None,
            };
            let found = match call {
                Call::Direct(t) => purge::summary(arch, &Address::new(space.clone(), t), purge::DEPTH),
                Call::Slot(slot) => purge::slot_effect(arch, &Address::new(space.clone(), slot)),
                Call::Unknown => purge::UNKNOWN,
            };
            for r in 0..3 {
                state.regs[r] = Held::Other;
            }
            let pop = match found.effect {
                Effect::Balanced(pop) => Some(pop),
                Effect::Unknown => found.own_pop,
                Effect::NoReturn => {
                    falls = false;
                    None
                }
                Effect::Unbalanced => None,
            };
            // The callee may write the words it takes.
            let taken = (found.touched as i64 + 4).max(pop.unwrap_or(0) as i64);
            let sp = sp.zip(pop).map(|(sp, pop)| {
                state.slots.retain(|&(o, _)| o >= sp + taken);
                sp + pop as i64
            });
            state.regs[SP] = sp.map_or(Held::Other, Held::Stack);
            falls &= !entry_values || sp.is_some();
        }
        work.extend(s.targets.into_iter().map(|t| (t, state.clone())));
        if falls && (next == entry.get_offset() || !purge::is_entry(arch, &space, next)) {
            work.push((next, state));
        }
    }
    (loads, reloads)
}

/// The argument words (bit `i`, word `i` above the return address) the function
/// at `entry` takes: its code loads the word before writing it, or jumps with
/// it in place to an import that declares it. Cached with the stack walks.
pub(crate) fn words_read(arch: &Architecture, entry: &Address) -> u32 {
    if let Some(&hit) = arch.kuna_callee_purge.borrow().words_read.get(&entry.get_offset()) {
        return hit;
    }
    let found = walk(arch, entry, false, |_, _, _, _| {}).0;
    arch.kuna_callee_purge.borrow_mut().words_read.insert(entry.get_offset(), found);
    found
}

/// The words the `add esp,N` at `at`, or a few instructions on, takes off the
/// stack after a call: every word that call was pushed, and maybe an earlier
/// one's. `None` where the stack pointer moves another way first (a `pop ecx`
/// can free a word pushed for the call or a reserved slot).
fn words_removed(arch: &Architecture, space: &Rc<AddrSpace>, mut at: uintb) -> Option<u32> {
    let regs = purge::registers(arch)?;
    for _ in 0..REMOVED_SCAN {
        let insn = purge::decode(arch, space, at)?;
        for (opc, out, ins) in &insn.0 {
            if out.as_ref().and_then(|o| regs.exact(o)) == Some(SP) {
                let added = *opc == OpCode::CPUI_INT_ADD && !insn.0.iter().any(|(o, ..)| *o == OpCode::CPUI_LOAD);
                let bytes = ins.get(1).and_then(konst).filter(|&n| added && n > 0)?;
                return Some(bytes as u32 / 4);
            }
            if matches!(
                opc,
                OpCode::CPUI_BRANCH
                    | OpCode::CPUI_CBRANCH
                    | OpCode::CPUI_BRANCHIND
                    | OpCode::CPUI_CALL
                    | OpCode::CPUI_CALLIND
                    | OpCode::CPUI_RETURN
            ) {
                return None;
            }
        }
        at = at.wrapping_add(insn.1);
    }
    None
}

/// Which of EAX, ECX and EDX (bits 0, 1, 2) the function at `entry` pushes,
/// with the value its caller left there, as an argument a call takes.
pub(crate) fn pushed_arguments(arch: &Architecture, entry: &Address) -> u8 {
    pushed(arch, entry).0
}

/// [`pushed_arguments`], and the registers whose pushed value the code loads
/// back into another register while the slot still holds it.
pub(crate) fn pushed_reads(arch: &Architecture, entry: &Address) -> u8 {
    let (arguments, reloads) = pushed(arch, entry);
    arguments | reloads
}

fn pushed(arch: &Architecture, entry: &Address) -> (u8, u8) {
    if !purge::applies(arch) {
        return (0, 0);
    }
    let Some(space) = entry.get_space().cloned() else { return (0, 0) };
    let mut found = 0u8;
    let (_, reloads) = walk(arch, entry, true, |state, sp, call, next| {
        // The call has pushed its return address at `sp`.
        let pushed: Vec<(u32, u8)> = state
            .slots
            .iter()
            .filter(|&&(o, r)| found & (1 << r) == 0 && o >= sp + 4 && o < sp + 4 + 4 * 32)
            .map(|&(o, r)| (((o - sp - 4) / 4) as u32, r))
            .collect();
        if pushed.is_empty() {
            return;
        }
        let taken = match call {
            Call::Direct(t) => {
                let callee = Address::new(space.clone(), *t);
                let pops = purge::callee_return_pop(arch, &callee).unwrap_or(0) / 4;
                let within = if pops == 0 { words_removed(arch, &space, next) } else { Some(pops as u32) };
                words_read(arch, &callee) & within.filter(|&n| n < 32).map_or(u32::MAX, |n| (1 << n) - 1)
            }
            Call::Slot(slot) => purge::declared_import_words(arch, &Address::new(space.clone(), *slot)),
            Call::Unknown => 0,
        };
        for (word, r) in pushed {
            if taken & (1 << word) != 0 {
                found |= 1 << r;
            }
        }
    });
    (found, reloads)
}
