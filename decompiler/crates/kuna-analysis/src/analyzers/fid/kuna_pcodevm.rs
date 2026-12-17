//! (kuna `crtnames`) Run one leaf routine of an x86 image on concrete memory.
//!
//! The machine interprets the routine's p-code from its entry to its return. Memory
//! is the caller's [`Memory`] over the image's initial bytes, which a routine may
//! read and may not write. The caller can ask for another value of every variable of
//! the image, so that what the routine does does not rest on one. A run stops at
//! anything that would leave that model: a call, a user-defined or float operation,
//! an access to an unmapped byte, or more work than its budget. Every instruction
//! costs at least one operation, and the routine as a whole has an [`ALLOWANCE`] and
//! at most [`MAX_CODE`] instructions, so no input keeps the machine long.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode::{self, *};
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::loadimage::ImageBytes;
use kuna_sleigh::sleigh::Sleigh;
use kuna_sleigh::translate::{PcodeEmit, Translate};

/// Why a run did not reach the routine's return.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    /// An access to a byte nothing maps, or a write to the image.
    Fault,
    Call,
    /// An operation the machine does not model.
    Unmodelled,
    Budget,
    /// A return with the caller's stack pointer or a saved register changed.
    Frame,
}

/// Mapped runs of writable bytes, each with nothing mapped around it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Memory {
    pub(super) blocks: Vec<(u64, Vec<u8>)>,
}

impl Memory {
    fn find(&self, addr: u64, size: usize) -> Option<(usize, usize)> {
        self.blocks.iter().enumerate().find_map(|(index, (base, bytes))| {
            let at = usize::try_from(addr.wrapping_sub(*base)).ok()?;
            (at.checked_add(size)? <= bytes.len()).then_some((index, at))
        })
    }

    pub(super) fn get(&self, addr: u64, size: usize) -> Option<&[u8]> {
        let (index, at) = self.find(addr, size)?;
        Some(&self.blocks[index].1[at..at + size])
    }

    pub(super) fn get_mut(&mut self, addr: u64, size: usize) -> Option<&mut [u8]> {
        let (index, at) = self.find(addr, size)?;
        Some(&mut self.blocks[index].1[at..at + size])
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Constant(u64),
    /// An offset into [`Machine::registers`], past the registers for a temporary.
    Register(usize),
    Memory(u64),
}

#[derive(Clone, Copy, Debug)]
struct Operand {
    place: Place,
    size: usize,
}

#[derive(Clone, Copy)]
struct Op {
    code: OpCode,
    out: Option<Operand>,
    ins: [Option<Operand>; 3],
    /// The operation again where it computes a register of at most eight bytes from
    /// such registers and constants, which most do.
    narrow: Option<Narrow>,
}

#[derive(Clone, Copy)]
struct Narrow {
    out: usize,
    size: usize,
    x: Source,
    y: Source,
    sizes: (usize, usize),
}

/// A register's offset and mask, or a constant.
#[derive(Clone, Copy)]
enum Source {
    Register(usize, u64),
    Constant(u64),
}

impl Op {
    fn new(code: OpCode, out: Option<Operand>, ins: [Option<Operand>; 3]) -> Self {
        let source = |operand: Option<Operand>| match operand {
            None => Some((Source::Constant(0), 0)),
            Some(Operand { place: Place::Register(at), size }) if size <= 8 => {
                Some((Source::Register(at, narrow_mask(size)), size))
            }
            Some(Operand { place: Place::Constant(value), size }) if size <= 8 => {
                Some((Source::Constant(value & narrow_mask(size)), size))
            }
            _ => None,
        };
        let narrow = || {
            let Some(Operand { place: Place::Register(out), size }) = out else { return None };
            if size > 8 || ins[2].is_some() || matches!(code, CPUI_LOAD | CPUI_STORE) {
                return None;
            }
            // A byte or a word of a vector register is one in place.
            if let (
                CPUI_SUBPIECE,
                Some(Operand { place: Place::Register(at), size: whole }),
                Some(Operand { place: Place::Constant(by), size: of }),
            ) = (code, ins[0], ins[1])
            {
                let by = usize::try_from(by & narrow_mask(of)).ok()?;
                if (9..=WIDE).contains(&whole) && by + size <= whole {
                    let x = Source::Register(at + by, narrow_mask(size));
                    return Some(Narrow { out, size, x, y: Source::Constant(0), sizes: (size, 0) });
                }
            }
            let ((x, xs), (y, ys)) = (source(ins[0])?, source(ins[1])?);
            Some(Narrow { out, size, x, y, sizes: (xs, ys) })
        };
        Op { code, out, ins, narrow: narrow() }
    }
}

struct Insn {
    next: u64,
    ops: Vec<Op>,
    /// What the instruction reads and writes, where it only computes registers from
    /// registers: it runs once for each value of what it reads.
    pure: Option<Summary>,
    /// The other place a conditional jump goes, and which of its two ways runs took:
    /// 1 on to `next`, 2 to the target.
    jump: Option<u64>,
    ways: Cell<u8>,
}

/// The registers an instruction reads before it writes them, and those it writes.
struct Summary {
    reads: Vec<(usize, usize)>,
    writes: Vec<(usize, usize)>,
    /// How often what it read had and had not been seen: one that reads an address is
    /// rarely worth keeping.
    seen: Cell<(u32, u32)>,
}

impl Summary {
    fn of(ops: &[Op]) -> Option<Self> {
        if ops.len() < RECALLED || !ops.iter().all(pure) {
            return None;
        }
        let (mut reads, mut written) = (Vec::new(), Vec::<(usize, usize)>::new());
        for op in ops {
            for operand in op.ins.iter().flatten() {
                let Place::Register(at) = operand.place else { continue };
                let end = at + operand.size;
                if written.iter().any(|&(from, to)| from <= at && end <= to) {
                    continue;
                }
                // Part of it written here, or a temporary before it is.
                if at >= REGISTERS || written.iter().any(|&(from, to)| from < end && at < to) {
                    return None;
                }
                if !reads.contains(&(at, operand.size)) {
                    reads.push((at, operand.size));
                }
            }
            let Operand { place: Place::Register(at), size } = op.out? else { return None };
            written.push((at, at + size));
        }
        let mut writes: Vec<_> =
            written.into_iter().filter(|&(at, _)| at < REGISTERS).map(|(at, end)| (at, end - at)).collect();
        writes.sort_unstable();
        writes.dedup();
        Some(Summary { reads, writes, seen: Cell::default() })
    }
}

/// The fewest operations an instruction [`Summary`] is kept for, and the most values
/// kept for one routine.
const RECALLED: usize = 8;
const RECALLS: usize = 1 << 16;
/// P-code operations all runs of one routine may take, and the most instructions they
/// may come to: four times the body a candidate may have.
pub(super) const ALLOWANCE: u64 = 64_000_000;
const MAX_CODE: usize = 4096;

/// The x86 register space, and the room after it for one instruction's temporaries.
const REGISTERS: usize = 0x4000;
const TEMPORARIES: usize = 0x800;
/// Spreads an address over 64 bits (2^64 over the golden ratio).
const MIX: u64 = 0x9e37_79b9_7f4a_7c15;

/// The hash of an address: the machine looks one up for every instruction it runs.
#[derive(Default)]
pub(super) struct Spread(u64);

impl Hasher for Spread {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut words = bytes.chunks_exact(8);
        for word in &mut words {
            self.write_u64(u64::from_le_bytes(word.try_into().unwrap_or_default()));
        }
        let mut last = [0; 8];
        last[..words.remainder().len()].copy_from_slice(words.remainder());
        self.write_u64(u64::from_le_bytes(last));
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0 ^ value).wrapping_mul(MIX).rotate_left(29);
    }
}
/// The widest value an operation other than a move computes on.
const WIDE: usize = 16;

#[derive(Default)]
struct Emit {
    ops: Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>,
}

impl PcodeEmit for Emit {
    fn dump(&mut self, _addr: &Address, code: OpCode, out: Option<&VarnodeData>, vars: &[VarnodeData]) {
        self.ops.push((code, out.cloned(), vars.to_vec()));
    }
}

/// What the machine knows of the image besides its bytes.
#[derive(Clone, Default)]
pub(super) struct Image {
    /// The ranges the program may write.
    pub(super) variables: Vec<(u64, u64)>,
    /// The ranges of its code.
    pub(super) exec: Vec<(u64, u64)>,
    /// The `/GS` cookie, the one variable whose value is the program's business.
    pub(super) cookie: Option<u64>,
    /// `__security_check_cookie`, the one function a run enters.
    pub(super) cookie_check: Option<u64>,
    /// It and the handler of a failed range check, which a routine may name in a call.
    pub(super) checks: Vec<u64>,
}

