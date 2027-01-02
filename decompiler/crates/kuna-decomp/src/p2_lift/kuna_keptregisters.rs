//! Which registers does a callee hand back as it got them? The convention lets any
//! function change `a0` to `a2`, `r0`, `r1`, `r4` and `r5`. Hand-written code knows its
//! callees and keeps values there: one that never touches `r0`, or one that pushes
//! `a1` and pops it again. Taken as clobbers, these values turn into locals that
//! nothing assigns, and a result that is only changed on one path is not found.
//!
//! The raw p-code of the callee is followed to every return with symbolic bytes: a
//! register as it was at entry, an address relative to `sp`, or a constant. So a
//! save counts only where the pushed word has landed, the pop reads that very word
//! and the pop restores those bytes on every path. Guard bytes need the same
//! proof as either word. A store through a pointer is taken not to hit a saved word of the
//! function itself, as everywhere for the return address and the saved registers, unless an
//! address in the frame got out: stored, passed on or computed with. From there on no saved
//! word counts. Nothing of the caller may be in flight at the call, nor of the callee at its
//! return ([`HEADS`]), unless the transfer lands it ([`Lands`]). A block in the callee
//! ends in a computed jump, which has to go back to one proven start.
//!
//! Only registers that the caller reads again, or passes to a declared parameter, are kept
//! ([`demand`]). Others would be one more argument of the next call, or a result that the caller
//! does not have.

use super::super::{location, Loc};
use super::{Groups, Operands, Plan, Stops, OF};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use kuna_base::address::Address;
use kuna_num::opcodes::OpCode;
use std::collections::{BTreeMap, VecDeque};

/// A bit for each byte of the first registers: accumulators and address registers.
pub(crate) type Bytes = u128;
const TRACKED: u64 = Bytes::BITS as u64;
const R0: u64 = 0x40;

/// What a callee does with the registers at its entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Held {
    /// They are the same at every return.
    kept: Bytes,
    /// Those of `kept` that it does not even save. A store of the caller that lands inside it
    /// can hit a saved word, but not these.
    unsaved: Bytes,
    /// It reads them, if only to save them.
    read: Bytes,
    /// A DATA pointer returned alongside a status word.
    result: Option<u16>,
    /// Every return pops the address that the call pushed, and nothing else.
    balanced: bool,
    /// What its caller has in flight lands at the call.
    lands: bool,
}

/// Does what is in flight land when the function at this address is called, and when it
/// returns? In TASKING C it does, unless [`super::kuna_carmelqueues`] keeps it for a reader.
pub(super) type Lands<'a> = &'a dyn Fn(&Address) -> [bool; 2];

/// The counts of what is in flight: memory writes, address registers, and the
/// accumulators as the next issue still reads them.
pub(super) const HEADS: [usize; 5] = [0, 1, 2, 3, OF];
/// Those that a return may not leave behind, nor a call that brings [`Held::unsaved`] back. A
/// store that is late changes no register.
const LEFT_BEHIND: std::ops::Range<usize> = 2..5;

const INSTRUCTIONS: u32 = 128;
const MAX_BODIES: usize = 16;
const MAX_OPS: usize = 1 << 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Byte {
    /// A byte of a register, as it was at entry.
    Entry(u8),
    /// The low or high byte of `sp` at entry plus so many words.
    Stack(u16, bool),
    Known(u8),
    /// What each bit of that [`Byte::Entry`] can become ([`Change`]). [`NOTHING`] if it does not
    /// depend on the entry.
    Bits(u8, [u8; 4]),
    Other,
}

/// Not offsets: the low byte of `ecfg` at entry, and the two of `pacfg`.
const ECFG: u8 = 0x80;
const PACFG: [u8; 2] = [0x81, 0x82];
const NOTHING: u8 = 0xff;
/// `ecfg` has six bits.
const ECFG_BITS: u8 = 0x3f;

/// What a function does with a mode register: the bits that a 0 can leave as 0, those that it can
/// leave as 1, and the same for a 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Change([u16; 4]);

impl Change {
    pub(super) const SAME: Change = Change([0xffff, 0, 0, 0xffff]);
    pub(super) const UNKNOWN: Change = Change([0xffff; 4]);

    pub(super) fn to(value: u64) -> Change {
        let value = value as u16; // cast: a mode register has 16 bits
        Change([!value, value, !value, value])
    }

    /// This, and then `other`.
    pub(super) fn then(self, other: Change) -> Change {
        let ([a, b, c, d], [z0, z1, o0, o1]) = (self.0, other.0);
        Change([a & z0 | b & o0, a & z1 | b & o1, c & z0 | d & o0, c & z1 | d & o1])
    }

    fn or(self, other: Change) -> Change { Change(std::array::from_fn(|i| self.0[i] | other.0[i])) }

    /// The register behind this if it was `before`, where that settles it.
    pub(super) fn apply(self, before: Option<u64>) -> Option<u64> {
        let [ones, zeros] = before.map_or([0xffff; 2], |v| [v as u16, !(v as u16)]); // cast: 16 bits
        let [a, b, c, d] = self.0;
        let (zero, one) = (zeros & a | ones & c, zeros & b | ones & d);
        (zero & one == 0).then_some(u64::from(one))
    }
}

type Word = [Byte; 8];
const UNKNOWN: Word = [Byte::Other; 8];

fn literal(value: u64) -> Word {
    value.to_le_bytes().map(Byte::Known)
}

fn number(word: &Word, size: usize) -> Option<u64> {
    let mut bytes = [0; 8];
    for (to, from) in bytes.iter_mut().zip(word.get(..size)?) {
        let Byte::Known(b) = from else { return None };
        *to = *b;
    }
    Some(u64::from_le_bytes(bytes))
}

fn stack(word: &Word, size: usize) -> Option<u16> {
    match (word[0], word[1]) {
        (Byte::Stack(low, false), Byte::Stack(high, true)) if size == 2 && low == high => Some(low),
        _ => None,
    }
}

fn pointer(at: u16) -> Word {
    let mut word = UNKNOWN;
    word[..2].copy_from_slice(&[Byte::Stack(at, false), Byte::Stack(at, true)]);
    word
}

/// `word` moved up by `count` bytes, or down where it is negative, with zeros behind it.
fn moved(word: &Word, size: usize, count: i64) -> Word {
    std::array::from_fn(|i| match usize::try_from(i as i64 - count) { // cast: below 8
        Ok(from) if from < size => word[from],
        _ => Byte::Known(0),
    })
}

/// Which byte at entry `byte` depends on, and how.
fn table(byte: Byte) -> Option<(u8, [u8; 4])> {
    match byte {
        Byte::Entry(i) if i == ECFG || PACFG.contains(&i) => Some((i, [0xff, 0, 0, 0xff])),
        Byte::Bits(i, table) => Some((i, table)),
        Byte::Known(k) => Some((NOTHING, [!k, k, !k, k])),
        _ => None,
    }
}

