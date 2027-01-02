//! A Carmel call of the pair it returns to, which pops that address as data.
//!
//! ```text
//! call 0x104 {2}       ; saves 0x104, the pair behind both slots
//! ...
//! pop(a1)              ; at 0x104 or a few issues on: a1 = 0x104
//! ```
//!
//! That reads the PC, so the target is no function. Following the call as a branch
//! keeps every operation: the push stays, and the pop finds the constant. It is the
//! address in the original image, right for reading the original CODE. Nothing here
//! relocates it, and the flow says so in the C.
//!
//! The same call can be a real one. `call next; body; return` runs the body twice, and so
//! does `call next; pop(a1); push(a1); body; return`. As a branch, the first `return` would
//! leave the function. So two things have to be proven on the raw p-code ([`inspect`]):
//!
//! 1. **The pop.** The call, its slots and the issues at the target are evaluated in a
//!    row, with `sp` as a distance. One issue loads both words of the link, still as the
//!    call stored them, and leaves `sp` where it was before the call.
//! 2. **No return takes it.** From there every way is followed to its end. What is computed
//!    from the link is marked ([`Link`]), through registers, stack words and other memory. A
//!    marked word may be data. If a `return` can load one, the call stays a call. So it does
//!    where a way cannot be followed, or a marked word is stored through a pointer that
//!    is not known: it can be the frame, and the place of the return address.
//!
//! A computed jump is followed to its stated targets (`jumptable`), or not at all.
//! A nested call is taken as the convention has it: it returns behind itself, with `sp` and
//! the preserved registers as they were, nothing of it in flight, and the caller's return address in
//! place. If anything marked was left when it was made, so may be what it hands back.
//!
//! A load of `sp` that has not landed at the call would hide where the link goes.
//! It takes two issues to land, so the two pairs in front of the call are evaluated
//! too. A jump straight to the call can still bring one in its slots. The p-code
//! shows that load itself, whichever way the call is followed.
//!
//! [`kuna_callpopret`](crate::kuna_callpopret) asks another question, a return past the
//! link, and gives up at the first branch or store. `kuna_keptregisters.rs` needs a lifted
//! function, which discovery does not have. [`kuna_ppcpcread`](crate::kuna_ppcpcread) knows
//! its idiom by the instruction word.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode::{self, *};
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::{PcodeEmit, Translate};

use crate::architecture::Architecture;
use crate::fspec::effect_type;

/// Words from the pair of a call to the one it returns to, with room for its slots.
const REACH: u64 = 16;
/// Words in front of the call that can hold its last two issues.
const LEAD: u64 = 4;
/// Instructions read at the target for the pop.
const ISSUES: usize = 8;
/// Instructions behind the pop, and visits of them.
const MAX_INSTRUCTIONS: usize = 512;
const MAX_VISITS: usize = 4096;
const MAX_OPS: usize = 4096;
/// The words that a call pushes.
const LINK: u16 = 2;
/// The byte and the bit of `sp` in the masks of late results (`carmel-d2.sinc`).
const SP_LATE: (usize, u8) = (3, 4);

use crate::kuna_pcread::PcRead;

/// What the proof needs beside the bytes. Plain data, for the decode lanes.
#[derive(Clone, Debug)]
pub struct Facts {
    /// The stated targets of computed jumps, by byte offset.
    jumps: BTreeMap<u64, Vec<u64>>,
    /// The registers a call preserves, with their sizes.
    kept: Vec<(u64, u64)>,
    /// The space that `sp` points into.
    data: i32,
}