/// The registers and memory of a run, and the routine's instructions so far.
pub(super) struct Machine<'a> {
    translate: &'a Sleigh,
    space: &'a Rc<AddrSpace>,
    image: &'a dyn ImageBytes,
    known: &'a Image,
    pointer: usize,
    /// The user-defined operation that shuffles the low words of a vector.
    pshuflw: Option<u64>,
    /// What the variables of the image read as, instead of their initial values: one of
    /// these each, by its address and the number.
    pub(super) assumed: Option<(Rc<[u64]>, u64)>,
    /// Whether a run read a variable of the image.
    readers: RefCell<BTreeSet<u64>>,
    /// The variables of the image the runs read, by address.
    read: RefCell<BTreeSet<u64>>,
    /// The instruction being run.
    at: u64,
    code: HashMap<u64, Option<Rc<Insn>>, BuildHasherDefault<Spread>>,
    /// The instructions as translated, with every flag they set.
    translated: HashMap<u64, Option<Rc<Insn>>, BuildHasherDefault<Spread>>,
    /// The instructions a run stopped at for want of a model.
    beyond: HashSet<u64>,
    pub(super) registers: Vec<u8>,
    /// The registers the instructions so far write, and the end of the temporaries they
    /// use: every other byte is zero.
    written: Vec<(usize, usize)>,
    temporaries: usize,
    /// The offsets of [`FLAGS`].
    flags: Vec<usize>,
    /// What instructions with a [`Summary`] wrote, by their address and what they read.
    recalled: HashMap<Box<[u8]>, Box<[u8]>, BuildHasherDefault<Spread>>,
    key: Vec<u8>,
    pub(super) memory: Memory,
    /// What is left of the routine's [`ALLOWANCE`].
    allowance: u64,
}

impl<'a> Machine<'a> {
    pub(super) fn new(
        translate: &'a Sleigh,
        space: &'a Rc<AddrSpace>,
        image: &'a dyn ImageBytes,
        known: &'a Image,
    ) -> Self {
        let mut operations = Vec::new();
        translate.get_user_op_names(&mut operations);
        Self {
            translate,
            space,
            image,
            known,
            pointer: space.get_addr_size() as usize,
            pshuflw: operations.iter().position(|name| name == "pshuflw").map(|at| at as u64),
            assumed: None,
            readers: RefCell::default(),
            read: RefCell::default(),
            at: 0,
            code: HashMap::default(),
            translated: HashMap::default(),
            beyond: HashSet::new(),
            registers: vec![0; REGISTERS + TEMPORARIES + WIDE],
            written: Vec::new(),
            temporaries: 0,
            recalled: HashMap::default(),
            key: Vec::new(),
            flags: FLAGS
                .iter()
                .filter_map(|name| translate.get_register_data(name).ok())
                .map(|flag| flag.offset as usize)
                .collect(),
            memory: Memory::default(),
            allowance: ALLOWANCE,
        }
    }

    /// Drop what was run, for another routine.
    pub(super) fn forget(&mut self) {
        self.code.clear();
        self.translated.clear();
        self.recalled.clear();
        self.registers.fill(0);
        self.written.clear();
        self.temporaries = 0;
        self.beyond.clear();
        self.assumed = None;
        self.readers.get_mut().clear();
        self.read.get_mut().clear();
        self.allowance = ALLOWANCE;
    }

    /// Run from `entry` until control reaches `until`. `budget` is in p-code operations,
    /// and comes out of the routine's allowance.
    pub(super) fn run(&mut self, entry: u64, until: u64, budget: u32) -> Result<(), Stop> {
        let given = budget.min(u32::try_from(self.allowance).unwrap_or(u32::MAX));
        let mut budget = given;
        let ran = self.walk(entry, until, &mut budget);
        self.allowance -= u64::from(given - budget);
        ran
    }

    fn walk(&mut self, entry: u64, until: u64, budget: &mut u32) -> Result<(), Stop> {
        let mut pc = entry;
        while pc != until {
            self.at = pc;
            let insn = match self.decode(pc) {
                Ok(insn) => insn,
                Err(stop) => {
                    if stop == Stop::Unmodelled {
                        self.beyond.insert(pc);
                    }
                    return Err(stop);
                }
            };
            if insn.ops.is_empty() {
                *budget = budget.checked_sub(1).ok_or(Stop::Budget)?;
            }
            let stepped = match &insn.pure {
                Some(summary) if *budget as usize >= insn.ops.len() => self.recall(pc, &insn, summary, budget),
                _ => self.step(&insn, budget),
            };
            if stepped == Err(Stop::Unmodelled) {
                self.beyond.insert(pc);
            }
            let next = stepped?;
            if insn.jump.is_some() {
                insn.ways.set(insn.ways.get() | if next == insn.next { 1 } else { 2 });
            }
            pc = next;
        }
        Ok(())
    }

    /// Whether the instruction a run stopped at is of a vector extension newer than SSE3:
    /// one with a VEX or EVEX prefix, or of the `0F 38` and `0F 3A` opcode maps.
    pub(super) fn stopped_at_vector(&self) -> bool {
        let mut code = [0; 16];
        if self.image.fill_span(&mut code, self.at) != 0 {
            return false;
        }
        let legacy = |b: &u8| matches!(b, 0x26 | 0x2e | 0x36 | 0x3e | 0x64 | 0x65 | 0x66 | 0x67 | 0xf2 | 0xf3);
        let at = code.iter().take(4).take_while(|b| legacy(b)).count();
        // Outside 64-bit mode these bytes are LES, LDS and BOUND unless the next names registers.
        if matches!(code[at], 0xc4 | 0xc5 | 0x62) {
            return self.pointer == 8 || code[at + 1] >= 0xc0;
        }
        let at = at + usize::from(self.pointer == 8 && code[at] & 0xf0 == 0x40);
        matches!(code[at..at + 2], [0x0f, 0x38 | 0x3a])
    }

    /// Whether the instructions run so far may count in 16 bits, which wraps at 65,536:
    /// they step a word by a constant, or widen the word of a register they step or a
    /// word of the frame.
    pub(super) fn computes_words(&self) -> bool {
        let register = |operand: Option<Operand>| match operand {
            Some(Operand { place: Place::Register(at), size }) if at < REGISTERS => Some((at, size)),
            _ => None,
        };
        let frame: Vec<usize> = ["ESP", "EBP", "RSP", "RBP"]
            .iter()
            .filter_map(|name| Some(self.translate.get_register_data(name).ok()?.offset as usize))
            .collect();
        let ops = || self.code.values().flatten().flat_map(|insn| &insn.ops);
        let stepped: Vec<(usize, usize)> = ops().filter(|op| steps(op)).filter_map(|op| register(op.out)).collect();
        if stepped.iter().any(|&(_, size)| size == 2) {
            return true;
        }
        let widened = ops().filter(|op| matches!(op.code, CPUI_INT_ZEXT | CPUI_INT_SEXT)).filter_map(|op| register(op.ins[0]));
        if widened.filter(|&(_, size)| size == 2).any(|(word, _)| stepped.iter().any(|&(at, _)| at == word)) {
            return true;
        }
        self.code.values().flatten().any(|insn| {
            // The addresses the instruction computes from the stack or the frame pointer,
            // and the words it loads from them.
            let (mut in_frame, mut loaded) = (Vec::new(), Vec::new());
            insn.ops.iter().any(|op| match op.code {
                CPUI_INT_ADD | CPUI_INT_SUB => {
                    if register(op.ins[0]).is_some_and(|(at, _)| frame.contains(&at)) {
                        in_frame.extend(op.out.map(|out| out.place));
                    }
                    false
                }
                CPUI_LOAD => {
                    if op.ins[0].is_some_and(|at| in_frame.contains(&at.place)) {
                        loaded.extend(op.out.filter(|out| out.size == 2).map(|out| out.place));
                    }
                    false
                }
                CPUI_INT_ZEXT | CPUI_INT_SEXT => op.ins[0].is_some_and(|word| loaded.contains(&word.place)),
                _ => false,
            })
        })
    }