fn mode_byte(from: u8, mut table: [u8; 4]) -> Byte {
    if from == ECFG {
        for (t, same) in table.iter_mut().zip([0xff, 0, 0, 0xff]) { *t = *t & ECFG_BITS | same & !ECFG_BITS; }
    }
    let [a, b, c, d] = table;
    if from != NOTHING && table == [0xff, 0, 0, 0xff] { return Byte::Entry(from); }
    if (a | c) & (b | d) == 0 { return Byte::Known(b | d); }
    if table == [0xff; 4] { return Byte::Other; }
    Byte::Bits(from, table)
}

fn both(a: Byte, b: Byte, how: impl Fn([u8; 2], [u8; 2]) -> [u8; 2]) -> Byte {
    let (Some((i, a)), Some((j, b))) = (table(a), table(b)) else { return Byte::Other };
    if i != j && i != NOTHING && j != NOTHING { return Byte::Other; }
    let ([p, q], [r, s]) = (how([a[0], a[1]], [b[0], b[1]]), how([a[2], a[3]], [b[2], b[3]]));
    mode_byte(if i == NOTHING { j } else { i }, [p, q, r, s])
}

fn bitwise(code: OpCode, a: Byte, b: Byte) -> Byte {
    use Byte::Known;
    match (code, a, b) {
        (OpCode::CPUI_INT_AND, Known(0), _) | (OpCode::CPUI_INT_AND, _, Known(0)) => Known(0),
        (OpCode::CPUI_INT_AND, Known(0xff), x) | (OpCode::CPUI_INT_AND, x, Known(0xff)) => x,
        (OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR, Known(0), x)
        | (OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR, x, Known(0)) => x,
        (OpCode::CPUI_INT_AND, a, b) => both(a, b, |[a, b], [c, d]| [a | c, b & d]),
        (OpCode::CPUI_INT_OR, a, b) => both(a, b, |[a, b], [c, d]| [a & c, b | d]),
        (OpCode::CPUI_INT_XOR, a, b) => both(a, b, |[a, b], [c, d]| [a & c | b & d, a & d | b & c]),
        _ => Byte::Other,
    }
}

/// What holds between two operations on every way there.
#[derive(Clone)]
struct State {
    /// Registers and the temporaries of one instruction, where they are not as at entry.
    storage: BTreeMap<(i32, u64), Byte>,
    /// Words relative to `sp` at entry.
    memory: BTreeMap<u16, [Byte; 2]>,
    /// Can an accumulator differ from the copy that each issue keeps for the next one?
    stale: bool,
    /// Can another pointer reach the frame?
    shared: bool,
    at: Option<Address>,
}

/// What a way through a callee ends with.
struct Walked {
    /// The bytes that are back.
    kept: Bytes,
    /// A word in `r0` that is the same at every return.
    result: Option<u16>,
    /// The returns pop just the return address.
    balanced: bool,
    /// Some way stores to DATA memory.
    stores: bool,
}

/// What a call finds on its way.
#[derive(Clone, Copy, PartialEq)]
enum InFlight { Stores, Registers }

struct Body<'a> {
    data: &'a Funcdata,
    operands: &'a Operands,
    calls: &'a BTreeMap<OpId, Held>,
    stops: Stops,
    heads: [Loc; 5],
    sp: Loc,
    /// Index of the space `sp` points into.
    memory: u64,
    /// Go on behind an operation that can change anything, with nothing known.
    forget: bool,
    /// A return lands what is in flight.
    lands: bool,
    /// A word that was pushed counts when it is popped.
    saves: bool,
    frame: Option<Frame<'a>>,
}

/// For [`modes_after`]: the frame of the function is its own. No other pointer reaches it as
/// long as no address in it is stored, passed on or computed with. Then a store through another
/// pointer, or a call, leaves the saved words alone.
struct Frame<'a> {
    /// `ecfg` and `pacfg`.
    modes: [Loc; 2],
    calls: &'a dyn Fn(OpId) -> [Change; 2],
    /// The calls of the next address. They only push it: code that has to know where it is pops it.
    pushes: std::collections::BTreeSet<OpId>,
    /// The counts of what is in flight, which a call leaves at zero.
    counts: &'a [Loc],
}

/// `r0`, `r1`, `r4` and `r5` take pointers to a callee. With `a0` to `a2` they are what it may change.
const POINTERS: [u64; 4] = [R0, R0 + 2, R0 + 8, R0 + 10];

fn convention_keeps(at: u64) -> bool {
    (24..48).contains(&at) || (R0..R0 + 16).contains(&at) && !POINTERS.contains(&(at & !1))
}

