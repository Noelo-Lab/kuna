//! Tell a read of the PC from a call.
//!
//! Position-independent code reads the PC by calling the next instruction and using
//! the return address as data. The machine only jumps, so the call can be followed as
//! a branch, unless a later return takes that address. Then the code behind it runs
//! as a callee first, and the call is real.
//!
//! [`inspect`] marks the return address in the link register and follows every way
//! from the target, through registers and stack words. The call is a read of the PC
//! when at least one return is reached and none can take a marked value. Whatever
//! cannot be followed leaves the call as it is: a computed jump, a marked value that
//! is stored outside the stack or given to a user operation, an unreadable
//! instruction, or too much code.
//!
//! Only calls that keep the return address in a register and store nothing are
//! handled. PowerPC has its own rule ([`super::kuna_ppcpcread`]).

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode::{self, *};
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::{PcodeEmit, Translate};

use crate::architecture::Architecture;
use crate::fspec::effect_type;

/// The longest call with its delay slots, in bytes.
const REACH: u64 = 16;
const MAX_INSTRUCTIONS: usize = 512;
const MAX_VISITS: usize = 4096;

type Why = &'static str;
const TAKEN: Why = "a return can take the address";
const COMPUTED: Why = "a computed jump follows";
const ESCAPES: Why = "the address leaves the registers and the stack";
const UNREAD: Why = "the code cannot be followed";
const TOO_LARGE: Why = "too much code follows";
const NO_RETURN: Why = "no return is reached";

/// What a call of its own return address is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PcRead {
    /// Not of this form.
    No,
    /// Of this form, but not proven to be a read of the PC.
    Open(Why),
    /// A read of the PC. `used` when the address is more than control flow.
    Data { used: bool },
}

impl PcRead {
    pub fn is_data(self) -> bool {
        matches!(self, PcRead::Data { .. })
    }

    /// The warning for a value that is only right at the original address.
    pub(crate) fn note(self) -> Option<&'static str> {
        (self == PcRead::Data { used: true })
            .then_some("Reads the PC. The value is an address in the original image and is not relocated")
    }
}

/// What the proof needs beside the bytes. Plain data, for the decode lanes.
#[derive(Clone, Debug)]
pub enum Facts {
    Link(LinkFacts),
    Stack(crate::kuna_carmelpcread::Facts),
}

#[derive(Clone, Debug)]
pub struct LinkFacts {
    /// The registers a call preserves, by offset and size.
    kept: Vec<(u64, u64)>,
    /// The stack pointer, and the space it points into.
    sp: (Place, u64),
    data: i32,
    /// The link register, where the compiler specification names it.
    link: Option<Place>,
}

impl Facts {
    pub fn new(arch: &Architecture) -> Option<Self> {
        Self::for_pass(arch, true)
    }

    pub(crate) fn for_pass(arch: &Architecture, ahead: bool) -> Option<Self> {
        if arch.archid.starts_with("Carmel:") {
            return crate::kuna_carmelpcread::Facts::new(arch, ahead).map(Self::Stack);
        }
        LinkFacts::new(arch).map(Self::Link)
    }
}

impl LinkFacts {
    /// `None` for a processor whose calls are not handled here.
    pub fn new(arch: &Architecture) -> Option<LinkFacts> {
        if arch.archid.starts_with("PowerPC:") {
            return None;
        }
        let link = arch.default_return_address();
        // A return address on the stack is not a link register.
        if link.is_some_and(|v| v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE)) {
            return None;
        }
        let stack = arch.manage().get_stack_space()?;
        let base = stack.get_spacebase(0).ok()?;
        let sp = ((base.space.as_ref()?.get_index(), base.offset), u64::from(base.size));
        let kept = arch.default_fp()?.effect_list().iter()
            .filter(|effect| effect.get_type() == effect_type::UNAFFECTED
                && effect.get_address().get_space().is_some_and(|s| s.get_index() == sp.0 .0))
            .filter_map(|effect| Some((effect.get_address().get_offset(), u64::try_from(effect.get_size()).ok()?)))
            .collect();
        Some(LinkFacts { kept, sp, data: stack.get_contain()?.get_index(), link: link.and_then(place) })
    }

    fn keeps(&self, at: Place) -> bool {
        let within = |start: u64, size: u64| at.1 >= start && at.1 - start < size;
        at.0 == self.sp.0 .0
            && (within(self.sp.0 .1, self.sp.1) || self.kept.iter().any(|&(start, size)| within(start, size)))
    }
}