impl Facts {
    /// `None` for any other processor. `ahead` adds the jumps that are declared but not
    /// installed yet, which is all that discovery can see of them.
    pub fn new(arch: &Architecture, ahead: bool) -> Option<Facts> {
        if !arch.archid.starts_with("Carmel:") { return None; }
        let mut jumps: BTreeMap<u64, Vec<u64>> = arch.stated_jump_targets.iter()
            .map(|(site, jump)| (site.get_offset(), jump.targets.iter().map(|to| to.get_offset()).collect()))
            .collect();
        if ahead {
            for (site, targets) in &arch.kuna_declared_jumps {
                jumps.entry(*site).or_insert_with(|| targets.clone());
            }
        }
        let register = arch.manage().get_space_by_name("register")?.get_index();
        let kept = arch.default_fp()?.effect_list().iter()
            .filter(|effect| effect.get_type() == effect_type::UNAFFECTED
                && effect.get_address().get_space().is_some_and(|s| s.get_index() == register))
            .filter_map(|effect| Some((effect.get_address().get_offset(), u64::try_from(effect.get_size()).ok()?)))
            .collect();
        let data = arch.manage().get_stack_space()?.get_contain()?.get_index();
        Some(Facts { jumps, kept, data })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Byte {
    Known(u8),
    /// The low or high byte of `sp` before the call plus so many words.
    Stack(u16, bool),
    Unknown,
}
use Byte::*;

/// Can this come from the link?
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Link {
    #[default]
    No,
    /// Only if a callee hands back what it found.
    Maybe,
    Yes,
}

type Cell = (Byte, Link);
/// The first eight bytes of a value. No wider one is computed with here.
type Word = [Cell; 8];
type Place = (i32, u64);
type Why = &'static str;

const CLEAN: Cell = (Unknown, Link::No);

fn literal(value: u64) -> Word {
    value.to_le_bytes().map(|b| (Known(b), Link::No))
}

fn number(word: &Word, size: usize) -> Option<u64> {
    word.get(..size)?.iter().enumerate().try_fold(0, |all, (i, cell)| match cell.0 {
        Known(b) => Some(all | u64::from(b) << (8 * i)),
        _ => None,
    })
}

fn stack(word: &Word, size: usize) -> Option<u16> {
    match (word[0].0, word[1].0) {
        (Stack(low, false), Stack(high, true)) if size == 2 && low == high => Some(low),
        _ => None,
    }
}

fn pointer(at: u16, link: Link) -> Word {
    let mut word = [CLEAN; 8];
    word[0] = (Stack(at, false), link);
    word[1] = (Stack(at, true), link);
    word
}

fn level(word: &Word, size: usize) -> Link {
    word[..size.min(8)].iter().map(|cell| cell.1).max().unwrap_or_default()
}

/// `word` moved up by `count` bytes, or down where it is negative, with zeros behind it.
fn moved(word: &Word, size: usize, count: i64) -> Word {
    std::array::from_fn(|i| match usize::try_from(i as i64 - count) { // cast: below 8
        Ok(from) if from < size.min(8) => word[from],
        _ => (Known(0), Link::No),
    })
}

fn merge_cell(a: Cell, b: Cell) -> Cell {
    (if a.0 == b.0 { a.0 } else { Unknown }, a.1.max(b.1))
}

/// What holds between two operations on every way there.
#[derive(Clone, Debug, Default, PartialEq)]
struct State {
    /// Registers and temporaries by byte.
    storage: BTreeMap<Place, Cell>,
    /// Words by their distance from `sp` before the call. One not listed is as it was.
    stack: BTreeMap<u16, [Cell; 2]>,
    /// Of a register that is not listed.
    ground: Link,
    /// Of any word outside the stack.
    elsewhere: Link,
    /// Has this instruction loaded the low and the high word of the link?
    popped: [bool; 2],
}

impl State {
    /// A nested callee can write an argument slot, even one not yet read here.
    fn stack_word(&self, at: u16) -> [Cell; 2] {
        self.stack.get(&at).copied().unwrap_or([(Unknown, self.ground); 2])
    }

    fn merge(&mut self, other: &State, registers: i32) {
        let ground = |state: &State, at: &Place| if at.0 == registers { (Unknown, state.ground) } else { CLEAN };
        for at in other.storage.keys() {
            let own = ground(self, at);
            self.storage.entry(*at).or_insert(own);
        }
        for (at, cell) in &mut self.storage {
            *cell = merge_cell(*cell, other.storage.get(at).copied().unwrap_or_else(|| ground(other, at)));
        }
        for at in other.stack.keys() { self.stack.entry(*at).or_insert([(Unknown, self.ground); 2]); }
        for (at, word) in &mut self.stack {
            let theirs = other.stack_word(*at);
            *word = [merge_cell(word[0], theirs[0]), merge_cell(word[1], theirs[1])];
        }
        self.ground = self.ground.max(other.ground);
        self.elsewhere = self.elsewhere.max(other.elsewhere);
        for (own, other) in self.popped.iter_mut().zip(other.popped) { *own &= other; }
    }

    /// The state for the next instruction, which has temporaries and loads of its own.
    fn issued(mut self, registers: i32) -> State {
        self.storage.retain(|&(space, _), _| space == registers);
        self.popped = [false; 2];
        self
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
        if self.0.len() <= MAX_OPS { self.0.push(Op { code, out: out.cloned(), ins: ins.to_vec() }); }
    }
}

fn index(v: &VarnodeData) -> Option<i32> {
    v.space.as_ref().map(|space| space.get_index())
}

fn constant(v: &VarnodeData) -> bool {
    v.space.as_ref().is_some_and(|space| space.get_type() == spacetype::IPTR_CONSTANT)
}

fn sign(value: u64, size: usize) -> i64 {
    let up = 64 - 8 * size.clamp(1, 8);
    ((value << up) as i64) >> up // cast: the sign of a narrow number
}

fn mask(size: usize) -> u64 {
    if size >= 8 { u64::MAX } else { (1 << (8 * size)) - 1 }
}

/// A truth value or a comparison. One bit is no address, whatever it was read from.
fn is_test(code: OpCode) -> bool {
    matches!(code, CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_LESS | CPUI_INT_LESSEQUAL | CPUI_INT_SLESS
        | CPUI_INT_SLESSEQUAL | CPUI_INT_CARRY | CPUI_INT_SCARRY | CPUI_INT_SBORROW
        | CPUI_BOOL_NEGATE | CPUI_BOOL_AND | CPUI_BOOL_OR | CPUI_BOOL_XOR)
}

fn calculate(code: OpCode, size: usize, a: (u64, usize), b: Option<(u64, usize)>) -> Option<u64> {
    let (x, wide) = a;
    let Some((y, _)) = b else {
        return Some(mask(size) & match code {
            CPUI_COPY | CPUI_INT_ZEXT => x,
            CPUI_INT_SEXT => sign(x, wide) as u64, // cast: the same bits
            CPUI_INT_NEGATE => !x,
            CPUI_INT_2COMP => x.wrapping_neg(),
            CPUI_BOOL_NEGATE => x ^ 1,
            _ => return None,
        });
    };
    let (s, t) = (sign(x, wide), sign(y, wide));
    let negative = |value: u64| sign(value, wide) < 0;
    let shift = u32::try_from(y).ok().filter(|&n| n < 64);
    Some(mask(size) & match code {
        CPUI_INT_ADD => x.wrapping_add(y),
        CPUI_INT_SUB => x.wrapping_sub(y),
        CPUI_INT_MULT => x.wrapping_mul(y),
        CPUI_INT_DIV => x.checked_div(y)?,
        CPUI_INT_AND | CPUI_BOOL_AND => x & y,
        CPUI_INT_OR | CPUI_BOOL_OR => x | y,
        CPUI_INT_XOR | CPUI_BOOL_XOR => x ^ y,
        CPUI_INT_LEFT => shift.map_or(0, |n| x << n),
        CPUI_INT_RIGHT => shift.map_or(0, |n| x >> n),
        CPUI_INT_SRIGHT => (s >> shift.unwrap_or(63)) as u64, // cast: the same bits
        CPUI_INT_EQUAL => u64::from(x == y),
        CPUI_INT_NOTEQUAL => u64::from(x != y),
        CPUI_INT_LESS => u64::from(x < y),
        CPUI_INT_LESSEQUAL => u64::from(x <= y),
        CPUI_INT_SLESS => u64::from(s < t),
        CPUI_INT_SLESSEQUAL => u64::from(s <= t),
        CPUI_INT_CARRY => u64::from(x > mask(wide) - y),
        CPUI_INT_SCARRY => u64::from(negative(!(x ^ y) & (x ^ x.wrapping_add(y)))),
        CPUI_INT_SBORROW => u64::from(negative((x ^ y) & (x ^ x.wrapping_sub(y)))),
        _ => return None,
    })
}

fn bitwise(code: OpCode, a: Cell, b: Cell) -> Cell {
    let link = a.1.max(b.1);
    match (code, a, b) {
        (CPUI_INT_AND, (Known(0), Link::No), _) | (CPUI_INT_AND, _, (Known(0), Link::No)) => (Known(0), Link::No),
        (CPUI_INT_AND, (Known(0xff), Link::No), x) | (CPUI_INT_AND, x, (Known(0xff), Link::No)) => x,
        (CPUI_INT_OR | CPUI_INT_XOR, (Known(0), Link::No), x) | (CPUI_INT_OR | CPUI_INT_XOR, x, (Known(0), Link::No)) => x,
        (CPUI_INT_AND, (Known(0), _), _) | (CPUI_INT_AND, _, (Known(0), _)) => (Known(0), link),
        (CPUI_INT_AND, (Known(x), _), (Known(y), _)) => (Known(x & y), link),
        (CPUI_INT_OR, (Known(x), _), (Known(y), _)) => (Known(x | y), link),
        (CPUI_INT_XOR, (Known(x), _), (Known(y), _)) => (Known(x ^ y), link),
        _ => (Unknown, link),
    }
}

/// The result of `code`, `size` bytes wide.
fn compute(code: OpCode, size: usize, a: (Word, usize), b: Option<(Word, usize)>) -> Word {
    let link = level(&a.0, a.1).max(b.map_or(Link::No, |b| level(&b.0, b.1)));
    let (x, y) = (number(&a.0, a.1), b.and_then(|b| number(&b.0, b.1)));
    let tested = is_test(code);
    let unknown = [(Unknown, if tested { Link::No } else { link }); 8];
    if size > 8 { return unknown; }
    match (code, b) {
        (CPUI_COPY, None) => return a.0,
        (CPUI_INT_ZEXT, None) => return moved(&a.0, a.1, 0),
        (CPUI_PIECE, Some((low, n))) => return std::array::from_fn(|i| match i.checked_sub(n) {
            None => low[i],
            Some(i) => a.0[i],
        }),
        (CPUI_SUBPIECE, Some(_)) => {
            let Some(down) = y.and_then(|n| i64::try_from(n).ok()).filter(|&n| n < 8) else { return unknown };
            return moved(&a.0, a.1, -down);
        }
        (CPUI_INT_LEFT | CPUI_INT_RIGHT, Some(_)) => {
            if let Some(bytes) = y.filter(|n| n % 8 == 0 && *n < 64).map(|n| (n / 8) as i64) { // cast: below 8
                let mut word = moved(&a.0, a.1, if code == CPUI_INT_LEFT { bytes } else { -bytes });
                word[size..].fill(CLEAN);
                return word;
            }
        }
        (CPUI_INT_AND | CPUI_INT_OR | CPUI_INT_XOR, Some((b, _))) => {
            return std::array::from_fn(|i| bitwise(code, a.0[i], b[i]));
        }
        (CPUI_INT_ADD | CPUI_INT_SUB, Some((b, n))) if size == 2 => {
            let step = |n: u64| n as u16; // cast: DATA addresses wrap
            match (stack(&a.0, a.1), x, stack(&b, n), y) {
                (Some(at), _, _, Some(n)) if code == CPUI_INT_ADD => return pointer(at.wrapping_add(step(n)), link),
                (Some(at), _, _, Some(n)) => return pointer(at.wrapping_sub(step(n)), link),
                (_, Some(n), Some(at), _) if code == CPUI_INT_ADD => return pointer(at.wrapping_add(step(n)), link),
                _ => {}
            }
        }
        (CPUI_BOOL_AND, _) if x == Some(0) || y == Some(0) => return literal(0),
        (CPUI_BOOL_OR, _) if x == Some(1) || y == Some(1) => return literal(1),
        _ => {}
    }
    let value = match (x, b) {
        (Some(x), None) => calculate(code, size, (x, a.1), None),
        (Some(x), Some((_, n))) => y.and_then(|y| calculate(code, size, (x, a.1), Some((y, n)))),
        _ => None,
    };
    let Some(value) = value else { return unknown };
    // An address less itself is zero, and nothing is left of it.
    let gone = tested || value == 0 && matches!(code, CPUI_INT_ADD | CPUI_INT_SUB);
    literal(value).map(|(byte, _)| (byte, if gone { Link::No } else { link }))
}

struct Proof<'a> {
    translate: &'a dyn Translate,
    facts: &'a Facts,
    code: Rc<AddrSpace>,
    /// The call, and where it goes and returns to.
    site: u64,
    dest: u64,
    /// The low and the high word that it saves.
    link: [u16; 2],
    sp: Place,
    /// `d2P0`, `d2P1` and `d2P2`.
    masks: [(Place, usize); 3],
    /// The stores in flight: how many, then the address and the word of each.
    flight: [(Place, [(Place, Place); 2]); 2],
    /// Does a jump, a call or a read of CODE go through the link?
    used: bool,
}

const TOO_LARGE: Why = "the code behind the pop is too long to follow";
const UNREAD: Why = "an instruction behind the pop cannot be read";
const RETURNED: Why = "a return may take the address again";
const HIDDEN: Why = "the address is stored through a pointer that may name the frame";
const COMPUTED: Why = "a computed jump behind the pop has no stated targets";

impl Proof<'_> {
    fn registers(&self) -> i32 { self.sp.0 }