impl Body<'_> {
    fn initial(&self, (space, offset): (i32, u64)) -> Byte {
        if let Some(frame) = &self.frame {
            let within = |mode: Loc| offset.checked_sub(mode.1).filter(|&i| space == mode.0 && i < 2);
            match frame.modes.map(within) {
                [Some(i), _] => return if i == 0 { Byte::Entry(ECFG) } else { Byte::Known(0) },
                [_, Some(i)] => return Byte::Entry(PACFG[i as usize]), // cast: 0 or 1
                _ => {}
            }
        }
        let sp = offset.wrapping_sub(self.sp.1);
        if space != self.sp.0 || offset >= TRACKED {
            Byte::Other
        } else if sp < 2 {
            Byte::Stack(0, sp == 1)
        } else {
            Byte::Entry(offset as u8) // cast: below TRACKED
        }
    }

    fn byte(&self, state: &State, at: (i32, u64)) -> Byte {
        state.storage.get(&at).copied().unwrap_or_else(|| self.initial(at))
    }

    fn read(&self, state: &State, at: Loc) -> Word {
        std::array::from_fn(|i| if i < at.2 as usize { self.byte(state, (at.0, at.1 + i as u64)) } else { Byte::Other })
    }

    fn write(&self, state: &mut State, at: Loc, word: &Word) {
        for i in 0..at.2.max(0) as usize {
            state.storage.insert((at.0, at.1 + i as u64), word.get(i).copied().unwrap_or(Byte::Other));
        }
    }

    fn value(&self, state: &State, vn: VarnodeId) -> Option<(Word, usize)> {
        let node = self.data.vbank().get(vn)?;
        let size = usize::try_from(node.get_size()).ok().filter(|n| (1..=8).contains(n))?;
        if node.is_constant() {
            return Some((literal(node.get_offset()), size));
        }
        Some((self.read(state, location(self.data, vn)?), size))
    }

    /// Is nothing in flight in these stages? The copies of the accumulators do not
    /// matter while they are equal to the registers.
    fn settled(&self, state: &State, heads: &[Loc]) -> bool {
        heads.iter().all(|&at| {
            number(&self.read(state, at), at.2 as usize) == Some(0) || at == self.heads[4] && !state.stale
        })
    }

    fn in_flight(&self, state: &State) -> Option<InFlight> {
        if self.settled(state, &self.heads) { return None; }
        Some(if self.settled(state, &self.heads[LEFT_BEHIND]) { InFlight::Stores } else { InFlight::Registers })
    }

    /// `write` of an operation. The mask of the copies is set right behind them.
    fn assign(&self, state: &mut State, at: Loc, word: &Word) {
        if at == self.heads[4] {
            state.stale = number(word, at.2 as usize).is_none();
        } else if at.overlaps(self.heads[4]) || self.operands.written(at) != 0 {
            state.stale = true;
        }
        self.write(state, at, word);
    }

    /// Keep what both ways agree on. Did `old` lose anything?
    fn merge(&self, old: &mut State, new: &State) -> bool {
        let mut changed = false;
        for &at in new.storage.keys() {
            old.storage.entry(at).or_insert_with(|| self.initial(at));
        }
        for (&at, byte) in &mut old.storage {
            let other = self.byte(new, at);
            if *byte != Byte::Other && *byte != other {
                let both = if self.frame.is_some() { both(*byte, other, |[a, b], [c, d]| [a | c, b | d]) } else { Byte::Other };
                changed |= *byte != both;
                *byte = both;
            }
        }
        if new.stale && !old.stale {
            old.stale = true;
            changed = true;
        }
        if new.shared && !old.shared {
            old.shared = true;
            changed = true;
        }
        let words = old.memory.len();
        old.memory.retain(|at, word| new.memory.get(at) == Some(word));
        if old.at != new.at {
            changed |= old.at.take().is_some();
        }
        changed || words != old.memory.len()
    }

    fn compute(&self, state: &State, id: OpId, size: usize) -> Option<Word> {
        let op = self.data.obank().get(id)?;
        let (a, width) = self.value(state, op.get_in(0)?)?;
        let second = if op.num_input() > 1 { Some(self.value(state, op.get_in(1)?)?) } else { None };
        let count = second.and_then(|(b, n)| number(&b, n));
        if let (Some(x), true) = (number(&a, width), second.is_none() || count.is_some()) {
            let behavior = self.data.get_arch().op_behavior(op.code())?;
            return match count {
                None if behavior.is_unary() => behavior.evaluate_unary(size as i32, width as i32, x).ok(),
                Some(y) if !behavior.is_unary() => behavior.evaluate_binary(size as i32, width as i32, x, y).ok(),
                _ => None,
            }.map(literal);
        }
        match (op.code(), second) {
            (OpCode::CPUI_COPY, _) => Some(a),
            (OpCode::CPUI_INT_ZEXT, _) => Some(moved(&a, width, 0)),
            (OpCode::CPUI_INT_SEXT, _) => {
                let fill = match a[width - 1] {
                    Byte::Known(top) => Byte::Known(if top & 0x80 != 0 { 0xff } else { 0 }),
                    _ => Byte::Other,
                };
                Some(std::array::from_fn(|i| if i < width { a[i] } else { fill }))
            }
            (OpCode::CPUI_SUBPIECE, _) => Some(moved(&a, width, -i64::try_from(count?).ok()?)),
            (OpCode::CPUI_PIECE, Some((low, n))) => {
                Some(std::array::from_fn(|i| if i < n { low[i] } else { a[i - n] }))
            }
            (OpCode::CPUI_INT_LEFT | OpCode::CPUI_INT_RIGHT, _) => {
                let bytes = i64::try_from(count.filter(|n| n % 8 == 0 && *n < 64)? / 8).ok()?;
                Some(moved(&a, width, if op.code() == OpCode::CPUI_INT_LEFT { bytes } else { -bytes }))
            }
            (OpCode::CPUI_BOOL_AND, Some((b, _))) if a[0] == Byte::Known(0) || b[0] == Byte::Known(0) => Some(literal(0)),
            (code @ (OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR), Some((b, _))) => {
                Some(std::array::from_fn(|i| bitwise(code, a[i], b[i])))
            }
            (code @ (OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB), Some((b, _))) if size == 2 => {
                let step = |n: u64| n as u16; // cast: DATA addresses wrap
                match (stack(&a, width), count) {
                    (Some(at), Some(n)) if code == OpCode::CPUI_INT_ADD => Some(pointer(at.wrapping_add(step(n)))),
                    (Some(at), Some(n)) => Some(pointer(at.wrapping_sub(step(n)))),
                    _ if code == OpCode::CPUI_INT_ADD => {
                        Some(pointer(stack(&b, 2)?.wrapping_add(step(number(&a, width)?))))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The registers behind an address in their space, `None` for a memory access.
    /// The outer `None` gives up.
    fn indexed(&self, state: &State, id: OpId, value: VarnodeId) -> Option<Option<Loc>> {
        let op = self.data.obank().get(id)?;
        let (space, n) = self.value(state, op.get_in(0)?)?;
        if number(&space, n)? != self.sp.0 as u64 {
            return Some(None);
        }
        let (at, n) = self.value(state, op.get_in(1)?)?;
        Some(Some(Loc(self.sp.0, number(&at, n)?, self.data.vbank().get(value)?.get_size())))
    }

    /// `None` where the operation can change anything.
    fn step(&self, state: &mut State, id: OpId) -> Option<()> {
        let data = self.data;
        let op = data.obank().get(id)?;
        if state.at.as_ref() != Some(op.get_addr()) {
            state.storage.retain(|at, _| at.0 == self.sp.0);
            state.at = Some(op.get_addr().clone());
        }
        let word = |state: &State, slot| {
            let (space, n) = self.value(state, op.get_in(0)?)?;
            let (at, size) = self.value(state, op.get_in(slot)?)?;
            Some((number(&space, n)? == self.memory, stack(&at, size)))
        };
        match op.code() {
            OpCode::CPUI_CALLOTHER => {
                let (id, n) = self.value(state, op.get_in(0)?)?;
                if op.get_out().is_none() && self.stops.contains(number(&id, n)) { return Some(()); }
                if !self.forget { return None; }
                state.storage = (0..TRACKED).map(|at| ((self.sp.0, at), Byte::Other)).collect();
                state.memory.clear();
                state.shared = true;
                state.stale = true;
                return Some(());
            }
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND if self.frame.is_some() => {
                let frame = self.frame.as_ref()?;
                if frame.pushes.contains(&id) { return Some(()); }
                // The return pops the address that the call pushed.
                let sp = stack(&self.read(state, self.sp), 2).map(|sp| sp.wrapping_add(2));
                state.shared |= sp.is_none()
                    || POINTERS.iter().any(|&at| stack(&self.read(state, Loc(self.sp.0, at, 2)), 2).is_some());
                state.storage.retain(|at, _| at.0 == self.sp.0 && (at.1 >= TRACKED || convention_keeps(at.1)
                    || frame.modes.iter().any(|mode| mode.overlaps(Loc(at.0, at.1, 1)))));
                for at in (0..TRACKED).filter(|&at| !convention_keeps(at)) {
                    if !frame.modes.iter().any(|mode| mode.overlaps(Loc(self.sp.0, at, 1))) { state.storage.insert((self.sp.0, at), Byte::Other); }
                }
                for (mode, change) in frame.modes.into_iter().zip((frame.calls)(id)) {
                    if change == Change::SAME { continue; }
                    let word = self.read(state, mode);
                    let after = std::array::from_fn(|i| {
                        if i > 1 { return Byte::Other; }
                        let [z0, z1, o0, o1] = change.0.map(|bits| bits.to_le_bytes()[i]);
                        let (from, [a, b, c, d]) = table(word[i]).unwrap_or((NOTHING, [0xff; 4]));
                        mode_byte(from, [a & z0 | b & o0, a & z1 | b & o1, c & z0 | d & o0, c & z1 | d & o1])
                    });
                    self.write(state, mode, &after);
                }
                for &count in frame.counts { self.write(state, count, &literal(0)); }
                self.write(state, self.sp, &sp.map_or(UNKNOWN, pointer));
                // What lies below was popped, and the callee uses it.
                if state.shared { state.memory.clear(); }
                if let Some(sp) = sp { state.memory.retain(|&at, _| at.wrapping_sub(sp) < 0x8000); }
                state.stale = true;
                return Some(());
            }
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                let held = self.calls.get(&id).copied().unwrap_or_default();
                let kept = match self.in_flight(state).filter(|_| !held.lands) {
                    None => held.kept,
                    Some(InFlight::Stores) => held.unsaved,
                    Some(InFlight::Registers) => 0,
                };
                // The return pops the address that the call pushed.
                let sp = stack(&self.read(state, self.sp), 2).filter(|_| held.balanced).map(|sp| sp.wrapping_add(2));
                state.shared |= sp.is_none() || (0..TRACKED).any(|at| {
                    !self.sp.overlaps(Loc(self.sp.0, at, 1)) && matches!(self.byte(state, (self.sp.0, at)), Byte::Stack(..))
                });
                state.storage.retain(|at, _| at.0 != self.sp.0 || at.1 < TRACKED && kept >> at.1 & 1 != 0);
                for at in (0..TRACKED).filter(|at| kept >> at & 1 == 0) {
                    state.storage.insert((self.sp.0, at), Byte::Other);
                }
                self.write(state, self.sp, &sp.map_or(UNKNOWN, pointer));
                // What lies below was popped, and the callee uses it.
                state.memory.retain(|&at, _| !state.shared && sp.is_some_and(|sp| at.wrapping_sub(sp) < 0x8000));
                state.stale = true;
                return Some(());
            }
            OpCode::CPUI_STORE => {
                let from = op.get_in(2)?;
                let value = self.value(state, from);
                match self.indexed(state, id, from)? {
                    Some(at) => self.assign(state, at, &value.map_or(UNKNOWN, |v| v.0)),
                    None => {
                        let (here, to) = word(state, 1)?;
                        if value.is_some_and(|(v, _)| v.iter().any(|b| matches!(b, Byte::Stack(..)))) { state.shared = true; }
                        if state.shared && here && to.is_none() { state.memory.clear(); }
                        let size = self.data.vbank().get(from)?.get_size();
                        if let Some(at) = to.filter(|_| here && self.saves) {
                            let v = value.map_or(UNKNOWN, |v| v.0);
                            for i in 0..(size.clamp(0, 8) as usize).div_ceil(2) { // cast: 0 to 8
                                state.memory.insert(at.wrapping_add(2 * i as u16), [v[2 * i], v[2 * i + 1]]); // cast: below 4
                            }
                            if size > 8 { state.memory.clear(); }
                        }
                    }
                }
                return Some(());
            }
            _ => {}
        }
        let Some(out) = op.get_out() else { return Some(()) };
        let at = location(data, out)?;
        let size = at.2 as usize;
        let from_frame = !matches!(op.code(), OpCode::CPUI_LOAD | OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL)
            && (0..op.num_input()).filter_map(|i| self.value(state, op.get_in(i)?)).any(|(v, n)| {
                v[..n].iter().any(|b| matches!(b, Byte::Stack(..)))
            });
        let result = if op.code() == OpCode::CPUI_LOAD {
            match self.indexed(state, id, out) {
                Some(Some(from)) if size <= 8 => self.read(state, from),
                Some(None) if size == 2 => {
                    let saved = word(state, 1).filter(|w| w.0).and_then(|w| state.memory.get(&w.1?));
                    let mut loaded = UNKNOWN;
                    if let Some(saved) = saved { loaded[..2].copy_from_slice(saved); }
                    loaded
                }
                _ => UNKNOWN,
            }
        } else if size <= 8 {
            self.compute(state, id, size).unwrap_or(UNKNOWN)
        } else {
            UNKNOWN
        };
        // Something else than another address in the frame came out of one.
        if from_frame && stack(&result, size).is_none() {
            state.shared = true;
            state.memory.clear();
        }
        if at.0 as u64 != self.memory { self.assign(state, at, &result); }
        Some(())
    }

    /// What holds at every return, whatever way leads there.
    fn follow(&self) -> Option<Walked> {
        let mut first = State { storage: BTreeMap::new(), memory: BTreeMap::new(), stale: false, shared: false, at: None };
        for at in self.heads { self.write(&mut first, at, &literal(0)); }
        let mut exits = BTreeMap::new();
        let mut stores = false;
        self.walk(first, |id, code, state| {
            stores |= code == OpCode::CPUI_STORE && self.data.obank().get(id)
                .and_then(|op| self.value(state, op.get_in(0)?))
                .is_some_and(|(space, n)| number(&space, n) == Some(self.memory));
            if code != OpCode::CPUI_RETURN { return; }
            let back = (0..TRACKED).filter(|&at| {
                self.byte(state, (self.sp.0, at)) == Byte::Entry(at as u8) // cast: below TRACKED
            }).fold(0, |bytes, at| bytes | 1 << at);
            let balanced = stack(&self.read(state, self.sp), 2) == Some(2);
            let exit = if self.lands || self.settled(state, &self.heads[LEFT_BEHIND]) {
                let r0 = self.read(state, Loc(self.sp.0, R0, 2));
                (back, number(&r0, 2).and_then(|n| u16::try_from(n).ok()), balanced)
            } else {
                (0, None, balanced)
            };
            exits.insert(id, exit);
        })?;
        let (kept, result, balanced) = exits.into_values().reduce(|(a, x, s), (b, y, t)| (a & b, x.filter(|_| x == y), s && t))?;
        Some(Walked { kept, result, balanced, stores })
    }

    /// What is in flight at each call, whatever way leads there and whatever the
    /// function was entered with.
    fn at_calls(&self) -> Option<BTreeMap<OpId, Option<InFlight>>> {
        let mut calls = BTreeMap::new();
        let first = State { storage: BTreeMap::new(), memory: BTreeMap::new(), stale: true, shared: false, at: None };
        self.walk(first, |id, code, state| {
            if code == OpCode::CPUI_CALL { calls.insert(id, self.in_flight(state)); }
        })?;
        Some(calls)
    }

    /// Show `visit` what holds before each operation. A later visit of the same one has
    /// lost more, so the last one counts. `None` where the walk gives up.
    fn walk(&self, first: State, mut visit: impl FnMut(OpId, OpCode, &State)) -> Option<()> {
        let data = self.data;
        if data.bblocks_get_size() == 0 { return None; }
        let entry = data.bblocks_get_block(0);
        let mut states = BTreeMap::from([(entry, first)]);
        let mut queue = VecDeque::from([entry]);
        let mut left = MAX_OPS;
        loop {
            // Down the function, so that what several ways bring is followed once. The order does
            // not change the result.
            let first = (0..queue.len()).min_by_key(|&i| if self.frame.is_some() { data.bblocks_ref().block(queue[i]).get_index() } else { 0 });
            let Some(bb) = first.and_then(|i| queue.remove(i)) else { break };
            let block = data.bblocks_ref().block(bb);
            let mut state = states.get(&bb)?.clone();
            let mut taken = None;
            for id in data.bb_ops(bb) {
                left = left.checked_sub(1)?;
                let op = data.obank().get(id)?;
                visit(id, op.code(), &state);
                self.step(&mut state, id)?;
                if op.code() == OpCode::CPUI_CBRANCH && block.size_out() == 2 && data.bb_op_tail(bb) == Some(id) {
                    let test = self.value(&state, op.get_in(1)?).and_then(|(v, n)| number(&v, n));
                    taken = test.map(|v| i32::from((v != 0) != op.is_boolean_flip()));
                }
            }
            let end = data.bb_op_tail(bb).and_then(|id| data.obank().get(id)).map(|op| op.get_addr());
            // Temporaries end with their instruction.
            let starts = |next| data.bb_ops(next).into_iter().next().and_then(|id| data.obank().get(id)).is_some_and(|op| Some(op.get_addr()) != end);
            let edges = || (0..block.size_out()).filter(|&edge| taken.is_none_or(|t| t == edge)).map(|edge| block.get_out(edge));
            if self.frame.is_some() && edges().all(starts) { state.storage.retain(|at, _| at.0 == self.sp.0); }
            for next in edges() {
                let changed = match states.get_mut(&next) {
                    Some(old) => self.merge(old, &state),
                    None => { states.insert(next, state.clone()); true }
                };
                if changed && !queue.contains(&next) { queue.push_back(next); }
            }
        }
        Some(())
    }
}

/// What `body` does with `ecfg` and `pacfg` up to its returns, and up to each call and each of `reads`. A function can
/// save them in its own frame and pop them again, or change some bits. `late` are the counts of what
/// can still write them, and `calls` says what a call does with them, if it leaves nothing in flight.
/// `runs_on` says it for the function behind this one, where the code goes on into it.
#[allow(clippy::too_many_arguments)]
pub(super) fn modes_after(
    body: &Funcdata, operands: &Operands, stops: Stops, modes: [Loc; 2], heads: [Loc; 5], counts: &[Loc], late: &[Loc],
    landed: impl Fn(OpId) -> bool, calls: &dyn Fn(OpId) -> [Change; 2], runs_on: impl Fn(OpId) -> Option<[Change; 2]>,
    reads: &std::collections::BTreeSet<OpId>,
) -> Option<([Change; 2], BTreeMap<OpId, [Change; 2]>)> {
    let base = || {
        let stack = body.get_arch().manage().get_stack_space()?;
        let sp = stack.get_spacebase(0).ok()?;
        Some((Loc(sp.space.as_ref()?.get_index(), sp.offset, sp.size as i32), stack.get_contain()?.get_index() as u64))
    };
    let whole = jumps_known(body) && body.obank().iter_alive().all(|id| {
        let op = body.obank().get(id).unwrap();
        (op.get_halt_type() == 0 || runs_on(id).is_some()) && (!op.is_call() || op.code() == OpCode::CPUI_CALLOTHER || landed(id))
    });
    let (sp, memory) = base().filter(|_| whole)?;
    let held = BTreeMap::new();
    let sites: std::collections::BTreeSet<u64> = body.obank().iter_alive().map(|id| body.obank().get(id).unwrap().get_addr().get_offset()).collect();
    let pushes = body.call_specs().iter().filter(|fc| {
        let at = body.obank().get(fc.get_op()).unwrap().get_addr().get_offset();
        sites.range(at + 1..).next() == Some(&fc.get_entry_address().get_offset())
    }).map(|fc| fc.get_op()).collect();
    let walk = Body { data: body, operands, calls: &held, stops, heads, sp, memory, lands: false, saves: true, forget: false, frame: Some(Frame { modes, calls, pushes, counts }) };
    let mut first = State { storage: BTreeMap::new(), memory: BTreeMap::new(), stale: false, shared: false, at: None };
    for &count in counts { walk.write(&mut first, count, &literal(0)); }
    let mut seen: BTreeMap<OpId, [Change; 2]> = BTreeMap::new();
    let mut returns = std::collections::BTreeSet::new();
    walk.walk(first, |id, code, state| {
        if code == OpCode::CPUI_RETURN { returns.insert(id); }
        else if !matches!(code, OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) && !reads.contains(&id) { return; }
        // A read sees the register, not what is still on its way there.
        let landed = reads.contains(&id) || late.iter().all(|&at| number(&walk.read(state, at), at.2 as usize) == Some(0)); // cast: a register's size
        // Behind a return the stack is as the caller had it, or this is none.
        let whole = code != OpCode::CPUI_RETURN || stack(&walk.read(state, sp), 2) == Some(if runs_on(id).is_some() { 0 } else { 2 });
        seen.insert(id, std::array::from_fn(|i| {
            if !landed || !whole { return Change::UNKNOWN; }
            let own = if i == 0 { [ECFG, NOTHING] } else { PACFG };
            let word = walk.read(state, modes[i]);
            let [low, high] = [0, 1].map(|b| match table(word[b]) {
                Some((from, table)) if from == own[b] || from == NOTHING => table,
                _ => [0xff; 4],
            });
            let change = Change(std::array::from_fn(|i| u16::from_le_bytes([low[i], high[i]])));
            runs_on(id).map_or(change, |next| change.then(next[i]))
        }));
    })?;
    // The upper bits of `ecfg` are zero before and after.
    let six = |change: &mut Change| if *change != Change::UNKNOWN {
        for (bits, same) in change.0.iter_mut().zip(Change::SAME.0) { *bits = *bits & u16::from(ECFG_BITS) | same & !u16::from(ECFG_BITS); }
    };
    seen.values_mut().for_each(|changes| six(&mut changes[0]));
    let all = returns.iter().filter_map(|id| seen.remove(id)).reduce(|a, b| [a[0].or(b[0]), a[1].or(b[1])])?;
    Some((all, seen))
}

/// Does every way through `body` end in a return? The jump at the end of a block may go
/// back to a start that is proven (`FlowInfo::close_loops`). Without its table it can
/// go anywhere, also into a block of the caller.
fn returns(body: &Funcdata) -> bool {
    jumps_known(body) && body.obank().iter_alive().all(|id| {
        let op = body.obank().get(id).unwrap();
        op.get_halt_type() == 0 && op.code() != OpCode::CPUI_CALLIND
    })
}

fn jumps_known(body: &Funcdata) -> bool {
    body.obank().iter_alive().filter(|&id| body.obank().get(id).is_some_and(|op| op.code() == OpCode::CPUI_BRANCHIND))
        .all(|id| body.find_jump_table_index(id).is_some())
}

/// A bare `return` keeps everything, and is also what a stub or a placeholder looks like.
/// Instructions in the slots of the `return` have its address, so there a store tells.
fn works(body: &Funcdata) -> bool {
    let mut at = body.obank().iter_alive().filter_map(|id| body.obank().get(id)).map(|op| op.get_addr());
    let first = at.next();
    at.any(|at| Some(at) != first)
}

/// Follows callees, and theirs. A cycle proves nothing, nor does a body past `left`.
struct Callees<'a, L> {
    lift: L,
    operands: &'a Operands,
    stops: Stops,
    heads: [Loc; 5],
    sp: Loc,
    memory: u64,
    space: i32,
    captured: &'a [Loc],
    lands: Lands<'a>,
    known: &'a mut BTreeMap<u64, Held>,
    left: usize,
}

impl<L: FnMut(&Address, u32) -> Option<Funcdata>> Callees<'_, L> {
    fn held(&mut self, at: &Address) -> Held {
        let nothing = Held::default();
        if at.is_invalid() || at.get_space().map(|s| s.get_index()) != Some(self.space) { return nothing; }
        if let Some(&held) = self.known.get(&at.get_offset()) { return held; }
        let Some(left) = self.left.checked_sub(1) else { return nothing };
        self.left = left;
        self.known.insert(at.get_offset(), nothing);
        let Some(body) = (self.lift)(at, INSTRUCTIONS).filter(returns) else { return nothing };
        let calls = body.call_specs().iter().map(|fc| (fc.get_op(), self.held(fc.get_entry_address()))).collect();
        let (operands, stops, heads, sp, memory) = (self.operands, self.stops, self.heads, self.sp, self.memory);
        let [enters, leaves] = (self.lands)(at);
        let mut walk = Body {
            data: &body, operands, calls: &calls, stops, heads, sp, memory, lands: leaves, saves: true, forget: false, frame: None,
        };
        let Some(Walked { kept, result, balanced, stores }) = walk.follow().filter(|found| found.stores || works(&body)) else { return nothing };
        // Without a store there is no saved word.
        let unsaved = if kept == 0 || !stores { kept } else {
            walk.saves = false;
            walk.follow().map_or(0, |found| found.kept & kept)
        };
        let (read, _) = demand(&body, self.captured, sp.0, |id| calls.get(&id).copied().unwrap_or_default());
        let held = Held { kept, unsaved, read, result, balanced, lands: enters };
        self.known.insert(at.get_offset(), held);
        held
    }
}

fn bits(at: Loc, space: i32) -> Bytes {
    if at.0 != space { return 0; }
    (at.1..at.1.saturating_add(at.2 as u64).min(TRACKED)).fold(0, |bytes, at| bytes | 1 << at)
}

/// The registers that `data` reads before it writes them, from its entry and behind each call.
/// Every issue copies the accumulators for the next one, and a late write of a
/// register saves its old word. Neither uses the value. `through` says which registers a
/// call hands on to the code behind it, and which it reads.
fn demand(
    data: &Funcdata, captured: &[Loc], space: i32, through: impl Fn(OpId) -> Held,
) -> (Bytes, BTreeMap<OpId, Bytes>) {
    let live_before = |bb: BlockId, mut live: Bytes, calls: &mut BTreeMap<OpId, Bytes>| {
        for id in data.bb_ops(bb).into_iter().rev() {
            let op = data.obank().get(id).unwrap();
            if matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
                calls.insert(id, live);
                let held = through(id);
                live = live & held.kept | held.read;
                continue;
            }
            let out = op.get_out().and_then(|v| location(data, v));
            if let Some(out) = out { live &= !bits(out, space); }
            let saved = op.code() == OpCode::CPUI_STORE
                && op.get_in(0).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.get_offset() == space as u64);
            if !saved && !out.is_some_and(|out| captured.contains(&out)) {
                live |= (0..op.num_input()).filter_map(|i| location(data, op.get_in(i)?)).fold(0, |b, at| b | bits(at, space));
            }
        }
        live
    };
    let (mut before, mut calls) = (BTreeMap::new(), BTreeMap::new());
    loop {
        let mut changed = false;
        for i in (0..data.bblocks_get_size()).rev() {
            let bb = data.bblocks_get_block(i);
            let block = data.bblocks_ref().block(bb);
            let after = (0..block.size_out()).fold(0, |live, i| live | before.get(&block.get_out(i)).copied().unwrap_or(0));
            let live = live_before(bb, after, &mut calls);
            changed |= before.insert(bb, live).unwrap_or(0) != live;
        }
        if !changed {
            let entry = (data.bblocks_get_size() != 0).then(|| data.bblocks_get_block(0));
            return (entry.and_then(|bb| before.get(&bb).copied()).unwrap_or(0), calls);
        }
    }
}