type Place = (i32, u64);

fn place(v: &VarnodeData) -> Option<Place> {
    Some((v.space.as_ref()?.get_index(), v.offset))
}

fn is_a(v: &VarnodeData, kind: spacetype) -> bool {
    v.space.as_ref().is_some_and(|s| s.get_type() == kind)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Byte {
    Known(u8),
    /// This byte of `sp` at the call, plus a distance.
    Stack(i64, u8),
    Unknown,
}

/// A byte, and whether it can come from the captured address.
type Cell = (Byte, bool);
const CLEAN: Cell = (Byte::Unknown, false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Number {
    Known(u64),
    Stack(i64),
}

/// The value of `bytes`, least significant first.
fn number(bytes: &[Cell]) -> Option<Number> {
    if bytes.is_empty() || bytes.len() > 8 {
        return None;
    }
    if let Byte::Stack(distance, 0) = bytes[0].0 {
        let whole = bytes.iter().enumerate().all(|(i, cell)| cell.0 == Byte::Stack(distance, i as u8)); // cast: at most 8
        return whole.then_some(Number::Stack(distance));
    }
    bytes.iter().rev().try_fold(0u64, |value, cell| match cell.0 {
        Byte::Known(byte) => Some(value << 8 | u64::from(byte)),
        _ => None,
    }).map(Number::Known)
}

fn bytes(number: Option<Number>, size: usize, link: bool) -> Vec<Cell> {
    (0..size).map(|i| match number {
        Some(Number::Known(value)) => (Byte::Known(if i < 8 { (value >> (8 * i)) as u8 } else { 0 }), link), // cast: one byte
        Some(Number::Stack(distance)) if i < 8 => (Byte::Stack(distance, i as u8), link), // cast: below 8
        _ => (Byte::Unknown, link),
    }).collect()
}

fn mask(size: usize) -> u64 {
    if size >= 8 { u64::MAX } else { (1 << (8 * size)) - 1 }
}

fn signed(value: u64, size: usize) -> i64 {
    let shift = 64 - 8 * size.clamp(1, 8) as u32; // cast: at most 8
    ((value << shift) as i64) >> shift
}

/// The arithmetic that addresses are made of.
fn compute(code: OpCode, size: usize, a: Number, a_size: usize, b: Option<Number>) -> Option<Number> {
    use Number::*;
    let known = |value: u64| Some(Known(value & mask(size)));
    match (code, a, b) {
        (CPUI_INT_ZEXT, Known(a), None) => known(a),
        (CPUI_INT_SEXT, Known(a), None) => known(signed(a, a_size) as u64), // cast: the same bits
        (CPUI_INT_2COMP, Known(a), None) => known(a.wrapping_neg()),
        (CPUI_INT_ADD, Known(a), Some(Known(b))) => known(a.wrapping_add(b)),
        (CPUI_INT_SUB, Known(a), Some(Known(b))) => known(a.wrapping_sub(b)),
        (CPUI_INT_MULT, Known(a), Some(Known(b))) => known(a.wrapping_mul(b)),
        (CPUI_INT_AND, Known(a), Some(Known(b))) => known(a & b),
        (CPUI_INT_OR, Known(a), Some(Known(b))) => known(a | b),
        (CPUI_INT_XOR, Known(a), Some(Known(b))) => known(a ^ b),
        (CPUI_INT_LEFT, Known(a), Some(Known(b))) => known(u32::try_from(b).ok().and_then(|b| a.checked_shl(b)).unwrap_or(0)),
        (CPUI_INT_RIGHT, Known(a), Some(Known(b))) => known(u32::try_from(b).ok().and_then(|b| a.checked_shr(b)).unwrap_or(0)),
        (CPUI_INT_ADD, Stack(at), Some(Known(by))) | (CPUI_INT_ADD, Known(by), Some(Stack(at))) =>
            Some(Stack(at.wrapping_add(signed(by, size)))),
        (CPUI_INT_SUB, Stack(at), Some(Known(by))) => Some(Stack(at.wrapping_sub(signed(by, size)))),
        _ => None,
    }
}

/// The machine state on the way to one instruction.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct State {
    /// The registers written since the call, by byte. Any other holds an old value.
    cells: BTreeMap<Place, Cell>,
    /// The marked bytes of the stack.
    stack: BTreeSet<i64>,
    /// A callee may have seen the address. Then it may be in all memory, the caller's
    /// stack included, and in the registers that a call does not preserve.
    loose: bool,
}

impl State {
    fn cell(&self, facts: &LinkFacts, at: Place) -> Cell {
        self.cells.get(&at).copied()
            .unwrap_or_else(|| (Byte::Unknown, self.loose && !facts.keeps(at)))
    }

    fn merge(&mut self, facts: &LinkFacts, other: &State) {
        let places: BTreeSet<Place> = self.cells.keys().chain(other.cells.keys()).copied().collect();
        let cells = places.into_iter().map(|at| {
            let (a, b) = (self.cell(facts, at), other.cell(facts, at));
            (at, (if a.0 == b.0 { a.0 } else { Byte::Unknown }, a.1 || b.1))
        }).collect();
        self.cells = cells;
        self.stack.extend(&other.stack);
        self.loose |= other.loose;
    }
}

struct Op {
    code: OpCode,
    out: Option<VarnodeData>,
    ins: Vec<VarnodeData>,
}

#[derive(Default)]
struct Ops(Vec<Op>);

impl PcodeEmit for Ops {
    fn dump(&mut self, _addr: &Address, code: OpCode, out: Option<&VarnodeData>, ins: &[VarnodeData]) {
        self.0.push(Op { code, out: out.cloned(), ins: ins.to_vec() });
    }
}

struct Proof<'a> {
    facts: &'a LinkFacts,
    translate: &'a dyn Translate,
    code: Rc<AddrSpace>,
    site: u64,
    dest: u64,
    /// The registers that hold the address right behind the call.
    held: BTreeSet<Place>,
    used: bool,
    returns: bool,
}