    fn cell(&self, state: &State, at: Place) -> Cell {
        state.storage.get(&at).copied().unwrap_or(if at.0 == self.sp.0 { (Unknown, state.ground) } else { CLEAN })
    }

    fn at(&self, state: &State, at: Place, size: usize) -> Word {
        std::array::from_fn(|i| if i < size { self.cell(state, (at.0, at.1 + i as u64)) } else { CLEAN }) // cast: below 8
    }

    fn read(&self, state: &State, v: &VarnodeData) -> (Word, usize) {
        let size = v.size as usize; // cast: a few bytes
        match index(v) {
            _ if constant(v) => (literal(v.offset), size),
            Some(space) => {
                let mut word = self.at(state, (space, v.offset), size);
                // Bytes behind the eighth only have a mark.
                for i in 8..size { word[7].1 = word[7].1.max(self.cell(state, (space, v.offset + i as u64)).1); } // cast: as above
                (word, size)
            }
            None => ([CLEAN; 8], size),
        }
    }

    fn write(&self, state: &mut State, at: Place, size: usize, word: &Word) {
        let link = level(word, 8);
        for i in 0..size {
            let cell = word.get(i).copied().unwrap_or((Unknown, link));
            state.storage.insert((at.0, at.1 + i as u64), cell); // cast: a few bytes
        }
    }