/// Heritage can ask for a whole register where the code reads one part.
fn whole(bytes: Bytes) -> Bytes {
    let registers = (0..6).map(|n| (0x1f as Bytes) << (8 * n)).chain((0x40..TRACKED).step_by(2).map(|at| (3 as Bytes) << at));
    registers.filter(|register| bytes & register != 0).fold(0, |all, register| all | register)
}

/// The bytes that each direct call of the raw body `data` leaves as they were, where
/// nothing is in flight at the call whatever way leads there. Unlike [`find`] this does not
/// ask whether they are read again. `wanted` says which callees to look at, and `known`
/// keeps what was found for them.
pub(super) fn left_alone(
    data: &Funcdata, operands: &Operands, groups: &Groups, stops: Stops, wanted: impl Fn(&Address) -> bool,
    known: &mut BTreeMap<u64, Held>, mut lift: impl FnMut(&Address, u32) -> Option<Funcdata>,
) -> BTreeMap<OpId, Bytes> {
    let base = || {
        let stack = data.get_arch().manage().get_stack_space()?;
        let sp = stack.get_spacebase(0).ok()?;
        let space = data.get_address().get_space()?.get_index();
        Some((Loc(sp.space.as_ref()?.get_index(), sp.offset, sp.size as i32), stack.get_contain()?.get_index() as u64, space))
    };
    let Some((sp, memory, space)) = base() else { return BTreeMap::new() };
    let captured: Vec<Loc> = groups[OF].payload.iter().map(|field| field.location()).collect();
    let heads = HEADS.map(|i| groups[i].count_location());
    let mut found: BTreeMap<OpId, Bytes> = BTreeMap::new();
    for fc in data.call_specs().iter().filter(|fc| wanted(fc.get_entry_address())) {
        let mut callees =
            Callees { lift: &mut lift, operands, stops, heads, sp, memory, space, captured: &captured, lands: &|_| [false; 2], known, left: MAX_BODIES };
        let kept = callees.held(fc.get_entry_address()).kept;
        if kept != 0 {
            found.insert(fc.get_op(), kept);
        }
    }
    if !found.is_empty() {
        let calls = BTreeMap::new();
        let body = Body { data, operands, calls: &calls, stops, heads, sp, memory, lands: false, saves: true, forget: false, frame: None };
        let in_flight = if jumps_known(data) { body.at_calls() } else { None }.unwrap_or_default();
        found.retain(|call, _| in_flight.get(call) == Some(&None));
    }
    found
}