impl Proof<'_> {
    fn decode(&self, at: u64) -> Option<(Vec<Op>, u64)> {
        let mut ops = Ops::default();
        let length = self.translate.one_instruction(&mut ops, &Address::new(Rc::clone(&self.code), at)).ok()?;
        Some((ops.0, u64::try_from(length).ok().filter(|&n| n > 0)?))
    }

    /// Does `value` name the target, in the units of the code space, with or without
    /// the bits below an instruction's alignment that select a decoding mode?
    fn names_target(&self, value: u64) -> bool {
        let modes = u64::try_from(self.translate.translate_base().get_alignment()).unwrap_or(1).max(1) - 1;
        let unit = u64::from(self.code.get_word_size()).max(1);
        value & !modes == self.dest / unit
    }

    fn read(&self, state: &State, v: &VarnodeData) -> Vec<Cell> {
        let size = v.size as usize; // cast: a varnode's few bytes
        if is_a(v, spacetype::IPTR_CONSTANT) {
            return bytes(Some(Number::Known(v.offset)), size, false);
        }
        let Some((space, start)) = place(v) else { return vec![CLEAN; size] };
        let mut cells: Vec<Cell> = (0..size as u64) // cast: widens
            .map(|i| state.cell(self.facts, (space, start.wrapping_add(i)))).collect();
        if v.space.as_ref().is_some_and(|s| s.is_big_endian()) {
            cells.reverse();
        }
        cells
    }

    fn write(&self, state: &mut State, v: &VarnodeData, mut cells: Vec<Cell>) -> Result<(), Why> {
        let Some((space, start)) = place(v) else { return Err(UNREAD) };
        if space != self.facts.sp.0 .0 && !is_a(v, spacetype::IPTR_INTERNAL) {
            return if cells.iter().any(|cell| cell.1) { Err(ESCAPES) } else { Ok(()) };
        }
        if v.space.as_ref().is_some_and(|s| s.is_big_endian()) {
            cells.reverse();
        }
        for (i, cell) in cells.into_iter().enumerate() {
            state.cells.insert((space, start.wrapping_add(i as u64)), cell); // cast: widens
        }
        Ok(())
    }

    /// The stack bytes that `size` bytes at `pointer` in the space `space` cover.
    fn slot(&self, space: &VarnodeData, pointer: &[Cell], size: usize) -> Option<std::ops::Range<i64>> {
        let Some(Number::Stack(at)) = number(pointer) else { return None };
        (space.offset == self.facts.data as u64) // cast: an index
            .then(|| at..at.saturating_add(size as i64)) // cast: a few bytes
    }

    /// A callee returns to the instruction behind its call.
    fn call(&mut self, state: &mut State) {
        // The call has set the link register to its own return address by now.
        let seen = state.cells.iter().any(|(at, cell)| cell.1 && at.0 == self.facts.sp.0 .0);
        self.used |= seen;
        state.loose |= seen || !state.stack.is_empty();
        state.cells.retain(|&at, _| self.facts.keeps(at));
    }

    /// Does a return leave the address behind in a register other than the link? Where
    /// the call sets several registers to it, which one is the link is not known.
    fn left_behind(&self, state: &State) -> bool {
        let link = self.held.first().zip(self.held.last())
            .is_some_and(|(first, last)| last.1 - first.1 < self.facts.sp.1);
        state.cells.iter().any(|(at, cell)| cell.1 && at.0 == self.facts.sp.0 .0 && !(link && self.held.contains(at)))
    }

    /// Evaluate one instruction. `exits` gets every way out of it but a return.
    fn run(&mut self, ops: &[Op], next: u64, first: State, exits: &mut Vec<(u64, State)>) -> Result<(), Why> {
        let mut entry: Vec<Option<State>> = vec![None; ops.len() + 1];
        entry[0] = Some(first);
        for (i, op) in ops.iter().enumerate() {
            let Some(mut state) = entry[i].take() else { continue };
            let input = |at: usize| op.ins.get(at).ok_or(UNREAD);
            let mut falls = true;
            match op.code {
                CPUI_BRANCH | CPUI_CBRANCH => {
                    falls = op.code == CPUI_CBRANCH;
                    if falls {
                        self.used |= self.read(&state, input(1)?).iter().any(|cell| cell.1);
                    }
                    let to = input(0)?;
                    if is_a(to, spacetype::IPTR_CONSTANT) {
                        let steps = usize::try_from(signed(to.offset, to.size as usize)).ok().filter(|&n| n > 0); // cast: a few bytes
                        let to = steps.and_then(|n| i.checked_add(n)).filter(|&to| to <= ops.len()).ok_or(UNREAD)?;
                        self.join(&mut entry[to], &state);
                    } else if place(to).is_some_and(|at| at.0 == self.code.get_index()) {
                        exits.push((to.offset, state.clone()));
                    } else {
                        return Err(UNREAD);
                    }
                }
                CPUI_BRANCHIND => return Err(COMPUTED),
                CPUI_RETURN => {
                    let to = self.read(&state, input(0)?);
                    let known = matches!(number(&to), Some(Number::Known(value)) if self.names_target(value));
                    if known || to.iter().any(|cell| cell.1) {
                        return Err(TAKEN);
                    }
                    self.returns = true;
                    self.used |= self.left_behind(&state);
                    falls = false;
                }
                CPUI_CALL => self.call(&mut state),
                CPUI_CALLIND => {
                    if self.read(&state, input(0)?).iter().any(|cell| cell.1) {
                        return Err(ESCAPES);
                    }
                    self.call(&mut state);
                }
                CPUI_CALLOTHER => {
                    if op.ins.iter().any(|v| self.read(&state, v).iter().any(|cell| cell.1)) {
                        return Err(ESCAPES);
                    }
                    if let Some(out) = &op.out {
                        self.write(&mut state, out, vec![CLEAN; out.size as usize])?; // cast: a few bytes
                    }
                }
                CPUI_STORE => {
                    let (pointer, value) = (self.read(&state, input(1)?), self.read(&state, input(2)?));
                    self.used |= pointer.iter().any(|cell| cell.1);
                    match self.slot(input(0)?, &pointer, value.len()) {
                        Some(slot) if value.iter().any(|cell| cell.1) => state.stack.extend(slot),
                        Some(slot) => slot.for_each(|at| { state.stack.remove(&at); }),
                        None if value.iter().any(|cell| cell.1) => return Err(ESCAPES),
                        None => {}
                    }
                }
                CPUI_LOAD => {
                    let out = op.out.as_ref().ok_or(UNREAD)?;
                    let pointer = self.read(&state, input(1)?);
                    self.used |= pointer.iter().any(|cell| cell.1);
                    let size = out.size as usize; // cast: a few bytes
                    let marked = match self.slot(input(0)?, &pointer, size) {
                        Some(slot) => state.stack.range(slot).next().is_some(),
                        None => !state.stack.is_empty(),
                    } || state.loose;
                    self.write(&mut state, out, vec![(Byte::Unknown, marked); size])?;
                }
                _ => {
                    let out = op.out.as_ref().ok_or(UNREAD)?;
                    let size = out.size as usize; // cast: a few bytes
                    let values: Vec<_> = op.ins.iter().map(|v| self.read(&state, v)).collect();
                    let result = if op.code == CPUI_COPY {
                        values.into_iter().next().filter(|value| value.len() == size).ok_or(UNREAD)?
                    } else {
                        let marked = values.iter().flatten().any(|cell| cell.1);
                        self.used |= marked;
                        let result = match &values[..] {
                            [a] => number(a).and_then(|n| compute(op.code, size, n, a.len(), None)),
                            [a, b] => number(a).zip(number(b)).and_then(|(m, n)| compute(op.code, size, m, a.len(), Some(n))),
                            _ => None,
                        };
                        bytes(result, size, marked)
                    };
                    self.write(&mut state, out, result)?;
                }
            }
            if falls {
                self.join(&mut entry[i + 1], &state);
            }
        }
        if let Some(state) = entry[ops.len()].take() {
            exits.push((next, state));
        }
        // What is temporary to one instruction ends with it.
        for (_, state) in exits.iter_mut() {
            state.cells.retain(|at, _| at.0 == self.facts.sp.0 .0);
        }
        Ok(())
    }

    fn join(&self, slot: &mut Option<State>, state: &State) {
        match slot {
            Some(old) => old.merge(self.facts, state),
            None => *slot = Some(state.clone()),
        }
    }

    /// The state right behind the call, or `None` if it is not of this form: all of it
    /// is one unconditional call that stores nothing and leaves the address of `dest`,
    /// where it would resume, in a register.
    fn capture(&mut self, first: State) -> Option<State> {
        let (ops, length) = self.decode(self.site)?;
        let (last, head) = ops.split_last()?;
        let calls = last.code == CPUI_CALL && last.ins.first()
            .is_some_and(|v| place(v) == Some((self.code.get_index(), self.dest)));
        let plain = !head.iter().any(|op| matches!(op.code, CPUI_STORE | CPUI_BRANCH | CPUI_CBRANCH
            | CPUI_BRANCHIND | CPUI_CALL | CPUI_CALLIND | CPUI_RETURN));
        if self.site.checked_add(length) != Some(self.dest) || !calls || !plain {
            return None;
        }
        let mut exits = Vec::new();
        self.run(head, self.dest, first, &mut exits).ok()?;
        let (_, mut state) = exits.pop()?;
        for out in head.iter().filter_map(|op| op.out.as_ref()) {
            let Some((space, start)) = place(out).filter(|at| at.0 == self.facts.sp.0 .0) else { continue };
            if matches!(number(&self.read(&state, out)), Some(Number::Known(value)) if self.names_target(value)) {
                for at in (0..u64::from(out.size)).map(|i| (space, start + i)) {
                    self.held.insert(at);
                    state.cells.insert(at, (state.cell(self.facts, at).0, true));
                }
            }
        }
        // An earlier word of the packet may have computed the address too. What it hands
        // over to this one is not known here.
        for out in head.iter().filter_map(|op| op.out.as_ref()) {
            let Some((space, start)) = place(out).filter(|at| at.0 == self.facts.sp.0 .0) else { continue };
            if number(&self.read(&state, out)).is_none() {
                for at in (0..u64::from(out.size)).map(|i| (space, start + i)) {
                    state.cells.insert(at, (Byte::Unknown, true));
                }
            }
        }
        // A user operation may switch the decoding mode, but it must not get the address.
        let given = head.iter().filter(|op| op.code == CPUI_CALLOTHER).flat_map(|op| &op.ins)
            .any(|v| self.read(&state, v).iter().any(|cell| cell.1));
        if given {
            return None;
        }
        let linked = self.facts.link.map_or(!self.held.is_empty(), |link| self.held.contains(&link));
        linked.then_some(state)
    }

    /// Follow every way from the target until no state changes.
    fn follow(&mut self, first: State) -> Result<(), Why> {
        let mut decoded: BTreeMap<u64, (Vec<Op>, u64)> = BTreeMap::new();
        let mut states = BTreeMap::from([(self.dest, first)]);
        let mut pending = BTreeSet::from([self.dest]);
        let mut visits = 0;
        while let Some(at) = pending.pop_first() {
            visits += 1;
            if visits > MAX_VISITS || states.len() > MAX_INSTRUCTIONS {
                return Err(TOO_LARGE);
            }
            let state = states[&at].clone();
            let mut exits = Vec::new();
            if at == self.site {
                exits.push((self.dest, self.capture(state).ok_or(UNREAD)?));
            } else {
                if !decoded.contains_key(&at) {
                    decoded.insert(at, self.decode(at).ok_or(UNREAD)?);
                }
                let (ops, length) = &decoded[&at];
                let next = at.checked_add(*length).ok_or(UNREAD)?;
                self.run(ops, next, state, &mut exits)?;
            }
            for (to, state) in exits {
                let changed = match states.get_mut(&to) {
                    Some(old) => {
                        let before = old.clone();
                        old.merge(self.facts, &state);
                        *old != before
                    }
                    None => {
                        states.insert(to, state);
                        true
                    }
                };
                if changed {
                    pending.insert(to);
                }
            }
        }
        if self.returns { Ok(()) } else { Err(NO_RETURN) }
    }
}