    /// The constants the instructions run so far set a register to, add to one or
    /// compare with: not the masks of logical operations, nor where in memory one reads
    /// or writes.
    pub(super) fn constants(&self) -> impl Iterator<Item = u64> + '_ {
        self.code.values().flatten().flat_map(|insn| {
            // The sums the instruction reads or writes memory at, or adds to again.
            let addresses: Vec<Place> = insn
                .ops
                .iter()
                .flat_map(|op| match op.code {
                    CPUI_LOAD | CPUI_STORE => [op.ins[0], None],
                    CPUI_INT_ADD => [op.ins[0], op.ins[1]],
                    _ => [None, None],
                })
                .flatten()
                .map(|operand| operand.place)
                .collect();
            let counts = insn.ops.iter().filter(move |op| match op.code {
                CPUI_INT_ADD | CPUI_INT_SUB => op.out.is_some_and(|out| match out.place {
                    Place::Register(at) => at < REGISTERS || !addresses.contains(&out.place),
                    _ => false,
                }),
                code => matches!(
                    code,
                    CPUI_COPY
                        | CPUI_INT_EQUAL
                        | CPUI_INT_NOTEQUAL
                        | CPUI_INT_LESS
                        | CPUI_INT_LESSEQUAL
                        | CPUI_INT_SLESS
                        | CPUI_INT_SLESSEQUAL
                        | CPUI_INT_CARRY
                        | CPUI_INT_SCARRY
                        | CPUI_INT_SBORROW
                ),
            });
            counts.flat_map(|op| op.ins).filter_map(|operand| match operand?.place {
                Place::Constant(value) => Some(value),
                _ => None,
            })
        })
    }

    /// The places that conditional jumps the runs went through never went on to, each
    /// with the jump.
    pub(super) fn one_way(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        let jumps = self.code.iter().filter(|(pc, _)| !self.beyond.contains(pc));
        jumps.filter_map(|(&pc, insn)| Some((pc, insn.as_ref()?))).flat_map(|(pc, insn)| {
            let ways = insn.ways.get();
            let target = insn.jump.filter(|_| ways & 2 == 0);
            let next = insn.jump.and((ways & 1 == 0).then_some(insn.next));
            target.into_iter().chain(next).map(move |to| (pc, to))
        })
    }

    /// How many instructions the runs came to.
    pub(super) fn ran(&self) -> usize {
        self.code.len()
    }

    /// How far the runs came: the instructions, and the ways out of each conditional jump.
    pub(super) fn reach(&self) -> usize {
        let ways = self.code.values().flatten().map(|insn| insn.ways.get().count_ones() as usize);
        self.code.len() + ways.sum::<usize>()
    }

    /// Whether a run came to the instruction at `pc`.
    pub(super) fn came_to(&self, pc: u64) -> bool {
        self.code.contains_key(&pc)
    }

    /// The instructions that runs went through and on from.
    pub(super) fn passed(&self) -> impl Iterator<Item = u64> + '_ {
        self.code.keys().copied().filter(|pc| !self.beyond.contains(pc))
    }

    /// Whether a run read a variable of the image.
    pub(super) fn read_variable(&self) -> bool {
        !self.readers.borrow().is_empty()
    }

    /// Whether every variable the runs read lies in one of `areas`.
    pub(super) fn read_only(&self, areas: &[(u64, u64)]) -> bool {
        self.read.borrow().iter().all(|at| areas.iter().any(|&(lo, hi)| (lo..hi).contains(at)))
    }

    /// The memory that the instructions from `pc` on, in the order of their bytes, write
    /// at a fixed address, up to a return or `count` instructions.
    pub(super) fn stores_after(&self, mut pc: u64, count: usize) -> Vec<(u64, u64)> {
        let mut stores = Vec::new();
        for _ in 0..count {
            let Some(insn) = self.translate_at(pc) else { break };
            for op in &insn.ops {
                let at = match (op.code, op.ins[0], op.out) {
                    (CPUI_STORE, Some(Operand { place: Place::Constant(at), .. }), _) => op.ins[1].map(|value| (at, value.size)),
                    (_, _, Some(Operand { place: Place::Memory(at), size })) => Some((at, size)),
                    _ => None,
                };
                stores.extend(at.map(|(at, size)| (at, at.saturating_add(size as u64))));
            }
            if insn.ops.iter().any(|op| op.code == CPUI_RETURN) {
                break;
            }
            pc = insn.next;
        }
        stores
    }

    /// The constants that the instructions which read a variable, and the two after each,
    /// compare with or mask by.
    pub(super) fn compared_near(&self) -> BTreeSet<u64> {
        // As translated: a compare may set only flags nothing reads.
        let after = |pc: &u64| self.translated.get(pc).cloned().flatten();
        let mut near = Vec::new();
        for reader in self.readers.borrow().iter() {
            let mut insn = after(reader);
            for _ in 0..3 {
                let Some(this) = insn else { break };
                insn = after(&this.next);
                near.push(this);
            }
        }
        let ops = near.iter().flat_map(|insn| &insn.ops);
        let compares =
            ops.filter(|op| matches!(op.code, CPUI_INT_LESS | CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_AND));
        compares
            .flat_map(|op| op.ins)
            .filter_map(|operand| match operand?.place {
                Place::Constant(value) => Some(value),
                _ => None,
            })
            .collect()
    }

    /// The constants that any of the routine's instructions compare with or mask by, and
    /// those that make an unsigned or a signed order the other way: a compiler loads a
    /// variable once and may compare it anywhere.
    pub(super) fn compared(&self) -> BTreeSet<u64> {
        // As translated: a compare may set only flags nothing reads.
        let ops = self.translated.values().flatten().flat_map(|insn| &insn.ops);
        let mut values = BTreeSet::new();
        for op in ops {
            let constants = op.ins.iter().flatten().filter_map(|operand| match operand.place {
                Place::Constant(value) => Some((value & narrow_mask(operand.size), operand.size)),
                _ => None,
            });
            for (value, size) in constants {
                match op.code {
                    CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_AND => {
                        values.insert(value);
                    }
                    CPUI_INT_LESS | CPUI_INT_LESSEQUAL | CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL => {
                        values.extend([value, value.wrapping_add(1) & narrow_mask(size)]);
                    }
                    // An addition of the negated constant compares as the subtraction would.
                    CPUI_INT_CARRY => {
                        values.extend([value, value.wrapping_neg() & narrow_mask(size)]);
                    }
                    _ => {}
                }
            }
        }
        values
    }

    fn decode(&mut self, pc: u64) -> Result<Rc<Insn>, Stop> {
        if let Some(insn) = self.code.get(&pc) {
            return insn.clone().ok_or(Stop::Unmodelled);
        }
        if self.code.len() >= MAX_CODE {
            return Err(Stop::Budget);
        }
        let insn = self.translated(pc).map(|insn| {
            // A branch within the instruction counts its ops.
            let internal = |op: &Op| {
                matches!(op.code, CPUI_BRANCH | CPUI_CBRANCH)
                    && matches!(op.ins[0], Some(Operand { place: Place::Constant(_), .. }))
            };
            if insn.ops.iter().any(internal) {
                return Rc::new(Insn { next: insn.next, ops: insn.ops.clone(), pure: None, jump: jump(pc, &insn), ways: Cell::default() });
            }
            let mut live: Vec<bool> = (0..insn.ops.len())
                .map(|index| {
                    let op = &insn.ops[index];
                    !(pure(op) && self.flag(op.out).is_some_and(|at| self.unread(&insn, index + 1, at, LOOKAHEAD)))
                })
                .collect();
            // Then what computed only those: a temporary is the instruction's own.
            for index in (0..insn.ops.len()).rev() {
                let Some(Operand { place: Place::Register(at), size }) = insn.ops[index].out else { continue };
                let read = |op: &Op| {
                    op.ins.iter().flatten().any(|operand| match operand.place {
                        Place::Register(from) => from < at + size && at < from + operand.size,
                        _ => false,
                    })
                };
                let later = insn.ops[index + 1..].iter().zip(&live[index + 1..]).any(|(op, live)| *live && read(op));
                if at >= REGISTERS && !later && pure(&insn.ops[index]) {
                    live[index] = false;
                }
            }
            let ops: Vec<Op> = insn.ops.iter().zip(live).filter(|(_, live)| *live).map(|(op, _)| *op).collect();
            let pure = Summary::of(&ops);
            Rc::new(Insn { next: insn.next, ops, pure, jump: jump(pc, &insn), ways: Cell::default() })
        });
        self.code.insert(pc, insn.clone());
        insn.ok_or(Stop::Unmodelled)
    }

    fn translated(&mut self, pc: u64) -> Option<Rc<Insn>> {
        if let Some(insn) = self.translated.get(&pc) {
            return insn.clone();
        }
        let insn = self.translate_at(pc).map(Rc::new);
        for op in insn.iter().flat_map(|insn| &insn.ops) {
            for operand in op.ins.iter().chain([&op.out]).flatten() {
                match operand.place {
                    Place::Register(at) if at >= REGISTERS => {
                        self.temporaries = self.temporaries.max(at + operand.size)
                    }
                    _ => {}
                }
            }
            if let Some(Operand { place: Place::Register(at), size }) = op.out {
                if at < REGISTERS && !self.written.contains(&(at, size)) {
                    self.written.push((at, size));
                }
            }
        }
        self.translated.insert(pc, insn.clone());
        insn
    }

    /// Whether the flag at `at` is set again, from op `from` of `insn` on, on every path
    /// before anything reads it, looking at most `depth` instructions ahead. Flags are
    /// most of an x86 instruction's p-code, and most are never read.
    fn unread(&mut self, insn: &Insn, from: usize, at: usize, depth: u32) -> bool {
        for op in &insn.ops[from..] {
            if op
                .ins
                .iter()
                .flatten()
                .any(|operand| matches!(operand.place, Place::Register(r) if r <= at && at < r + operand.size))
            {
                return false;
            }
            if self.flag(op.out) == Some(at) {
                return true;
            }
            match (op.code, op.ins[0]) {
                // What a routine leaves in a flag is not its result.
                (CPUI_RETURN, _) => return true,
                (CPUI_BRANCH | CPUI_CBRANCH, Some(Operand { place: Place::Memory(to), .. })) => {
                    if !self.unread_at(to, at, depth) {
                        return false;
                    }
                    if op.code == CPUI_BRANCH {
                        return true;
                    }
                }
                (CPUI_BRANCH | CPUI_CBRANCH | CPUI_BRANCHIND | CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER, _) => {
                    return false
                }
                _ => {}
            }
        }
        self.unread_at(insn.next, at, depth)
    }

    fn unread_at(&mut self, pc: u64, at: usize, depth: u32) -> bool {
        depth > 0 && self.translated(pc).is_some_and(|insn| self.unread(&insn, 0, at, depth - 1))
    }

    fn translate_at(&self, pc: u64) -> Option<Insn> {
        if self.image.fill_span(&mut [0], pc) != 0 {
            return None;
        }
        let mut emit = Emit::default();
        let len = self.translate.one_instruction(&mut emit, &Address::new(Rc::clone(self.space), pc)).ok()?;
        let temporaries = Temporaries::of(&emit)?;
        let ops = emit
            .ops
            .iter()
            .map(|(code, out, vars)| {
                let vars = match code {
                    // The first input names the one memory space.
                    CPUI_LOAD | CPUI_STORE => &vars[1..],
                    // The second is the destination, which has the size of the source.
                    CPUI_CALLOTHER if Some(vars[0].offset) == self.pshuflw => &vars[2..],
                    CPUI_CALLOTHER => &[],
                    _ => &vars[..],
                };
                let mut ins = [None; 3];
                for (slot, var) in ins.iter_mut().zip(vars) {
                    *slot = Some(temporaries.operand(var)?);
                }
                let out = out.as_ref().map(|out| temporaries.operand(out));
                Some(Op::new(*code, if let Some(out) = out { Some(out?) } else { None }, ins))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Insn { next: pc.wrapping_add(len as u64), ops, pure: None, jump: None, ways: Cell::default() })
    }

    /// [`Self::step`] for an instruction with a [`Summary`]: what it wrote, if it has run
    /// on what it now reads.
    fn recall(&mut self, pc: u64, insn: &Insn, summary: &Summary, budget: &mut u32) -> Result<u64, Stop> {
        let (hits, misses) = summary.seen.get();
        if misses > 32 && misses > 2 * hits {
            return self.step(insn, budget);
        }
        self.key.clear();
        self.key.extend_from_slice(&pc.to_le_bytes());
        for &(at, size) in &summary.reads {
            self.key.extend_from_slice(&self.registers[at..at + size]);
        }
        if let Some(wrote) = self.recalled.get(&self.key[..]) {
            let mut from = 0;
            for &(at, size) in &summary.writes {
                self.registers[at..at + size].copy_from_slice(&wrote[from..from + size]);
                from += size;
            }
            *budget -= insn.ops.len() as u32;
            summary.seen.set((hits + 1, misses));
            return Ok(insn.next);
        }
        summary.seen.set((hits, misses + 1));
        let next = self.step(insn, budget)?;
        if self.recalled.len() < RECALLS {
            let mut wrote = Vec::with_capacity(summary.writes.iter().map(|&(_, size)| size).sum());
            for &(at, size) in &summary.writes {
                wrote.extend_from_slice(&self.registers[at..at + size]);
            }
            self.recalled.insert(self.key.as_slice().into(), wrote.into_boxed_slice());
        }
        Ok(next)
    }

    /// Execute one instruction and return the address of the next.
    fn step(&mut self, insn: &Insn, budget: &mut u32) -> Result<u64, Stop> {
        let mut at = 0;
        while let Some(op) = insn.ops.get(at) {
            *budget = budget.checked_sub(1).ok_or(Stop::Budget)?;
            let taken = match op.code {
                CPUI_BRANCH => true,
                CPUI_CBRANCH => self.narrow(op.ins[1])? & 1 != 0,
                CPUI_BRANCHIND | CPUI_RETURN => return self.narrow(op.ins[0]),
                CPUI_CALL => match (op.ins[0], self.known.cookie_check) {
                    (Some(Operand { place: Place::Memory(to), .. }), Some(check)) if to == check => return Ok(to),
                    _ => return Err(Stop::Call),
                },
                CPUI_CALLIND => return Err(Stop::Call),
                _ => {
                    match op.narrow {
                        Some(narrow) => self.compute(op, &narrow)?,
                        None => self.execute(op)?,
                    }
                    false
                }
            };
            if !taken {
                at += 1;
                continue;
            }
            match op.ins[0] {
                Some(Operand { place: Place::Memory(target), .. }) => return Ok(target),
                Some(Operand { place: Place::Constant(by), size }) => {
                    let by = sign_extend(u128::from(by), size) as isize;
                    at = at.checked_add_signed(by).ok_or(Stop::Unmodelled)?;
                }
                _ => return Err(Stop::Unmodelled),
            }
        }
        Ok(insn.next)
    }

    #[inline(always)]
    fn compute(&mut self, op: &Op, narrow: &Narrow) -> Result<(), Stop> {
        let source = |source: Source| match source {
            Source::Register(at, mask) => self
                .registers
                .get(at..at + 8)
                .map(|bytes| u64::from_le_bytes(bytes.try_into().unwrap_or_default()) & mask),
            Source::Constant(value) => Some(value),
        };
        let (Some(x), Some(y)) = (source(narrow.x), source(narrow.y)) else { return Err(Stop::Unmodelled) };
        let value = match op.code {
            CPUI_COPY | CPUI_SUBPIECE if narrow.sizes.1 == 0 => Some(x),
            code => evaluate_narrow(code, narrow.size, narrow.sizes, x, y),
        };
        let Some(value) = value else { return self.execute(op) };
        let mask = narrow_mask(narrow.size);
        let slot: &mut [u8; 8] = self
            .registers
            .get_mut(narrow.out..narrow.out + 8)
            .and_then(|slot| slot.try_into().ok())
            .ok_or(Stop::Unmodelled)?;
        *slot = (u64::from_le_bytes(*slot) & !mask | value & mask).to_le_bytes();
        Ok(())
    }

    fn execute(&mut self, op: &Op) -> Result<(), Stop> {
        let [a, b, _] = op.ins;
        match op.code {
            CPUI_STORE => {
                let (addr, from) = (self.narrow(a)?, b.ok_or(Stop::Unmodelled)?);
                return self.copy(from, Operand { place: Place::Memory(addr), size: from.size });
            }
            CPUI_LOAD => {
                let (addr, out) = (self.narrow(a)?, op.out.ok_or(Stop::Unmodelled)?);
                let from = Operand { place: Place::Memory(addr), size: out.size };
                if out.size <= 8 {
                    let value = self.narrow(Some(from))?;
                    return self.store_narrow(out, value);
                }
                return self.copy(from, out);
            }
            CPUI_COPY => {
                let (from, to) = (a.ok_or(Stop::Unmodelled)?, op.out.ok_or(Stop::Unmodelled)?);
                if from.size <= 8 && to.size <= 8 {
                    let value = self.narrow(a)?;
                    return self.store_narrow(to, value);
                }
                if from.size > WIDE {
                    return self.copy(from, to);
                }
                let value = self.value(a)?;
                return self.store(to, value);
            }
            _ => {}
        }
        let out = op.out.ok_or(Stop::Unmodelled)?;
        let sizes = (a.map_or(0, |a| a.size), b.map_or(0, |b| b.size));
        // A byte or a word of a vector register: read in place.
        if let (CPUI_SUBPIECE, Some(Operand { place: Place::Register(at), size })) = (op.code, a) {
            let by = usize::try_from(self.narrow(b)?).unwrap_or(usize::MAX);
            if (9..=WIDE).contains(&size) && out.size <= 8 && by.saturating_add(out.size) <= size {
                let value = self.narrow(Some(Operand { place: Place::Register(at + by), size: out.size }))?;
                return self.store_narrow(out, value);
            }
        }
        if out.size <= 8 && sizes.0 <= 8 && sizes.1 <= 8 {
            let x = self.narrow(a)?;
            let y = if b.is_some() { self.narrow(b)? } else { 0 };
            if let Some(value) = evaluate_narrow(op.code, out.size, sizes, x, y) {
                return self.store_narrow(out, value);
            }
        }
        let x = self.value(a)?;
        let y = if b.is_some() { self.value(b)? } else { 0 };
        let value = evaluate(op.code, out.size, sizes, x, y).ok_or(Stop::Unmodelled)?;
        self.store(out, value)
    }

    /// Move bytes of any width.
    fn copy(&mut self, from: Operand, to: Operand) -> Result<(), Stop> {
        let mut bytes = [0; 64];
        let bytes = bytes.get_mut(..from.size.max(to.size)).ok_or(Stop::Unmodelled)?;
        self.read(from, &mut bytes[..from.size])?;
        self.write(to, bytes)
    }

    /// [`Self::value`] of at most eight bytes, which is most of them.
    #[inline(always)]
    fn narrow(&self, from: Option<Operand>) -> Result<u64, Stop> {
        match from {
            Some(Operand { place: Place::Register(at), size }) if size <= 8 => match self.registers.get(at..at + 8) {
                Some(bytes) => Ok(u64::from_le_bytes(bytes.try_into().unwrap_or_default()) & narrow_mask(size)),
                None => Err(Stop::Unmodelled),
            },
            Some(Operand { place: Place::Constant(value), size }) => Ok(value & narrow_mask(size)),
            _ => self.narrow_elsewhere(from),
        }
    }

    #[inline(never)]
    fn narrow_elsewhere(&self, from: Option<Operand>) -> Result<u64, Stop> {
        let from = from.ok_or(Stop::Unmodelled)?;
        if from.size > 8 {
            return self.value(Some(from)).map(|value| value as u64);
        }
        let mut bytes = [0; 8];
        self.read(from, &mut bytes[..from.size])?;
        Ok(u64::from_le_bytes(bytes))
    }

    #[inline]
    fn store_narrow(&mut self, to: Operand, value: u64) -> Result<(), Stop> {
        match to.place {
            Place::Register(at) => {
                let slot: &mut [u8; 8] =
                    self.registers.get_mut(at..at + 8).and_then(|slot| slot.try_into().ok()).ok_or(Stop::Unmodelled)?;
                let kept = u64::from_le_bytes(*slot) & !narrow_mask(to.size);
                *slot = (kept | value & narrow_mask(to.size)).to_le_bytes();
                Ok(())
            }
            _ => self.write(to, &value.to_le_bytes()),
        }
    }

    #[inline]
    fn value(&self, from: Option<Operand>) -> Result<u128, Stop> {
        let from = from.ok_or(Stop::Unmodelled)?;
        if from.size > WIDE {
            return Err(Stop::Unmodelled);
        }
        match from.place {
            Place::Constant(value) => Ok(u128::from(value) & mask(from.size)),
            // A register is followed by room for a whole value.
            Place::Register(at) => {
                let bytes = self.registers.get(at..at + WIDE).ok_or(Stop::Unmodelled)?;
                Ok(u128::from_le_bytes(bytes.try_into().map_err(|_| Stop::Unmodelled)?) & mask(from.size))
            }
            Place::Memory(_) => {
                let mut bytes = [0; WIDE];
                self.read(from, &mut bytes[..from.size])?;
                Ok(u128::from_le_bytes(bytes))
            }
        }
    }

    /// Write the low bytes of `value` to `to`.
    #[inline]
    fn store(&mut self, to: Operand, value: u128) -> Result<(), Stop> {
        match to.place {
            Place::Register(at) if to.size <= WIDE => {
                let slot: &mut [u8; WIDE] = self
                    .registers
                    .get_mut(at..at + WIDE)
                    .and_then(|slot| slot.try_into().ok())
                    .ok_or(Stop::Unmodelled)?;
                let kept = u128::from_le_bytes(*slot) & !mask(to.size);
                *slot = (kept | value & mask(to.size)).to_le_bytes();
                Ok(())
            }
            _ => self.write(to, &value.to_le_bytes()),
        }
    }

    fn read(&self, from: Operand, into: &mut [u8]) -> Result<(), Stop> {
        match from.place {
            Place::Constant(value) => {
                let value = value.to_le_bytes();
                let count = into.len().min(value.len());
                into[..count].copy_from_slice(&value[..count]);
            }
            Place::Register(at) => {
                into.copy_from_slice(self.registers.get(at..at + into.len()).ok_or(Stop::Unmodelled)?)
            }
            Place::Memory(addr) => match self.memory.get(addr, into.len()) {
                Some(bytes) => into.copy_from_slice(bytes),
                None if self.image.fill_span(into, addr) != 0 => return Err(Stop::Fault),
                None if self.known.cookie == Some(addr) => {}
                None if self.known.variables.iter().any(|&(lo, hi)| (lo..hi).contains(&addr)) => {
                    self.readers.borrow_mut().insert(self.at);
                    self.read.borrow_mut().insert(addr);
                    if let Some((values, seed)) = &self.assumed {
                        let value = values[((addr ^ seed).wrapping_mul(MIX) >> 32) as usize % values.len()];
                        into.iter_mut().zip(value.to_le_bytes().into_iter().cycle()).for_each(|(to, from)| *to = from);
                    }
                }
                None => {}
            },
        }
        Ok(())
    }

    fn write(&mut self, to: Operand, bytes: &[u8]) -> Result<(), Stop> {
        let into = match to.place {
            Place::Constant(_) => return Err(Stop::Unmodelled),
            Place::Register(at) => self.registers.get_mut(at..at + to.size).ok_or(Stop::Unmodelled)?,
            Place::Memory(addr) => self.memory.get_mut(addr, to.size).ok_or(Stop::Fault)?,
        };
        into.copy_from_slice(bytes.get(..to.size).ok_or(Stop::Unmodelled)?);
        Ok(())
    }

    /// The offset of the register named `name`, which holds a pointer.
    pub(super) fn place(&mut self, name: &str) -> Option<usize> {
        let storage = self.translate.get_register_data(name).ok()?;
        let (at, size) = (storage.offset as usize, storage.size as usize);
        (size == self.pointer && at + size <= REGISTERS).then(|| {
            if !self.written.contains(&(at, size)) {
                self.written.push((at, size));
            }
            at
        })
    }

    /// The register at `at`, from [`Self::place`]: a value the routine is entered with
    /// or leaves.
    pub(super) fn register(&mut self, at: usize) -> &mut [u8] {
        &mut self.registers[at..at + self.pointer]
    }

    /// The offset of the flag `operand` is.
    fn flag(&self, operand: Option<Operand>) -> Option<usize> {
        match operand {
            Some(Operand { place: Place::Register(at), size: 1 }) if self.flags.contains(&at) => Some(at),
            _ => None,
        }
    }

    /// Every register and temporary to zero.
    pub(super) fn clear(&mut self) {
        for &(at, size) in &self.written {
            self.registers[at..at + size].fill(0);
        }
        self.registers[REGISTERS..self.temporaries.max(REGISTERS)].fill(0);
    }

    pub(super) fn pointer(&self) -> usize {
        self.pointer
    }

    /// Where the instructions run so far lie and end, from `entry`.
    pub(super) fn shape(&self, entry: u64) -> Vec<u64> {
        let run = self.code.iter().filter_map(|(pc, insn)| Some([*pc, insn.as_ref()?.next]));
        let mut shape: Vec<u64> = run.flatten().map(|at| at.wrapping_sub(entry)).collect();
        shape.sort_unstable();
        shape
    }
}