/// The bytes of both operands that do not matter to an operation of the raw body `data`,
/// whatever way leads there: all if the result is a constant, and for an AND those where the
/// other operand is zero. So a sum that cannot saturate does not depend on the test for it.
/// That depends on the register `mode`: only a body that writes it is followed.
pub(super) fn idle_operands(
    data: &Funcdata, operands: &Operands, groups: &Groups, stops: Stops, mode: Loc,
) -> BTreeMap<OpId, [u8; 2]> {
    let writes = |id| data.obank().get(id).and_then(|op| location(data, op.get_out()?)).is_some_and(|at| at.overlaps(mode));
    if !data.obank().iter_alive().any(writes) || !jumps_known(data) {
        return BTreeMap::new();
    }
    let base = || {
        let stack = data.get_arch().manage().get_stack_space()?;
        let sp = stack.get_spacebase(0).ok()?;
        Some((Loc(sp.space.as_ref()?.get_index(), sp.offset, sp.size as i32), stack.get_contain()?.get_index() as u64))
    };
    let Some((sp, memory)) = base() else { return BTreeMap::new() };
    let calls = BTreeMap::new();
    let body = Body { data, operands, calls: &calls, stops, heads: HEADS.map(|i| groups[i].count_location()), sp, memory, lands: false, saves: true, forget: true, frame: None };
    let first = State { storage: BTreeMap::new(), memory: BTreeMap::new(), stale: true, shared: false, at: None };
    let mut idle = BTreeMap::new();
    let done = body.walk(first, |id, code, state| {
        // A later visit knows less, so it replaces what an earlier one found.
        idle.remove(&id);
        let Some(op) = data.obank().get(id) else { return };
        let size = op.get_out().and_then(|vn| data.vbank().get(vn)).map_or(0, |v| v.get_size() as usize);
        if (1..=8).contains(&size) && body.compute(state, id, size).is_some_and(|word| number(&word, size).is_some()) {
            idle.insert(id, [0xff; 2]);
            return;
        }
        if code != OpCode::CPUI_INT_AND { return; }
        let zero = [1, 0].map(|slot| {
            let Some((word, size)) = op.get_in(slot).and_then(|vn| body.value(state, vn)) else { return 0 };
            (0..size).filter(|&i| word[i] == Byte::Known(0)).fold(0, |bytes, i| bytes | 1 << i)
        });
        if zero != [0; 2] { idle.insert(id, zero); }
    });
    if done.is_some() { idle } else { BTreeMap::new() }
}