/// Can `dest` be the return address of the call at `site`? Nearly every call ends here,
/// before anything is decoded.
pub fn may_read_pc(site: &Address, dest: &Address) -> bool {
    site.get_space().zip(dest.get_space()).is_some_and(|(a, b)| a.get_index() == b.get_index())
        && dest.get_offset() > site.get_offset()
        && dest.get_offset() - site.get_offset() <= REACH * u64::from(site.get_space().unwrap().get_word_size())
}

fn follows(site: u64, dest: u64) -> bool {
    dest > site && dest - site <= REACH
}

/// Is the call at `site` of `dest`, a byte offset in the same space, only a read of
/// the PC? The caller has made sure that nothing declares a function at `dest`.
pub fn inspect(facts: &Facts, translate: &dyn Translate, site: &Address, dest: u64) -> PcRead {
    let facts = match facts {
        Facts::Stack(stack) => return crate::kuna_carmelpcread::inspect(stack, translate, site, dest),
        Facts::Link(link) => link,
    };
    let Some(code) = site.get_space().map(Rc::clone) else { return PcRead::No };
    let site = site.get_offset();
    if !follows(site, dest) {
        return PcRead::No;
    }
    // Reading ahead must not leave a context change behind.
    let _context = translate.decode_context_scope();
    let mut proof = Proof { facts, translate, code, site, dest, held: BTreeSet::new(), used: false, returns: false };
    let mut first = State::default();
    let sp = bytes(Some(Number::Stack(0)), facts.sp.1 as usize, false); // cast: a few bytes
    let big = translate.translate_base().is_big_endian();
    for (i, cell) in sp.into_iter().enumerate() {
        let i = i as u64; // cast: a few bytes
        let at = if big { facts.sp.1 - 1 - i } else { i };
        first.cells.insert((facts.sp.0 .0, facts.sp.0 .1 + at), cell);
    }
    // A call that is not of this form has been the only instruction decoded.
    let Some(state) = proof.capture(first) else { return PcRead::No };
    // Some decoders mark the end of a loop when they read its start. The second walk
    // reads everything with the marks of the first.
    let verdict = proof.follow(state.clone()).and_then(|()| proof.follow(state));
    // Callers ask for the context commits of the last instruction, which is the call.
    let _ = proof.decode(site);
    match verdict {
        Ok(()) => PcRead::Data { used: proof.used },
        Err(why) => PcRead::Open(why),
    }
}