/// Instructions [`Machine::unread`] looks ahead.
const LOOKAHEAD: u32 = 3;

/// The flags an arithmetic instruction sets.
const FLAGS: [&str; 6] = ["CF", "PF", "AF", "ZF", "SF", "OF"];

/// Whether `op` only computes its output, from registers and constants, and cannot stop a
/// run: what nothing reads can go.
fn pure(op: &Op) -> bool {
    let operands = op.ins.iter().chain([&op.out]).flatten();
    let held = operands.clone().all(|operand| operand.size <= WIDE && !matches!(operand.place, Place::Memory(_)));
    let pieces = op.code != CPUI_PIECE || operands.map(|operand| operand.size).sum::<usize>() <= 2 * WIDE;
    held && pieces
        && op.out.is_some()
        && matches!(
            op.code,
            CPUI_COPY
                | CPUI_INT_EQUAL
                | CPUI_INT_NOTEQUAL
                | CPUI_INT_SLESS
                | CPUI_INT_SLESSEQUAL
                | CPUI_INT_LESS
                | CPUI_INT_LESSEQUAL
                | CPUI_INT_ZEXT
                | CPUI_INT_SEXT
                | CPUI_INT_ADD
                | CPUI_INT_SUB
                | CPUI_INT_CARRY
                | CPUI_INT_SCARRY
                | CPUI_INT_SBORROW
                | CPUI_INT_2COMP
                | CPUI_INT_NEGATE
                | CPUI_INT_XOR
                | CPUI_INT_AND
                | CPUI_INT_OR
                | CPUI_INT_LEFT
                | CPUI_INT_RIGHT
                | CPUI_INT_SRIGHT
                | CPUI_INT_MULT
                | CPUI_BOOL_NEGATE
                | CPUI_BOOL_XOR
                | CPUI_BOOL_AND
                | CPUI_BOOL_OR
                | CPUI_PIECE
                | CPUI_SUBPIECE
                | CPUI_POPCOUNT
                | CPUI_LZCOUNT
        )
}