/// The bytes that each direct call of `data` leaves as they were, of the registers
/// that are read again.
pub(super) fn find(
    data: &Funcdata, operands: &Operands, groups: &Groups, plan: &Plan, stops: Stops, lands: Lands<'_>,
    mut lift: impl FnMut(&Address, u32) -> Option<Funcdata>,
) -> BTreeMap<OpId, Held> {
    let empty = |exit: &super::Escape, heads: &[usize]| heads.iter().all(|&i| exit.count[i] == Some(0));
    let mut in_flight: BTreeMap<OpId, Option<InFlight>> = plan.escapes.iter().filter(|exit| exit.call).map(|exit| (exit.id, {
        if empty(exit, &HEADS) { None } else if empty(exit, &HEADS[LEFT_BEHIND]) { Some(InFlight::Stores) } else { Some(InFlight::Registers) }
    })).collect();
    for fc in data.call_specs() {
        if lands(fc.get_entry_address())[0] { in_flight.insert(fc.get_op(), None); }
    }
    let base = || {
        let stack = data.get_arch().manage().get_stack_space()?;
        let sp = stack.get_spacebase(0).ok()?;
        Some((Loc(sp.space.as_ref()?.get_index(), sp.offset, sp.size as i32), stack.get_contain()?.get_index() as u64))
    };
    let Some((sp, memory)) = base().filter(|_| !data.call_specs().is_empty()) else { return BTreeMap::new() };
    let Some(space) = data.get_address().get_space().map(|s| s.get_index()) else { return BTreeMap::new() };
    let captured: Vec<Loc> = groups[OF].payload.iter().map(|field| field.location()).collect();
    let heads = HEADS.map(|i| groups[i].count_location());
    // The plan forgets every count at a late write of an address register, also in a slot of
    // the call. Here the write only changes the word it names.
    if in_flight.values().any(Option::is_some) && jumps_known(data) {
        let calls = BTreeMap::new();
        let walk = Body { data, operands, calls: &calls, stops, heads, sp, memory, lands: false, saves: true, forget: false, frame: None };
        for (call, found) in walk.at_calls().unwrap_or_default() {
            in_flight.entry(call).and_modify(|old| if *old == Some(InFlight::Registers) || found.is_none() { *old = found; }).or_insert(found);
        }
    }
    let mut known = BTreeMap::from([(data.get_address().get_offset(), Held::default())]);
    let direct: Vec<_> = data.call_specs().iter().filter(|fc| {
        !matches!(in_flight.get(&fc.get_op()), None | Some(Some(InFlight::Registers))) && data.obank().get(fc.get_op()).is_some_and(|op| op.code() == OpCode::CPUI_CALL)
    }).collect();
    // A declared parameter is read at the call, as by an instruction of the caller.
    let passed: BTreeMap<OpId, Bytes> = data.call_specs().iter().filter(|fc| fc.proto().is_input_locked() && fc.proto().has_store()).map(|fc| {
        let params = (0..fc.proto().num_params()).filter_map(|i| fc.proto().get_param(i));
        let read = params.filter_map(|param| {
            let at = param.get_address();
            Some(bits(Loc(at.get_space()?.get_index(), at.get_offset(), param.get_size()), sp.0))
        });
        (fc.get_op(), read.fold(0, |all, one| all | one))
    }).collect();
    // What a `keeps` directive says lets a register through here too.
    let stated: BTreeMap<OpId, Bytes> = data.call_specs().iter().filter_map(|fc| {
        let arch = data.get_arch();
        let entry = arch.stated_kept_registers.get(fc.get_entry_address());
        let site = if arch.kept_at_calls.is_empty() { None } else {
            data.obank().get(fc.get_op()).and_then(|op| arch.kept_at_calls.get(op.get_addr()))
        };
        if entry.is_none() && site.is_none() { return None; }
        let bytes = entry.into_iter().chain(site).flatten().filter_map(|(at, size)| Some(bits(Loc(at.get_space()?.get_index(), at.get_offset(), *size), sp.0)));
        Some((fc.get_op(), bytes.fold(0, |all, one| all | one)))
    }).collect();
    let mut found: BTreeMap<OpId, Held> = BTreeMap::new();
    // A pointer that is only handed to the next call is read there.
    let pointers = Bytes::MAX << R0;
    let mut taken: BTreeMap<OpId, Bytes> = BTreeMap::new();
    if direct.len() > 1 {
        for fc in &direct {
            let mut callees = Callees {
                lift: &mut lift, operands, stops, heads, sp, memory, space, captured: &captured, lands, known: &mut known, left: MAX_BODIES,
            };
            taken.insert(fc.get_op(), callees.held(fc.get_entry_address()).read & pointers);
        }
    }
    loop {
        let (_, read) = demand(data, &captured, sp.0, |id| {
            let read = passed.get(&id).copied().unwrap_or(0) | taken.get(&id).copied().unwrap_or(0);
            let kept = found.get(&id).map_or(0, |held| held.kept) | stated.get(&id).copied().unwrap_or(0);
            Held { kept, read, ..Held::default() }
        });
        let mut more = false;
        for fc in &direct {
            let read = whole(read.get(&fc.get_op()).copied().unwrap_or(0));
            if read == 0 { continue; }
            let mut callees = Callees {
                lift: &mut lift, operands, stops, heads, sp, memory, space, captured: &captured, lands, known: &mut known, left: MAX_BODIES,
            };
            let callee = callees.held(fc.get_entry_address());
            let result = callee.result.filter(|_| {
                let proto = fc.proto();
                if read & (3 << R0) == 0 || read & 3 == 0 || !proto.is_output_locked()
                    || !proto.has_store() || proto.has_effect_override()
                {
                    return false;
                }
                // Only a second result. Never replace a declared pointer return.
                let status = proto.get_output();
                let at = status.get_address();
                status.get_size() == 2 && at.get_offset() == 0 && at.get_space().is_some_and(|s| s.get_index() == sp.0)
            });
            let (kept, result) = match in_flight[&fc.get_op()] {
                None => (callee.kept, result),
                Some(_) => (callee.unsaved, None),
            };
            let held = Held { kept: read & kept, read: read & callee.read, result, ..callee };
            // Another call in front of this one can have the same register to keep now.
            if held.kept != 0 || held.result.is_some() { more |= found.insert(fc.get_op(), held) != Some(held); }
        }
        if !more { return found; }
    }
}