/// [`inspect`], for discovery.
pub fn reads_own_pc(facts: Option<&Facts>, translate: &dyn Translate, site: &Address, dest: u64) -> bool {
    facts.is_some_and(|facts| inspect(facts, translate, site, dest).is_data())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTER: i32 = 4;

    fn facts() -> LinkFacts {
        LinkFacts { kept: vec![(0x40, 4)], sp: ((REGISTER, 0x10), 4), data: 3, link: None }
    }

    #[test]
    fn a_stack_distance_survives_only_plain_sums() {
        let up = compute(CPUI_INT_ADD, 4, Number::Stack(-8), 4, Some(Number::Known(0xffff_fffc)));
        assert_eq!(up, Some(Number::Stack(-12)));
        assert_eq!(compute(CPUI_INT_AND, 4, Number::Stack(-8), 4, Some(Number::Known(0xffff_fff0))), None);
        let mut split = bytes(Some(Number::Stack(4)), 4, false);
        split[1] = (Byte::Known(0), false);
        assert_eq!(number(&split), None);
    }

    #[test]
    fn a_join_keeps_the_mark_of_either_way() {
        let facts = facts();
        let mut a = State::default();
        a.cells.insert((REGISTER, 0), (Byte::Known(1), false));
        let mut b = State::default();
        b.cells.insert((REGISTER, 0), (Byte::Known(1), true));
        b.stack.insert(-4);
        a.merge(&facts, &b);
        assert_eq!(a.cells[&(REGISTER, 0)], (Byte::Known(1), true));
        assert!(a.stack.contains(&-4));
    }

    #[test]
    fn what_a_callee_leaves_behind_is_marked_once_it_saw_the_address() {
        let facts = facts();
        let state = State { loose: true, ..State::default() };
        assert!(state.cell(&facts, (REGISTER, 0)).1);
        assert!(!state.cell(&facts, (REGISTER, 0x41)).1);
        assert!(!state.cell(&facts, (REGISTER, 0x12)).1);
        // Memory at a fixed address, in another space.
        assert!(state.cell(&facts, (3, 0x1000)).1);
    }
}