    fn top(&self, state: &State) -> Option<u16> {
        stack(&self.at(state, self.sp, 2), 2)
    }

    /// What a load of DATA through an unknown pointer can find: a word outside the stack, or
    /// one that is on it. What lies below `sp` is free, and any interrupt overwrites it.
    fn anywhere(&self, state: &State) -> Link {
        let top = self.top(state).map(|top| top as i16); // cast: a distance has a sign
        state.stack.iter().filter(|(at, _)| top.is_none_or(|top| **at as i16 > top)) // cast: as above
            .flat_map(|(_, word)| word.iter().map(|cell| cell.1)).fold(state.elsewhere, Link::max)
    }

    /// Let the stores in flight land.
    fn drain(&self, state: &mut State) -> Result<(), Why> {
        for (count, stores) in self.flight {
            let count = number(&self.at(state, count, 1), 1);
            for (i, (address, word)) in (0..).zip(stores) {
                if count.is_some_and(|count| count <= i) { continue; }
                let word = self.at(state, word, 2);
                match stack(&self.at(state, address, 2), 2) {
                    Some(at) => {
                        // Without a count it may not be there.
                        let old = if count.is_some() { [word[0], word[1]] } else { state.stack_word(at) };
                        state.stack.insert(at, [merge_cell(old[0], word[0]), merge_cell(old[1], word[1])]);
                    }
                    None if level(&word, 2) == Link::Yes && number(&self.at(state, address, 2), 2).is_none() => return Err(HIDDEN),
                    None => state.elsewhere = state.elsewhere.max(level(&word, 2)),
                }
            }
        }
        Ok(())
    }