/// What the call `call` does with `[at, at+size)`, and all bytes of that range.
fn asked(data: &Funcdata, call: OpId, at: &Address, size: i32) -> Option<(Held, Bytes)> {
    let held = data.kuna_kept_registers.get(&call)?;
    let sp = data.get_arch().manage().get_stack_space()?.get_spacebase(0).ok()?;
    let asked = bits(Loc(at.get_space()?.get_index(), at.get_offset(), size), sp.space.as_ref()?.get_index());
    Some((Held { kept: held.kept & asked, read: held.read & asked, ..Held::default() }, asked))
}

/// Kept bytes of a partially clobbered register, relative to its low address.
pub(crate) fn partial(data: &Funcdata, call: &FuncCallSpecs, at: &Address, size: i32) -> Option<Bytes> {
    let (held, asked) = asked(data, call.get_op(), at, size)?;
    if held.kept == 0 || held.kept == asked || asked.count_ones() != size as u32 || call.proto().has_effect_override() {
        return None;
    }
    // A split introduces an explicit use before the call. With an open
    // argument list, do this only for an input read by the callee itself;
    // an unrelated use can truncate the positional argument trials.
    if call.is_input_active() && held.kept & held.read == 0 { return None; }
    Some(held.kept >> at.get_offset())
}