/// Whether `op` adds a constant to a value or takes one from it.
fn steps(op: &Op) -> bool {
    matches!(op.code, CPUI_INT_ADD | CPUI_INT_SUB) && matches!(op.ins[1], Some(Operand { place: Place::Constant(_), .. }))
}

/// The target of the conditional jump `insn` at `pc` is, other than the instruction
/// itself and the next one (a repeated string instruction, a conditional move).
fn jump(pc: u64, insn: &Insn) -> Option<u64> {
    insn.ops.iter().find_map(|op| match (op.code, op.ins[0]) {
        (CPUI_CBRANCH, Some(Operand { place: Place::Memory(to), .. })) if to != pc && to != insn.next => Some(to),
        _ => None,
    })
}

/// Where one instruction's temporaries go. They carry nothing to the next one.
struct Temporaries(Vec<(u64, u64, usize)>);

impl Temporaries {
    fn of(emit: &Emit) -> Option<Self> {
        let nodes = emit.ops.iter().flat_map(|(_, out, vars)| out.iter().chain(vars));
        let mut spans: Vec<(u64, u64)> = nodes
            .filter(|node| node.space.as_ref().is_some_and(|space| space.get_type() == spacetype::IPTR_INTERNAL))
            .map(|node| (node.offset, node.offset + u64::from(node.size)))
            .collect();
        spans.sort_unstable();
        let (mut merged, mut at): (Vec<(u64, u64, usize)>, usize) = (Vec::new(), REGISTERS);
        for (start, end) in spans {
            match merged.last_mut() {
                Some((_, last, _)) if start < *last => {
                    at += end.saturating_sub(*last) as usize;
                    *last = end.max(*last);
                }
                _ => {
                    merged.push((start, end, at));
                    at += (end - start) as usize;
                }
            }
        }
        (at <= REGISTERS + TEMPORARIES).then_some(Self(merged))
    }