    /// Follow a short straight-line leaf rather than guessing which caller slots it wrote.
    fn leaf(&mut self, mut at: u64, resume: u64, before: &State) -> Option<State> {
        let resumed = self.top(before)?.wrapping_add(LINK);
        let mut input = before.clone().issued(self.registers());
        for _ in 0..8 {
            if at == self.site { return None; }
            let (ops, len) = self.decode(at)?;
            if ops.iter().any(|op| matches!(op.code, CPUI_CALL | CPUI_CALLIND | CPUI_BRANCHIND)) { return None; }
            let next = at.checked_add(len)?;
            let mut exits = Vec::new();
            self.run_inner(at, &ops, next, input, &mut exits, Some(resume)).ok()?;
            let (Some((to, state)), true) = (exits.pop(), exits.is_empty()) else { return None };
            if to == u64::MAX {
                return (self.top(&state) == Some(resumed)).then_some(state.issued(self.registers()));
            }
            if to != next { return None; }
            input = state.issued(self.registers());
            at = next;
        }
        None
    }

    /// A call that is not followed.
    fn call(&self, state: &mut State) -> Result<(), Why> {
        self.drain(state)?;
        let left = state.storage.values().map(|cell| cell.1).fold(self.anywhere(state).max(state.ground), Link::max);
        let after = left.min(Link::Maybe);
        let top = self.top(state);
        let kept: Vec<(Place, Cell)> = self.facts.kept.iter()
            .flat_map(|&(first, size)| (first..first + size).map(|at| (self.sp.0, at)))
            .map(|at| (at, self.cell(state, at))).collect();
        state.storage.retain(|&(space, _), _| space != self.sp.0);
        state.storage.extend(kept);
        state.ground = after;
        state.elsewhere = state.elsewhere.max(after);
        let sp = top.map_or([(Unknown, after); 8], |top| pointer(top.wrapping_add(LINK), Link::No));
        self.write(state, self.sp, 2, &sp);
        for (mask, size) in self.masks { self.write(state, mask, size, &literal(0)); }
        for (count, _) in self.flight { self.write(state, count, 1, &literal(0)); }
        // The callee can write its arguments.
        for word in state.stack.values_mut() { for cell in word { *cell = (Unknown, cell.1.max(after)); } }
        Ok(())
    }

    fn load(&mut self, state: &mut State, op: &Op) -> Option<()> {
        let ([space, pointer], Some(out)) = (&op.ins[..], op.out.as_ref()) else { return None };
        let size = out.size as usize; // cast: a few bytes
        let (address, n) = self.read(state, pointer);
        let word = if space.offset == self.sp.0 as u64 { // cast: a space number
            match number(&address, n) {
                Some(at) if size <= 8 => self.at(state, (self.sp.0, at), size),
                _ => [(Unknown, state.storage.values().map(|cell| cell.1).fold(state.ground, Link::max)); 8],
            }
        } else if space.offset == self.facts.data as u64 { // cast: as above
            match stack(&address, n) {
                Some(at) if size % 2 == 0 && size <= 8 => {
                    let mut word = [CLEAN; 8];
                    for i in 0..size / 2 {
                        let from = at.wrapping_add(i as u16); // cast: below 4
                        let cells = state.stack_word(from);
                        word[2 * i..2 * i + 2].copy_from_slice(&cells);
                        for (half, value) in self.link.into_iter().enumerate() {
                            // The low word lies below the high one.
                            let there = from == (half as u16).wrapping_sub(1); // cast: 0 or 1
                            let same = cells == value.to_le_bytes().map(|b| (Known(b), Link::Yes));
                            state.popped[half] |= there && same;
                        }
                    }
                    word
                }
                _ => [(Unknown, self.anywhere(state)); 8],
            }
        } else if space.offset == self.code.get_index() as u64 { // cast: as above
            // The original address reads the original word, which is data like any other.
            self.used |= level(&address, n) == Link::Yes;
            [CLEAN; 8]
        } else {
            [(Unknown, state.elsewhere); 8]
        };
        let out = (index(out)?, out.offset);
        self.write(state, out, size, &word);
        Some(())
    }

