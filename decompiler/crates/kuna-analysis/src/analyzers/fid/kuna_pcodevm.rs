//! (kuna `crtnames`) Run one leaf routine of an x86 image on concrete memory.
//!
//! The machine interprets the routine's p-code from its entry to its return. Memory
//! is the caller's [`Memory`] over the image's initial bytes, which a routine may
//! read and may not write. The caller can ask for another value of every variable of
//! the image, so that what the routine does does not rest on one. A run stops at
//! anything that would leave that model: a call, a user-defined or float operation,
//! an access to an unmapped byte, or more work than its budget.

use std::cell::RefCell;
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

#[derive(Clone, Copy, Debug)]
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

struct Op {
    code: OpCode,
    out: Option<Operand>,
    ins: [Option<Operand>; 3],
}

struct Insn {
    next: u64,
    ops: Vec<Op>,
}

/// The x86 register space, and the room after it for one instruction's temporaries.
const REGISTERS: usize = 0x4000;
const TEMPORARIES: usize = 0x800;
/// Spreads an address over 64 bits (2^64 over the golden ratio).
const MIX: u64 = 0x9e37_79b9_7f4a_7c15;

/// The hash of an address: the machine looks one up for every instruction it runs.
#[derive(Default)]
struct Spread(u64);

impl Hasher for Spread {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|&byte| self.write_u64(u64::from(byte)));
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
    /// The instruction being run.
    at: u64,
    code: HashMap<u64, Option<Rc<Insn>>, BuildHasherDefault<Spread>>,
    /// The instructions a run stopped at for want of a model.
    beyond: HashSet<u64>,
    pub(super) registers: Vec<u8>,
    pub(super) memory: Memory,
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
            at: 0,
            code: HashMap::default(),
            beyond: HashSet::new(),
            registers: vec![0; REGISTERS + TEMPORARIES + WIDE],
            memory: Memory::default(),
        }
    }

    /// Drop what was run, for another routine.
    pub(super) fn forget(&mut self) {
        self.code.clear();
        self.beyond.clear();
        self.assumed = None;
        self.readers.get_mut().clear();
    }

    /// Run from `entry` until control reaches `until`. `budget` is in p-code operations.
    pub(super) fn run(&mut self, entry: u64, until: u64, mut budget: u32) -> Result<(), Stop> {
        let mut pc = entry;
        while pc != until {
            self.at = pc;
            let stepped = self.decode(pc).ok_or(Stop::Unmodelled).and_then(|insn| self.step(&insn, &mut budget));
            if stepped == Err(Stop::Unmodelled) {
                self.beyond.insert(pc);
            }
            pc = stepped?;
        }
        Ok(())
    }

    /// How many instructions the runs came to.
    pub(super) fn ran(&self) -> usize {
        self.code.len()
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

    /// The constants that the instructions which read a variable, and the two after each,
    /// compare with or mask by.
    pub(super) fn compared(&self) -> BTreeSet<u64> {
        let after = |pc: &u64| self.code.get(pc).cloned().flatten();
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
        let compares = ops.filter(|op| matches!(op.code, CPUI_INT_LESS | CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_AND));
        compares
            .flat_map(|op| op.ins)
            .filter_map(|operand| match operand?.place {
                Place::Constant(value) => Some(value),
                _ => None,
            })
            .collect()
    }

    fn decode(&mut self, pc: u64) -> Option<Rc<Insn>> {
        if let Some(insn) = self.code.get(&pc) {
            return insn.clone();
        }
        let insn = self.translate_at(pc).map(Rc::new);
        self.code.insert(pc, insn.clone());
        insn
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
                Some(Op { code: *code, out: if let Some(out) = out { Some(out?) } else { None }, ins })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Insn { next: pc.wrapping_add(len as u64), ops })
    }

    /// Execute one instruction and return the address of the next.
    fn step(&mut self, insn: &Insn, budget: &mut u32) -> Result<u64, Stop> {
        let mut at = 0;
        while let Some(op) = insn.ops.get(at) {
            *budget = budget.checked_sub(1).ok_or(Stop::Budget)?;
            let taken = match op.code {
                CPUI_BRANCH => true,
                CPUI_CBRANCH => self.value(op.ins[1])? & 1 != 0,
                CPUI_BRANCHIND | CPUI_RETURN => return Ok(self.value(op.ins[0])? as u64),
                CPUI_CALL => match (op.ins[0], self.known.cookie_check) {
                    (Some(Operand { place: Place::Memory(to), .. }), Some(check)) if to == check => return Ok(to),
                    _ => return Err(Stop::Call),
                },
                CPUI_CALLIND => return Err(Stop::Call),
                _ => {
                    self.execute(op)?;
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

    fn execute(&mut self, op: &Op) -> Result<(), Stop> {
        let [a, b, _] = op.ins;
        match op.code {
            CPUI_STORE => {
                let (addr, from) = (self.value(a)? as u64, b.ok_or(Stop::Unmodelled)?);
                return self.copy(from, Operand { place: Place::Memory(addr), size: from.size });
            }
            CPUI_LOAD => {
                let (addr, out) = (self.value(a)? as u64, op.out.ok_or(Stop::Unmodelled)?);
                return self.copy(Operand { place: Place::Memory(addr), size: out.size }, out);
            }
            CPUI_COPY => {
                let (from, to) = (a.ok_or(Stop::Unmodelled)?, op.out.ok_or(Stop::Unmodelled)?);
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
    fn store(&mut self, to: Operand, value: u128) -> Result<(), Stop> {
        match to.place {
            Place::Register(at) if to.size <= WIDE => {
                let slot: &mut [u8; WIDE] =
                    self.registers.get_mut(at..at + WIDE).and_then(|slot| slot.try_into().ok()).ok_or(Stop::Unmodelled)?;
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
            Place::Register(at) => into.copy_from_slice(self.registers.get(at..at + into.len()).ok_or(Stop::Unmodelled)?),
            Place::Memory(addr) => match self.memory.get(addr, into.len()) {
                Some(bytes) => into.copy_from_slice(bytes),
                None if self.image.fill_span(into, addr) != 0 => return Err(Stop::Fault),
                None if self.known.cookie == Some(addr) => {}
                None if self.known.variables.iter().any(|&(lo, hi)| (lo..hi).contains(&addr)) => {
                    self.readers.borrow_mut().insert(self.at);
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

    /// The register named `name`, as a value the routine is entered with or leaves.
    pub(super) fn register(&mut self, name: &str) -> Option<&mut [u8]> {
        let storage = self.translate.get_register_data(name).ok()?;
        let at = storage.offset as usize;
        self.registers.get_mut(at..at + storage.size as usize)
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

fn mask(size: usize) -> u128 {
    if size >= 16 { u128::MAX } else { (1 << (8 * size)) - 1 }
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
    let (sx, sy) = (sign_extend(x, sizes.0), sign_extend(y, sizes.1));
    let shift = u32::try_from(y).unwrap_or(u32::MAX);
    let bits = 8 * sizes.0 as u32;
    let sum = || sign_extend(x.wrapping_add(y) & mask(sizes.0), sizes.0);
    let difference = || sign_extend(x.wrapping_sub(y) & mask(sizes.0), sizes.0);
    let value = match code {
        CPUI_INT_EQUAL => u128::from(x == y),
        CPUI_INT_NOTEQUAL => u128::from(x != y),
        CPUI_INT_SLESS => u128::from(sx < sy),
        CPUI_INT_SLESSEQUAL => u128::from(sx <= sy),
        CPUI_INT_LESS => u128::from(x < y),
        CPUI_INT_LESSEQUAL => u128::from(x <= y),
        CPUI_INT_ZEXT => x,
        CPUI_INT_SEXT => sx as u128,
        CPUI_INT_ADD => x.wrapping_add(y),
        CPUI_INT_SUB => x.wrapping_sub(y),
        CPUI_INT_CARRY => u128::from(x > mask(sizes.0) - y),
        CPUI_INT_SCARRY => u128::from((sx < 0) == (sy < 0) && (sum() < 0) != (sx < 0)),
        CPUI_INT_SBORROW => u128::from((sx < 0) != (sy < 0) && (difference() < 0) != (sx < 0)),
        CPUI_INT_2COMP => x.wrapping_neg(),
        CPUI_INT_NEGATE => !x,
        CPUI_INT_XOR => x ^ y,
        CPUI_INT_AND => x & y,
        CPUI_INT_OR => x | y,
        CPUI_INT_LEFT => if shift < bits { x << shift } else { 0 },
        CPUI_INT_RIGHT => if shift < bits { x >> shift } else { 0 },
        CPUI_INT_SRIGHT => (sx >> shift.min(127)) as u128,
        CPUI_INT_MULT => x.wrapping_mul(y),
        CPUI_INT_DIV => x.checked_div(y)?,
        CPUI_INT_REM => x.checked_rem(y)?,
        CPUI_INT_SDIV => sx.checked_div(sy)? as u128,
        CPUI_INT_SREM => sx.checked_rem(sy)? as u128,
        CPUI_BOOL_NEGATE => (x & 1) ^ 1,
        CPUI_BOOL_XOR => (x ^ y) & 1,
        CPUI_BOOL_AND => x & y & 1,
        CPUI_BOOL_OR => (x | y) & 1,
        CPUI_PIECE if sizes.0 + sizes.1 <= WIDE => (x << (8 * sizes.1)) | y,
        CPUI_SUBPIECE => if shift < WIDE as u32 { x >> (8 * shift) } else { 0 },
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
    fn memory_is_its_blocks_and_nothing_around_them() {
        let mut memory = Memory { blocks: vec![(0x10, vec![1, 2, 3]), (0x20, vec![4])] };
        assert_eq!(memory.get(0x11, 2), Some(&[2, 3][..]));
        assert_eq!(memory.get(0x11, 3), None);
        assert_eq!(memory.get(0xf, 1), None);
        assert_eq!(memory.get_mut(0x20, 1), Some(&mut [4][..]));
    }
}