/// Does the call leave `[at, at+size)` as it was? See [`find`].
pub(crate) fn preserves(data: &Funcdata, call: &FuncCallSpecs, at: &Address, size: i32) -> bool {
    asked(data, call.get_op(), at, size).is_some_and(|(held, asked)| {
        held.kept == asked && size > 0 && asked.count_ones() == size as u32
    }) && !call.proto().has_effect_override()
}

/// Is `user` a use of `vn` that only code behind `call`, or behind another call of the same
/// callee, makes, of a register that the callee reads and keeps? It says nothing against `vn` as an argument of `call` in
/// `[at, at+size)`: with any other callee the value would end at that call. A use on
/// the way to `call` counts.
pub(crate) fn used_behind(data: &Funcdata, call: OpId, at: &Address, size: i32, user: OpId, vn: VarnodeId) -> bool {
    if data.kuna_kept_registers.is_empty() { return false; }
    let callee = |id| data.get_call_specs_index(id).map(|i| data.get_call_specs(i).get_entry_address());
    let Some(target) = callee(call) else { return false };
    let place = |id| data.obank().get(id).and_then(|op| Some((op.get_parent()?, op.get_seq_num().get_order(), op)));
    let graph = data.bblocks_ref();
    let behind = |first: OpId, then: OpId| {
        let (Some((from, order, _)), Some((to, later, op))) = (place(first), place(then)) else { return false };
        let reached = |block| block == from || graph.dominates(from, Some(block));
        if op.code() == OpCode::CPUI_MULTIEQUAL {
            let block = graph.block(to);
            return (0..op.num_input()).filter(|&i| op.get_in(i) == Some(vn)).all(|i| reached(block.get_in(i)));
        }
        if to == from { later > order } else { reached(to) }
    };
    data.kuna_kept_registers.keys().any(|&other| {
        asked(data, other, at, size).is_some_and(|(held, _)| held.kept & held.read != 0)
            && behind(other, user)
            && (other == call || callee(other) == Some(target) && !behind(other, call))
    })
}

/// R0 is not part of the declared A0L result. Recreate the known DATA address
/// at the call boundary so the primary call output stays in the normal ABI.
pub(super) fn results(data: &mut Funcdata, calls: &BTreeMap<OpId, Held>) -> kuna_base::error::KunaResult<()> {
    for (&call, held) in calls {
        let Some(value) = held.result else { continue };
        let Some(space) = data.get_arch().manage().get_space_by_name("register") else { continue };
        let dst = Address::new(space.clone(), R0);
        let op = data.new_op(1, data.obank().get(call).unwrap().get_addr().clone());
        data.op_set_opcode_code(op, OpCode::CPUI_COPY);
        let input = data.new_constant(2, u64::from(value));
        data.op_set_input(op, input, 0)?;
        data.new_varnode_out(2, &dst, op)?;
        data.op_insert_after(op, call);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_says_for_each_bit_what_it_leaves() {
        let set = |byte, mask| bitwise(OpCode::CPUI_INT_OR, byte, Byte::Known(mask));
        let entry = Byte::Entry(PACFG[0]);
        let changed = bitwise(OpCode::CPUI_INT_AND, set(entry, 4), Byte::Known(0xfe));
        let change = Change(table(changed).unwrap().1.map(u16::from));
        assert_eq!([0u64, 1, 0x0a].map(|v| change.apply(Some(v)).map(|v| v & 0xff)), [Some(4), Some(4), Some(0x0e)]);
        // Clearing what was set gives back a zero, not the bit from before.
        assert_eq!(bitwise(OpCode::CPUI_INT_AND, set(entry, 4), Byte::Known(0xfb)), bitwise(OpCode::CPUI_INT_AND, entry, Byte::Known(0xfb)));
        let either = Change::SAME.or(Change::to(1));
        assert_eq!([Some(1), Some(0), Some(3), None].map(|v| either.apply(v)), [Some(1), None, None, None]);
        assert_eq!(either.then(Change::to(5)), Change::to(5));
        assert_eq!(Change::SAME.then(either), either);
        assert_eq!((Change::SAME.apply(None), Change::to(7).apply(None)), (None, Some(7)));
    }
}