    fn store(&mut self, state: &mut State, op: &Op) -> Result<(), Why> {
        let [space, pointer, value] = &op.ins[..] else { return Err(UNREAD) };
        let (word, size) = self.read(state, value);
        let (address, n) = self.read(state, pointer);
        if space.offset == self.sp.0 as u64 { // cast: a space number
            let at = number(&address, n).ok_or(UNREAD)?;
            self.write(state, (self.sp.0, at), size, &word);
            return Ok(());
        }
        let link = level(&word, size);
        self.used |= link == Link::Yes || level(&address, n) == Link::Yes;
        if space.offset != self.facts.data as u64 { // cast: as above
            state.elsewhere = state.elsewhere.max(link);
            return Ok(());
        }
        match stack(&address, n) {
            Some(at) if size % 2 == 0 && size <= 8 => for i in 0..size / 2 {
                state.stack.insert(at.wrapping_add(i as u16), [word[2 * i], word[2 * i + 1]]); // cast: below 4
            },
            _ => {
                if link == Link::Yes && number(&address, n).is_none() { return Err(HIDDEN); }
                state.elsewhere = state.elsewhere.max(link);
                // The pointer can name any word of the frame.
                for word in state.stack.values_mut() { for cell in word { cell.0 = Unknown; } }
            }
        }
        Ok(())
    }

    /// Evaluate one instruction at `here`. `exits` gets every way out with its state.
    fn run(&mut self, here: u64, ops: &[Op], next: u64, first: State, exits: &mut Vec<(u64, State)>) -> Result<(), Why> {
        self.run_inner(here, ops, next, first, exits, None)
    }

    fn run_inner(&mut self, here: u64, ops: &[Op], next: u64, first: State, exits: &mut Vec<(u64, State)>, resume: Option<u64>) -> Result<(), Why> {
        let registers = self.registers();
        let mut ahead = BTreeMap::from([(0, first)]);
        let join = |ahead: &mut BTreeMap<usize, State>, to: usize, state: State| match ahead.get_mut(&to) {
            Some(old) => old.merge(&state, registers),
            None => { ahead.insert(to, state); }
        };
        // Every edge goes forward, so all ways into an operation are in when its turn comes.
        while let Some((at, mut state)) = ahead.pop_first() {
            let Some(op) = ops.get(at) else {
                exits.push((next, state));
                continue;
            };
            // A label in the instruction is a distance in operations.
            let label = |v: &VarnodeData| {
                let to = at.checked_add(usize::try_from(sign(v.offset, v.size as usize)).ok()?)?; // cast: a few bytes
                (to > at && to <= ops.len()).then_some(to)
            };
            let mut follow = at + 1;
            match op.code {
                CPUI_BRANCH | CPUI_CBRANCH => {
                    let to = op.ins.first().ok_or(UNREAD)?;
                    let test = if op.code == CPUI_BRANCH { Some(1) } else {
                        let (word, n) = self.read(&state, op.ins.get(1).ok_or(UNREAD)?);
                        number(&word, n)
                    };
                    if constant(to) {
                        let to = label(to).ok_or(UNREAD)?;
                        match test {
                            Some(0) => {}
                            Some(_) => follow = to,
                            None => join(&mut ahead, to, state.clone()),
                        }
                    } else {
                        if test != Some(0) { exits.push((to.offset, state.clone())); }
                        if test.is_some_and(|test| test != 0) { continue; }
                    }
                }
                CPUI_BRANCHIND => {
                    let (word, n) = self.read(&state, op.ins.first().ok_or(UNREAD)?);
                    self.used |= level(&word, n) == Link::Yes;
                    if let Some(to) = number(&word, n) {
                        exits.push((to.wrapping_mul(u64::from(self.code.get_word_size())), state));
                    } else {
                        let targets = self.facts.jumps.get(&here).ok_or(COMPUTED)?;
                        exits.extend(targets.iter().map(|&to| (to, state.clone())));
                    }
                    continue;
                }
                CPUI_CALL if here == self.site && op.ins.first().is_some_and(|to| to.offset == self.dest) => {}
                CPUI_CALL => {
                    let used = self.used;
                    let resume = ops.get(at + 1).filter(|op| op.code == CPUI_BRANCH)
                        .and_then(|op| op.ins.first()).filter(|v| !constant(v));
                    let to = op.ins.first().ok_or(UNREAD)?.offset;
                    if let Some(after) = resume.and_then(|v| self.leaf(to, v.offset, &state)) {
                        state = after;
                    } else {
                        self.used = used;
                        self.call(&mut state)?;
                    }
                }
                CPUI_CALLIND => {
                    let (word, n) = self.read(&state, op.ins.first().ok_or(UNREAD)?);
                    self.used |= level(&word, n) == Link::Yes;
                    self.call(&mut state)?;
                }
                CPUI_RETURN => {
                    let (word, n) = self.read(&state, op.ins.first().ok_or(UNREAD)?);
                    let again = self.dest / u64::from(self.code.get_word_size());
                    if level(&word, n) != Link::No || number(&word, n) == Some(again) { return Err(RETURNED); }
                    if let Some(resume) = resume {
                        if number(&word, n) != Some(resume / u64::from(self.code.get_word_size())) { return Err(UNREAD); }
                        exits.push((u64::MAX, state));
                    }
                    continue;
                }
                CPUI_STORE => self.store(&mut state, op)?,
                CPUI_LOAD => self.load(&mut state, op).ok_or(UNREAD)?,
                // The operations without a result only report a hazard, or set a mask.
                CPUI_CALLOTHER if op.out.is_none() => {}
                _ => {
                    let out = op.out.as_ref().ok_or(UNREAD)?;
                    let size = out.size as usize; // cast: a few bytes
                    let word = match &op.ins[..] {
                        [a] => compute(op.code, size, self.read(&state, a), None),
                        [a, b] => compute(op.code, size, self.read(&state, a), Some(self.read(&state, b))),
                        _ => [(Unknown, Link::Yes); 8],
                    };
                    self.write(&mut state, (index(out).ok_or(UNREAD)?, out.offset), size, &word);
                }
            }
            join(&mut ahead, follow, state);
        }
        // The words that the call has stored are the link.
        if here == self.site {
            for (_, state) in exits { self.mark(state); }
        }
        Ok(())
    }