    fn operand(&self, node: &VarnodeData) -> Option<Operand> {
        let space = node.space.as_ref()?;
        let size = node.size as usize;
        let place = match space.get_type() {
            spacetype::IPTR_CONSTANT => Place::Constant(node.offset),
            spacetype::IPTR_INTERNAL => {
                let &(start, _, at) = self.0.get(self.0.partition_point(|&(_, end, _)| end <= node.offset))?;
                Place::Register(at + (node.offset - start) as usize)
            }
            _ if space.get_name() == "register" && node.offset as usize + size <= REGISTERS => {
                Place::Register(node.offset as usize)
            }
            _ if space.get_name() == "ram" => Place::Memory(node.offset),
            _ => return None,
        };
        Some(Operand { place, size })
    }
}

/// [`evaluate`] on operands of at most eight bytes, in 64 bits; `None` leaves the
/// operation to it.
#[inline(always)]
fn evaluate_narrow(code: OpCode, size: usize, sizes: (usize, usize), x: u64, y: u64) -> Option<u64> {
    let signed = |value: u64, size: usize| {
        let unused = 64 - 8 * size.clamp(1, 8) as u32;
        ((value << unused) as i64) >> unused
    };
    let shift = u32::try_from(y).unwrap_or(u32::MAX);
    let bits = 8 * sizes.0 as u32;
    let overflows = |result: u64, y: i64| {
        let (sx, result) = (signed(x, sizes.0), signed(result & narrow_mask(sizes.0), sizes.0));
        (sx < 0) == (y < 0) && (result < 0) != (sx < 0)
    };
    let value = match code {
        CPUI_INT_EQUAL => u64::from(x == y),
        CPUI_INT_NOTEQUAL => u64::from(x != y),
        CPUI_INT_SLESS => u64::from(signed(x, sizes.0) < signed(y, sizes.1)),
        CPUI_INT_SLESSEQUAL => u64::from(signed(x, sizes.0) <= signed(y, sizes.1)),
        CPUI_INT_LESS => u64::from(x < y),
        CPUI_INT_LESSEQUAL => u64::from(x <= y),
        CPUI_INT_ZEXT => x,
        CPUI_INT_SEXT => signed(x, sizes.0) as u64,
        CPUI_INT_ADD => x.wrapping_add(y),
        CPUI_INT_SUB => x.wrapping_sub(y),
        CPUI_INT_CARRY => u64::from(x > narrow_mask(sizes.0).wrapping_sub(y)),
        CPUI_INT_SCARRY => u64::from(overflows(x.wrapping_add(y), signed(y, sizes.1))),
        // x - y overflows as x + (-y) would, with the sign of y turned.
        CPUI_INT_SBORROW => u64::from(overflows(x.wrapping_sub(y), !signed(y, sizes.1))),
        CPUI_INT_2COMP => x.wrapping_neg(),
        CPUI_INT_NEGATE => !x,
        CPUI_INT_XOR => x ^ y,
        CPUI_INT_AND => x & y,
        CPUI_INT_OR => x | y,
        CPUI_INT_LEFT => {
            if shift < bits {
                x << shift
            } else {
                0
            }
        }
        CPUI_INT_RIGHT => {
            if shift < bits {
                x >> shift
            } else {
                0
            }
        }
        CPUI_INT_SRIGHT => (signed(x, sizes.0) >> shift.min(63)) as u64,
        CPUI_INT_MULT => x.wrapping_mul(y),
        CPUI_INT_DIV => x.checked_div(y)?,
        CPUI_INT_REM => x.checked_rem(y)?,
        CPUI_INT_SDIV if y != 0 => signed(x, sizes.0).wrapping_div(signed(y, sizes.1)) as u64,
        CPUI_INT_SREM if y != 0 => signed(x, sizes.0).wrapping_rem(signed(y, sizes.1)) as u64,
        CPUI_BOOL_NEGATE => (x & 1) ^ 1,
        CPUI_BOOL_XOR => (x ^ y) & 1,
        CPUI_BOOL_AND => x & y & 1,
        CPUI_BOOL_OR => (x | y) & 1,
        CPUI_PIECE if sizes.0 + sizes.1 <= 8 && sizes.1 < 8 => (x << (8 * sizes.1)) | y,
        CPUI_SUBPIECE => {
            if shift < 8 {
                x >> (8 * shift)
            } else {
                0
            }
        }
        CPUI_POPCOUNT => u64::from(x.count_ones()),
        CPUI_LZCOUNT => u64::from(x.leading_zeros() - (64 - bits)),
        _ => return None,
    };
    Some(value & narrow_mask(size))
}

fn narrow_mask(size: usize) -> u64 {
    if size >= 8 {
        u64::MAX
    } else {
        (1 << (8 * size)) - 1
    }
}

fn mask(size: usize) -> u128 {
    if size >= 16 {
        u128::MAX
    } else {
        (1 << (8 * size)) - 1
    }
}

fn sign_extend(value: u128, size: usize) -> i128 {
    let unused = 128 - 8 * size.clamp(1, 16) as u32;
    ((value << unused) as i128) >> unused
}