    fn mark(&self, state: &mut State) {
        for (_, place) in self.flight.into_iter().flat_map(|(_, stores)| stores) {
            if number(&self.at(state, place, 2), 2).is_some_and(|word| self.link.iter().any(|&half| u64::from(half) == word)) {
                for i in 0..2 {
                    if let Some(cell) = state.storage.get_mut(&(place.0, place.1 + i)) { cell.1 = Link::Yes; }
                }
            }
        }
        let Some(top) = self.top(state) else { return };
        for at in [top.wrapping_add(1), top.wrapping_add(2)] {
            if let Some(word) = state.stack.get_mut(&at) { for cell in word { cell.1 = Link::Yes; } }
        }
    }

    fn decode(&self, at: u64) -> Option<(Vec<Op>, u64)> {
        let mut ops = Ops::default();
        let length = self.translate.one_instruction(&mut ops, &Address::new(Rc::clone(&self.code), at)).ok()?;
        let length = u64::try_from(length).ok().filter(|&n| n > 0)?;
        (ops.0.len() <= MAX_OPS).then_some((ops.0, length))
    }

    /// The code right behind the pop, and the state there.
    fn pop(&mut self) -> Option<(u64, State)> {
        let word = u64::from(self.code.get_word_size());
        let (ops, length) = self.decode(self.site)?;
        let [head @ .., saved, resume] = &ops[..] else { return None };
        let goes = |op: &Op, code| op.code == code && op.ins.first()
            .is_some_and(|v| index(v) == Some(self.code.get_index()) && v.offset == self.dest);
        // A conditional call has a way around it.
        let around = |op: &Op| matches!(op.code, CPUI_BRANCH | CPUI_CBRANCH) && !op.ins.first().is_some_and(constant);
        if !goes(saved, CPUI_CALL) || !goes(resume, CPUI_BRANCH) || head.iter().any(around) { return None; }

        let registers = self.registers();
        let mut state = State::default();
        let mut at = self.site.checked_sub(LEAD * word)?;
        while at < self.site {
            let (ops, length) = self.decode(at)?;
            let next = at + length;
            let mut exits = Vec::new();
            // Nothing is known behind a call, or behind what cannot be evaluated.
            let plain = !ops.iter().any(|op| matches!(op.code, CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER))
                && self.run(at, &ops, next, state, &mut exits).is_ok();
            state = match (exits.pop(), exits.is_empty()) {
                (Some((to, state)), true) if plain && to == next => state.issued(registers),
                _ => State::default(),
            };
            at = next;
        }
        let (byte, bit) = SP_LATE;
        let landed = self.masks[..2].iter().all(|&(at, size)| matches!(self.at(&state, at, size)[byte].0, Known(b) if b & bit == 0));
        if at != self.site || !landed { return None; }
        state.stack.clear();
        self.write(&mut state, self.sp, 2, &pointer(0, Link::No));

        let mut at = self.site;
        let (mut ops, mut length) = (ops, length);
        for issue in 0..=ISSUES {
            let next = at + length;
            let mut exits = Vec::new();
            self.run(at, &ops, next, state, &mut exits).ok()?;
            let (Some((to, after)), true) = (exits.pop(), exits.is_empty()) else { return None };
            let straight = if issue == 0 { self.dest } else { next };
            if to != straight { return None; }
            match self.top(&after) {
                Some(0) if issue != 0 && after.popped == [true; 2] => return Some((to, after.issued(registers))),
                Some(top) if top == 0u16.wrapping_sub(LINK) => state = after.issued(registers),
                _ => return None,
            }
            at = to;
            (ops, length) = self.decode(at)?;
        }
        None
    }

    /// Follow every way from `at` until no state changes. Does no return take the link?
    fn follow(&mut self, at: u64, first: State) -> Result<(), Why> {
        let registers = self.registers();
        let mut decoded: BTreeMap<u64, (Vec<Op>, u64)> = BTreeMap::new();
        let mut states = BTreeMap::from([(at, first)]);
        let mut pending = BTreeSet::from([at]);
        let mut visits = 0;
        while let Some(at) = pending.pop_first() {
            visits += 1;
            if visits > MAX_VISITS || states.len() > MAX_INSTRUCTIONS { return Err(TOO_LARGE); }
            if !decoded.contains_key(&at) { decoded.insert(at, self.decode(at).ok_or(UNREAD)?); }
            let (ops, length) = &decoded[&at];
            let mut exits = Vec::new();
            self.run(at, ops, at + length, states[&at].clone(), &mut exits)?;
            for (to, state) in exits {
                let state = state.issued(registers);
                let changed = match states.get_mut(&to) {
                    Some(old) => {
                        let before = old.clone();
                        old.merge(&state, registers);
                        *old != before
                    }
                    None => { states.insert(to, state); true }
                };
                if changed { pending.insert(to); }
            }
        }
        Ok(())
    }
}

/// Is the call at `call` of its own resume address `dest`, a byte offset in the same
/// space, only a read of the PC?
pub fn inspect(facts: &Facts, translate: &dyn Translate, call: &Address, dest: u64) -> PcRead {
    let Some(mut proof) = proof(facts, translate, call, dest) else { return PcRead::No };
    // Reading ahead must not leave a context change behind.
    let _context = translate.decode_context_scope();
    let captured = proof.pop();
    let _ = proof.decode(proof.site);
    let Some((at, state)) = captured else { return PcRead::No };
    // A block repeat marks its end when it is decoded. The second walk reads all with the
    // marks of the first.
    let result = proof.follow(at, state.clone()).and_then(|()| proof.follow(at, state));
    let _ = proof.decode(proof.site);
    match result {
        Ok(()) => PcRead::Data { used: proof.used },
        Err(why) => PcRead::Open(why),
    }
}

fn proof<'a>(facts: &'a Facts, translate: &'a dyn Translate, call: &Address, dest: u64) -> Option<Proof<'a>> {
    let code = Rc::clone(call.get_space()?);
    let (site, word) = (call.get_offset(), u64::from(code.get_word_size()));
    // Nearly every call ends here, before anything is decoded.
    if dest <= site || dest - site > REACH * word { return None; }
    let register = |name| {
        let v = translate.get_register_data(name).ok()?;
        Some(((index(&v)?, v.offset), v.size as usize)) // cast: a few bytes
    };
    let place = |name| register(name).map(|found: (Place, usize)| found.0);
    let link = u32::try_from(dest / word).ok()?;
    Some(Proof {
        translate, facts, site, dest,
        link: [link as u16, (link >> 16) as u16], // cast: the two halves
        sp: place("sp")?,
        masks: [register("d2P0")?, register("d2P1")?, register("d2P2")?],
        flight: [
            (place("wbReadyN")?, [(place("wbReadyA")?, place("wbReadyV")?), (place("wbReadyB")?, place("wbReadyW")?)]),
            (place("wbYoungN")?, [(place("wbYoungA")?, place("wbYoungV")?), (place("wbYoungB")?, place("wbYoungW")?)]),
        ],
        code, used: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(value: u64) -> (Word, usize) {
        (literal(value).map(|(byte, _)| (byte, Link::Yes)), 5)
    }

    #[test]
    fn an_offset_of_the_address_is_still_marked_and_its_difference_with_itself_is_not() {
        let other = |value| Some((literal(value), 5));
        for (code, value, left) in [
            (CPUI_INT_ADD, 6, Link::Yes), (CPUI_INT_SUB, 0x100, Link::Yes), (CPUI_INT_SUB, 0x104, Link::No),
            (CPUI_INT_OR, 0, Link::Yes), (CPUI_INT_AND, 0, Link::No), (CPUI_INT_EQUAL, 0x104, Link::No),
        ] {
            assert_eq!(level(&compute(code, 5, marked(0x104), other(value)), 5), left, "{code:?} {value:#x}");
        }
        // Of a sum with an unknown word too.
        let unknown = Some(([CLEAN; 8], 5));
        assert_eq!(level(&compute(CPUI_INT_ADD, 5, marked(0x104), unknown), 5), Link::Yes);
        assert_eq!(level(&compute(CPUI_INT_EQUAL, 1, marked(0x104), unknown), 1), Link::No);
    }

    #[test]
    fn a_callee_may_replace_an_unseen_stack_argument() {
        let escaped = State { ground: Link::Maybe, ..State::default() };
        let mut known = State::default();
        known.stack.insert(4, [(Known(0), Link::No); 2]);
        known.merge(&escaped, 4);
        assert_eq!(known.stack_word(4), [(Unknown, Link::Maybe); 2]);
        assert_eq!(known.stack_word(5), [(Unknown, Link::Maybe); 2]);
    }

    #[test]
    fn a_join_keeps_the_mark_of_either_way() {
        let at = (4, 8);
        let mut one = State::default();
        one.storage.insert(at, (Known(1), Link::Yes));
        one.stack.insert(3, [(Known(1), Link::Yes); 2]);
        let mut other = State::default();
        other.merge(&one, 4);
        assert_eq!((other.storage[&at], other.stack[&3]), ((Unknown, Link::Yes), [(Unknown, Link::Yes); 2]));
        let before = other.clone();
        other.merge(&one, 4);
        assert_eq!(other, before);
    }
}