/// The result of an integer or boolean operation on inputs of `sizes` bytes.
fn evaluate(code: OpCode, size: usize, sizes: (usize, usize), x: u128, y: u128) -> Option<u128> {
    if size > WIDE || sizes.0 > WIDE || sizes.1 > WIDE {
        return None;
    }
    let (sx, sy) = (|| sign_extend(x, sizes.0), || sign_extend(y, sizes.1));
    let shift = u32::try_from(y).unwrap_or(u32::MAX);
    let bits = 8 * sizes.0 as u32;
    let sum = || sign_extend(x.wrapping_add(y) & mask(sizes.0), sizes.0);
    let difference = || sign_extend(x.wrapping_sub(y) & mask(sizes.0), sizes.0);
    let value = match code {
        CPUI_INT_EQUAL => u128::from(x == y),
        CPUI_INT_NOTEQUAL => u128::from(x != y),
        CPUI_INT_SLESS => u128::from(sx() < sy()),
        CPUI_INT_SLESSEQUAL => u128::from(sx() <= sy()),
        CPUI_INT_LESS => u128::from(x < y),
        CPUI_INT_LESSEQUAL => u128::from(x <= y),
        CPUI_INT_ZEXT => x,
        CPUI_INT_SEXT => sx() as u128,
        CPUI_INT_ADD => x.wrapping_add(y),
        CPUI_INT_SUB => x.wrapping_sub(y),
        CPUI_INT_CARRY => u128::from(x > mask(sizes.0) - y),
        CPUI_INT_SCARRY => u128::from((sx() < 0) == (sy() < 0) && (sum() < 0) != (sx() < 0)),
        CPUI_INT_SBORROW => u128::from((sx() < 0) != (sy() < 0) && (difference() < 0) != (sx() < 0)),
        CPUI_INT_2COMP => x.wrapping_neg(),
        CPUI_INT_NEGATE => !x,
        CPUI_INT_XOR => x ^ y,
        CPUI_INT_AND => x & y,
        CPUI_INT_OR => x | y,
        CPUI_INT_LEFT => {
            if shift < bits {
                x << shift
            } else {
                0
            }
        }
        CPUI_INT_RIGHT => {
            if shift < bits {
                x >> shift
            } else {
                0
            }
        }
        CPUI_INT_SRIGHT => (sx() >> shift.min(127)) as u128,
        CPUI_INT_MULT => x.wrapping_mul(y),
        CPUI_INT_DIV => x.checked_div(y)?,
        CPUI_INT_REM => x.checked_rem(y)?,
        CPUI_INT_SDIV => sx().checked_div(sy())? as u128,
        CPUI_INT_SREM => sx().checked_rem(sy())? as u128,
        CPUI_BOOL_NEGATE => (x & 1) ^ 1,
        CPUI_BOOL_XOR => (x ^ y) & 1,
        CPUI_BOOL_AND => x & y & 1,
        CPUI_BOOL_OR => (x | y) & 1,
        CPUI_PIECE if sizes.0 + sizes.1 <= WIDE => (x << (8 * sizes.1)) | y,
        CPUI_SUBPIECE => {
            if shift < WIDE as u32 {
                x >> (8 * shift)
            } else {
                0
            }
        }
        CPUI_POPCOUNT => u128::from(x.count_ones()),
        CPUI_LZCOUNT => u128::from(x.leading_zeros() - (128 - bits)),
        // The only user-defined operation given inputs: PSHUFLW.
        CPUI_CALLOTHER if sizes.0 == 16 => (0..4).fold(x >> 64 << 64, |value, word| {
            let from = 16 * (y as u32 >> (2 * word) & 3);
            value | (x >> from & 0xffff) << (16 * word)
        }),
        _ => return None,
    };
    Some(value & mask(size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluation_is_at_the_operand_size() {
        let byte = |code, x, y| evaluate(code, 1, (1, 1), x, y);
        assert_eq!(byte(CPUI_INT_ADD, 0xff, 2), Some(1));
        assert_eq!(byte(CPUI_INT_CARRY, 0xff, 1), Some(1));
        assert_eq!(byte(CPUI_INT_CARRY, 0xfe, 1), Some(0));
        assert_eq!(byte(CPUI_INT_SCARRY, 0x7f, 1), Some(1));
        assert_eq!(byte(CPUI_INT_SCARRY, 0xff, 1), Some(0));
        assert_eq!(byte(CPUI_INT_SBORROW, 0x80, 1), Some(1));
        assert_eq!(byte(CPUI_INT_SBORROW, 0, 1), Some(0));
        assert_eq!(byte(CPUI_INT_SLESS, 0x80, 1), Some(1));
        assert_eq!(byte(CPUI_INT_LESS, 0x80, 1), Some(0));
        assert_eq!(byte(CPUI_INT_SRIGHT, 0x80, 9), Some(0xff));
        assert_eq!(byte(CPUI_INT_RIGHT, 0x80, 8), Some(0));
        assert_eq!(byte(CPUI_INT_DIV, 1, 0), None);
        assert_eq!(evaluate(CPUI_INT_SEXT, 4, (1, 0), 0x80, 0), Some(0xffff_ff80));
        assert_eq!(evaluate(CPUI_PIECE, 4, (2, 2), 0x1234, 0x5678), Some(0x1234_5678));
        assert_eq!(evaluate(CPUI_SUBPIECE, 2, (4, 4), 0x1234_5678, 1), Some(0x3456));
        assert_eq!(evaluate(CPUI_LZCOUNT, 4, (2, 0), 1, 0), Some(15));
        assert_eq!(evaluate(CPUI_INT_ADD, 32, (32, 32), 0, 0), None, "wider than it computes on");
        let words = 0x8888_7777_6666_5555_4444_3333_2222_1111;
        assert_eq!(evaluate(CPUI_CALLOTHER, 16, (16, 8), words, 0x1b), Some(0x8888_7777_6666_5555_1111_2222_3333_4444));
        assert_eq!(evaluate(CPUI_FLOAT_ADD, 4, (4, 4), 0, 0), None);
    }

    #[test]
    fn narrow_evaluation_is_the_wide_one() {
        let codes = [
            CPUI_INT_EQUAL,
            CPUI_INT_NOTEQUAL,
            CPUI_INT_SLESS,
            CPUI_INT_SLESSEQUAL,
            CPUI_INT_LESS,
            CPUI_INT_LESSEQUAL,
            CPUI_INT_ZEXT,
            CPUI_INT_SEXT,
            CPUI_INT_ADD,
            CPUI_INT_SUB,
            CPUI_INT_CARRY,
            CPUI_INT_SCARRY,
            CPUI_INT_SBORROW,
            CPUI_INT_2COMP,
            CPUI_INT_NEGATE,
            CPUI_INT_XOR,
            CPUI_INT_AND,
            CPUI_INT_OR,
            CPUI_INT_LEFT,
            CPUI_INT_RIGHT,
            CPUI_INT_SRIGHT,
            CPUI_INT_MULT,
            CPUI_INT_DIV,
            CPUI_INT_REM,
            CPUI_INT_SDIV,
            CPUI_INT_SREM,
            CPUI_BOOL_NEGATE,
            CPUI_BOOL_XOR,
            CPUI_BOOL_AND,
            CPUI_BOOL_OR,
            CPUI_PIECE,
            CPUI_SUBPIECE,
            CPUI_POPCOUNT,
            CPUI_LZCOUNT,
            CPUI_FLOAT_ADD,
        ];
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let edges = [0, 1, 2, 7, 8, 0x7f, 0x80, 0xff, 0x7fff_ffff, 0x8000_0000, i64::MAX as u64, 1 << 63, u64::MAX];
        let mut checked = 0;
        for code in codes {
            for round in 0..3000 {
                let pick = |n: u64| [1, 2, 4, 8, 3][(n % 5) as usize];
                let (s0, s1, n) = (pick(next()), pick(next()), next());
                let (s1, size) = match code {
                    CPUI_PIECE => (s1.min(8 - s0.min(7)), (s0 + s1.min(8 - s0.min(7))).min(8)),
                    CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_LESS | CPUI_INT_LESSEQUAL | CPUI_INT_SLESS
                    | CPUI_INT_SLESSEQUAL | CPUI_INT_CARRY | CPUI_INT_SCARRY | CPUI_INT_SBORROW => (s0, 1),
                    CPUI_INT_ZEXT | CPUI_INT_SEXT => (s1, pick(n).max(s0)),
                    CPUI_SUBPIECE | CPUI_INT_LEFT | CPUI_INT_RIGHT | CPUI_INT_SRIGHT => (s1, s0),
                    _ => (s0, s0),
                };
                let value = |n: u64, size: usize| {
                    let n = if round % 4 == 0 { edges[(n % edges.len() as u64) as usize] } else { n };
                    n & narrow_mask(size)
                };
                let x = value(next(), s0);
                let y = if matches!(code, CPUI_SUBPIECE | CPUI_INT_LEFT | CPUI_INT_RIGHT | CPUI_INT_SRIGHT)
                    && round % 2 == 0
                {
                    next() % 80
                } else {
                    value(next(), s1)
                };
                if let Some(narrow) = evaluate_narrow(code, size, (s0, s1), x, y) {
                    let wide = evaluate(code, size, (s0, s1), x.into(), y.into());
                    assert_eq!(wide, Some(narrow.into()), "{code:?} sizes {s0} {s1} -> {size} of {x:#x} {y:#x}");
                    checked += 1;
                }
            }
        }
        assert!(checked > 90_000, "{checked}");
    }

    /// Code at [`CODE`], which the decoder and the machine read alike.
    #[derive(Clone, Debug)]
    struct Code(Vec<u8>);

    const CODE: u64 = 0x40_1000;
    /// Where a run ends.
    const DONE: u64 = 0x50_0000;

    impl Code {
        fn byte(&self, at: u64) -> Option<u8> {
            self.0.get(usize::try_from(at.checked_sub(CODE)?).ok()?).copied()
        }

        /// `nops` one-byte no-ops and a jump to [`DONE`].
        fn slide(nops: usize) -> Self {
            let mut bytes = vec![0x90; nops];
            let next = CODE + nops as u64 + 5;
            bytes.push(0xe9);
            bytes.extend_from_slice(&(DONE.wrapping_sub(next) as u32).to_le_bytes());
            Code(bytes)
        }
    }

    impl kuna_sleigh::loadimage::LoadImage for Code {
        fn get_file_name(&self) -> &str {
            "code"
        }
        fn get_arch_type(&self) -> Vec<u8> {
            Vec::new()
        }
        fn adjust_vma(&mut self, _: i64) {}
        fn load_fill(&mut self, out: &mut [u8], addr: &Address) -> kuna_base::error::KunaResult<()> {
            for (n, byte) in out.iter_mut().enumerate() {
                *byte = self.byte(addr.get_offset() + n as u64).unwrap_or(0);
            }
            Ok(())
        }
    }

    impl ImageBytes for Code {
        fn fill_span(&self, dst: &mut [u8], start: u64) -> usize {
            if self.byte(start).is_none() {
                return dst.len();
            }
            for (n, byte) in dst.iter_mut().enumerate() {
                *byte = self.byte(start + n as u64).unwrap_or(0);
            }
            0
        }
        fn mapped_covers(&self, lo: u64, hi: u64) -> bool {
            (lo..hi).all(|at| self.byte(at).is_some())
        }
    }

    /// The 32-bit x86 decoder over `code`.
    fn x86(code: &Code) -> (Sleigh, Rc<AddrSpace>) {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../specs/Ghidra/Processors");
        let sla = std::fs::read(root.join("x86/data/languages/x86.sla")).expect("the tests need built specs");
        let mut engine =
            Sleigh::new(Box::new(code.clone()), Box::new(kuna_sleigh::globalcontext::ContextInternal::new()));
        engine.initialize_from_sla(&sla).unwrap();
        for (name, value) in [("addrsize", 1), ("opsize", 1)] {
            engine.set_context_default(name, value);
        }
        let space = Rc::clone(engine.base().manager().get_space_by_name("ram").unwrap());
        (engine, space)
    }

    #[test]
    fn an_instruction_without_operations_costs_one() {
        let code = Code::slide(100);
        let (engine, space) = x86(&code);
        let known = Image::default();
        let mut machine = Machine::new(&engine, &space, &code, &known);
        assert_eq!(machine.run(CODE, DONE, 101), Ok(()));
        assert_eq!(machine.run(CODE, DONE, 100), Err(Stop::Budget), "100 no-ops and a jump took 100 operations");
    }

    #[test]
    fn a_routine_comes_to_a_bounded_number_of_instructions() {
        let code = Code::slide(MAX_CODE + 10);
        let (engine, space) = x86(&code);
        let known = Image::default();
        let mut machine = Machine::new(&engine, &space, &code, &known);
        assert_eq!(machine.run(CODE, DONE, u32::MAX), Err(Stop::Budget));
        assert_eq!(machine.ran(), MAX_CODE);
    }

    #[test]
    fn all_runs_of_a_routine_share_its_allowance() {
        // jmp $
        let code = Code(vec![0xeb, 0xfe]);
        let (engine, space) = x86(&code);
        let known = Image::default();
        let mut machine = Machine::new(&engine, &space, &code, &known);
        machine.allowance = 1000;
        assert_eq!(machine.run(CODE, DONE, 600), Err(Stop::Budget));
        assert_eq!(machine.allowance, 400);
        assert_eq!(machine.run(CODE, DONE, 600), Err(Stop::Budget));
        assert_eq!(machine.allowance, 0);
        machine.forget();
        assert_eq!(machine.allowance, ALLOWANCE);
    }

    #[test]
    fn what_follows_a_cpuid_stores_and_what_a_run_reads_are_known() {
        // cpuid; mov [CODE + 0x40], eax; ret; mov [CODE + 0x44], eax
        let mut bytes = vec![0x0f, 0xa2, 0xa3];
        bytes.extend_from_slice(&(CODE as u32 + 0x40).to_le_bytes());
        bytes.extend_from_slice(&[0xc3, 0xa3]);
        bytes.extend_from_slice(&(CODE as u32 + 0x44).to_le_bytes());
        // At 0x20: mov eax, [CODE + 0x40]; jmp DONE
        bytes.resize(0x20, 0xcc);
        bytes.push(0xa1);
        bytes.extend_from_slice(&(CODE as u32 + 0x40).to_le_bytes());
        bytes.push(0xe9);
        bytes.extend_from_slice(&(DONE.wrapping_sub(CODE + 0x2a) as u32).to_le_bytes());
        bytes.resize(0x48, 0);
        let code = Code(bytes);
        let (engine, space) = x86(&code);
        let known = Image { variables: vec![(CODE + 0x40, CODE + 0x48)], ..Image::default() };
        let mut machine = Machine::new(&engine, &space, &code, &known);
        let isa = (CODE + 0x40, CODE + 0x44);
        assert_eq!(machine.stores_after(CODE, 8), [isa], "up to the return");
        assert!(machine.read_only(&[]), "nothing read yet");
        assert_eq!(machine.run(CODE + 0x20, DONE, 100), Ok(()));
        assert!(machine.read_only(&[isa]));
        assert!(!machine.read_only(&[(CODE + 0x44, CODE + 0x48)]));
    }

    #[test]
    fn a_conditional_jump_counts_the_ways_it_went() {
        // test ecx,ecx; jz +5; jmp DONE; jmp DONE
        let mut bytes = vec![0x85, 0xc9, 0x74, 0x05];
        for next in [CODE + 9, CODE + 14] {
            bytes.push(0xe9);
            bytes.extend_from_slice(&(DONE.wrapping_sub(next) as u32).to_le_bytes());
        }
        let code = Code(bytes);
        let (engine, space) = x86(&code);
        let known = Image::default();
        let mut machine = Machine::new(&engine, &space, &code, &known);
        let ecx = machine.place("ECX").unwrap();
        assert_eq!(machine.run(CODE, DONE, 100), Ok(()));
        assert_eq!(machine.one_way().collect::<Vec<_>>(), [(CODE + 2, CODE + 4)], "ECX 0 jumps");
        assert_eq!(machine.reach(), 3 + 1);
        machine.register(ecx).copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(machine.run(CODE, DONE, 100), Ok(()));
        assert_eq!(machine.one_way().count(), 0, "ECX 1 goes on");
        assert_eq!(machine.ran(), 4);
        assert_eq!(machine.reach(), 4 + 2, "four instructions and both ways of the jump");
    }

    #[test]
    fn only_a_newer_vector_instruction_is_passed_over() {
        let stop = |bytes: &[u8]| {
            let code = Code(bytes.to_vec());
            let (engine, space) = x86(&code);
            let known = Image::default();
            let mut machine = Machine::new(&engine, &space, &code, &known);
            (machine.run(CODE, DONE, 100), machine.stopped_at_vector())
        };
        // pcmpistri xmm0, xmm1, 0x40 (SSE4.2), and vpxor ymm0, ymm0, ymm0 (AVX2)
        assert_eq!(stop(&[0x66, 0x0f, 0x3a, 0x63, 0xc1, 0x40]), (Err(Stop::Unmodelled), true));
        assert_eq!(stop(&[0xc5, 0xfd, 0xef, 0xc0]), (Err(Stop::Unmodelled), true));
        // fld1, and cpuid
        assert_eq!(stop(&[0xd9, 0xe8]), (Err(Stop::Unmodelled), false));
        assert_eq!(stop(&[0x0f, 0xa2]), (Err(Stop::Unmodelled), false));
    }

    #[test]
    fn memory_is_its_blocks_and_nothing_around_them() {
        let mut memory = Memory { blocks: vec![(0x10, vec![1, 2, 3]), (0x20, vec![4])] };
        assert_eq!(memory.get(0x11, 2), Some(&[2, 3][..]));
        assert_eq!(memory.get(0x11, 3), None);
        assert_eq!(memory.get(0xf, 1), None);
        assert_eq!(memory.get_mut(0x20, 1), Some(&mut [4][..]));
    }
}
