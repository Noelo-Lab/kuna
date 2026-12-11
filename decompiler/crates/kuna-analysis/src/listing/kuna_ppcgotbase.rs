//! (kuna) `ppcgotbase` — resolve the GOT pointer a PPC32 function derives from
//! its own address, so a load or store through it is a reference to the slot.
//!
//! # The gap
//!
//! [`super::xrefs`] reads a reference out of one instruction's p-code, and
//! [`super::kuna_regcarry`] carries a constant for a few instructions along a
//! run nothing joins. Position-independent PPC32 code reaches every global
//! through a pointer it computes once and keeps for the whole function:
//!
//! ```text
//! 0x348  bcl  20,31,0x34c        ; LR = 0x34c, the next instruction
//! 0x354  mflr r30
//! 0x358  addis r30,r30,0x2
//! 0x35c  addi r30,r30,0x7c00     ; r30 = 0x27f4c, .got2 + 0x8000
//! 0x360  lwz  r9,-0x8000(r30)    ; reads the slot at 0x1ff4c
//! ```
//!
//! The slot's address is in no instruction, the base outlives any hop bound and
//! crosses every branch of the body, and under `-fPIC` it is a different value
//! in each translation unit (`.got2` plus 0x8000), so no module-wide symbol
//! states it the way `_GLOBAL_OFFSET_TABLE_` states i386's
//! ([`super::kuna_picbase`]). Every slot such a function read was referenced by
//! nothing.
//!
//! # The rule
//!
//! A value starts at an instruction that exists to put a code address in LR:
//! `bcl 20,31,$+4` (or `bl $+4`), lifted as a copy of the fall-through and a
//! branch to it, and `bl _GLOBAL_OFFSET_TABLE_@local-4`, a call to the `blrl`
//! the linker keeps in the word before the GOT, which returns with the GOT's
//! address in LR (the `-fpic` form of older GCC and of `-mbss-plt`). From there
//! a value is followed through whole-register copies (`mflr r30`, and `mr`, which
//! is `or` of a register with itself), the addition of constants (GCC's `addis`/`addi`), and the addition of a read-only word
//! that a load relative to such a value reads (Clang's `lwz r3,-24(r30); add
//! r30,r3,r30`, and GCC's `-fPIC -mbss-plt` form). A `LOAD` or `STORE` whose
//! address is a register holding such a value, plus a constant, is a
//! [`XrefKind::Read`] or [`XrefKind::Write`] of the address when it is mapped.
//!
//! A register holds a value at an instruction only if every path into the
//! instruction leaves the same value there, and every function entry holds
//! none. A write of the register ends it on that path alone, so one return
//! block's `lwz r30,8(r1)` does not end it for the next; a call ends it in a
//! register the convention does not preserve; a function that tests an argument
//! before its prologue still has its base where the prologue dominates; and a
//! path that skips the idiom brings nothing to the join. An instruction whose
//! own p-code branches (`isel`) leaves nothing known in what it writes. Nothing
//! is assumed for a register the code does not derive.
//!
//! A value is followed, and an access filed, only in a register calls preserve
//! other than the stack pointer, which is where compilers keep the pointer
//! (r30): `mflr r12; addis r30,r12,..` is not followed. The one use of any
//! other register is the word added to such a value.
//!
//! Only the access is filed. The word a slot holds is the loader's to write, so
//! nothing is said about what the loaded pointer points at, and a derived value
//! left in a register is not filed as an address taken: the `addis` that starts
//! a large GOT offset would name a page nothing uses.
//!
//! # How it is computed
//!
//! The walk is breadth-first, decodes an instruction before it has seen every
//! edge into it, and decodes each instruction once, in whichever function's
//! walk reaches it first, so nothing can be decided per instruction or per
//! body. [`GotBase::step`] keeps, for every instruction of the image, which
//! general registers it writes and its successors, and, for an instruction that
//! reads a register the walk has already seen hold a derived value, what it
//! leaves in each register in terms of the registers it started with and its
//! accesses as register plus displacement; no p-code is kept. A register is
//! followed from the first time the walk sees one derived into it, which in any
//! one function is before the walk reaches a use; an access the walk decoded
//! earlier, through another function's jump into the code, is not filed. When
//! the walk is over and the function entries are known,
//! [`GotBase::finish`] runs one forward analysis over that record, meeting at
//! joins; an image with no idiom skips it.
//!
//! The walk follows a call that never returns into whatever comes next, and a
//! value would follow it into the next function, which reads through its own
//! callers' register. Two things stop that. Every function's entry starts with
//! nothing. And a value passes a call only inside the extent a symbol states
//! for its function, which no edge carries it out of: code with no symbol that
//! follows such a call gets none. A function no symbol sizes, as a stripped
//! image's unexported ones, has no stated end, and the walk runs on past
//! whatever ends it: a call that does not return, a `trap` or an exit `sc`
//! (lifted as operations p-code does not define), a conditional branch that is
//! always taken. There a value is believed only up to the first call,
//! conditional branch or undefined operation, which is as far as running the
//! idiom proves the code runs.
//!
//! A cold part split out under its own symbol runs with its parent's registers
//! but starts with nothing like any entry: its reads are not filed, nor are
//! those of the parent's code it jumps back into.
//!
//! An image whose read-only words hold neither idiom and whose GOT holds no
//! `blrl` cannot derive a value, and [`applies`] says so before the walk, which
//! then records nothing. Neither does the e500 language variant, whose general
//! registers are eight bytes wide: [`Machine::new`] makes none unless r30 is the
//! word [`cells`] takes it for.

use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use smallvec::SmallVec;

use super::kuna_picpool::GotImage;
use super::kuna_poolref::PoolImage;
use super::xrefs::{in_range, FullOp, XrefKind};

/// The width of a PPC32 general register and of an address.
const WORD: u32 = 4;

const MASK: u64 = 0xffff_ffff;

/// `blrl`, the word before the GOT that `bl _GLOBAL_OFFSET_TABLE_@local-4` calls.
const BLRL: u64 = 0x4e80_0021;

/// `bcl 20,31,$+4` and `bl $+4`.
const LINKS_TO_NEXT: [u64; 2] = [0x429f_0005, 0x4800_0005];

/// Can this image's code derive a value at all?
pub(super) fn applies(pool: &PoolImage, got: Option<&GotImage>) -> bool {
    got.is_some_and(|g| g.words().any(|w| w == BLRL)) || pool.words().any(|w| LINKS_TO_NEXT.contains(&w))
}

/// The address ranges the image's sized function symbols state, dynamic ones
/// included.
pub(super) fn function_extents(file: &object::File) -> Vec<(u32, u32)> {
    use object::{Object, ObjectSymbol, SymbolKind};
    file.symbols()
        .chain(file.dynamic_symbols())
        .filter(|s| s.kind() == SymbolKind::Text && s.size() > 0)
        .filter_map(|s| Some((u32::try_from(s.address()).ok()?, u32::try_from(s.address() + s.size()).ok()?)))
        .collect()
}

/// How many values may be held at one instruction: the base, LR on the way to
/// it, and the displacement words in flight.
const MAX_FACTS: usize = 6;

/// The fixed facts the rule needs from the program.
pub(super) struct Machine<'a> {
    register: Rc<AddrSpace>,
    data_index: Option<u64>,
    preserved: &'a [(u64, u64)],
    pool: &'a PoolImage<'a>,
    got: Option<&'a GotImage<'a>>,
    mapped: &'a [(u64, u64)],
    /// The extents function symbols state, sorted, overlapping ones as one.
    extents: Vec<(u32, u32)>,
}

impl<'a> Machine<'a> {
    pub(super) fn new(
        register: Option<Rc<AddrSpace>>,
        r30: Option<VarnodeData>,
        data_space: Option<&Rc<AddrSpace>>,
        preserved: &'a [(u64, u64)],
        pool: &'a PoolImage<'a>,
        got: Option<&'a GotImage<'a>>,
        mapped: &'a [(u64, u64)],
        mut extents: Vec<(u32, u32)>,
    ) -> Option<Self> {
        extents.sort_unstable();
        extents.dedup_by(|next, kept| {
            let overlaps = next.0 < kept.1;
            kept.1 = if overlaps { kept.1.max(next.1) } else { kept.1 };
            overlaps
        });
        r30.filter(|r| r.offset == 30 * u64::from(WORD) && r.size == WORD)?;
        Some(Machine {
            register: register?,
            data_index: data_space.and_then(|d| u64::try_from(d.get_index()).ok()),
            preserved,
            pool,
            got,
            mapped,
            extents,
        })
    }

    fn in_register_space(&self, vn: &VarnodeData) -> bool {
        vn.space.as_ref().is_some_and(|s| Rc::ptr_eq(s, &self.register))
    }

    fn through_image(&self, op: &FullOp) -> bool {
        op.ins.first().zip(self.data_index).is_some_and(|(vn, idx)| vn.offset == idx)
    }

    fn preserves(&self, reg: u32) -> bool {
        let reg = u64::from(reg);
        self.preserved.iter().any(|&(lo, hi)| reg >= lo && reg + u64::from(WORD) <= hi)
    }

    /// The stated extent of the function holding `vma`.
    fn extent(&self, vma: u32) -> Option<(u32, u32)> {
        let i = self.extents.partition_point(|e| e.0 <= vma).checked_sub(1)?;
        Some(self.extents[i]).filter(|e| vma < e.1)
    }

    /// The address a call to `target` returns with in LR, when `target` is the
    /// `blrl` in the word before the GOT.
    fn got_thunk(&self, target: u64) -> Option<u64> {
        (self.got?.word_at(target)? == BLRL).then_some(target.wrapping_add(4) & MASK)
    }
}

fn is_constant(vn: &VarnodeData) -> bool {
    vn.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT)
}

fn is_temporary(vn: &VarnodeData) -> bool {
    vn.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL)
}

/// The registers a value is followed in: the word-sized cells of the first 128
/// bytes of the register space, r0 to r31, one bit each.
fn cells(off: u64, size: u32) -> u32 {
    if off >= 128 || size == 0 {
        return 0;
    }
    let (lo, hi) = (off / 4, (off + u64::from(size) - 1).min(127) / 4);
    (u32::MAX >> (31 - hi)) & (u32::MAX << lo)
}

/// r1, the stack pointer: preserved by calls, and never a GOT pointer.
const SP: u32 = 4;

/// The cell of a whole general register.
fn cell(reg: u32) -> u32 {
    if reg % WORD == 0 { cells(u64::from(reg), WORD) } else { 0 }
}

/// A value inside one instruction, in terms of the registers it started with.
#[derive(Clone, Copy, PartialEq)]
enum Sym {
    Unknown,
    Const(u32),
    /// A register plus a constant.
    Based(u32, u32),
    /// Two registers added.
    Sum(u32, u32),
    /// The word at a register plus a constant.
    Word(u32, u32),
}

/// What an instruction leaves in a register it writes.
#[derive(Clone, Copy)]
enum Def {
    Unknown,
    /// A code address an idiom put in LR.
    Idiom(u32),
    Based(u32, u32),
    Sum(u32, u32),
    Word(u32, u32),
}

/// One instruction of the record.
struct Node {
    vma: u32,
    /// The general registers it writes, as [`cells`].
    written: u32,
    calls: bool,
    /// It branches on a condition or holds an operation p-code does not
    /// define (`trap`, `sc`): what the walk decodes after it need not run.
    doubtful: bool,
    idiom: bool,
    /// Where its `defs`, `accs` and `succ` start, and how many of each.
    at: [u32; 3],
    len: [u8; 3],
}

impl Node {
    fn range(&self, which: usize) -> std::ops::Range<usize> {
        let at = self.at[which] as usize;
        at..at + usize::from(self.len[which])
    }
}

const DEFS: usize = 0;
const ACCS: usize = 1;
const SUCC: usize = 2;

/// A value a register holds: derived from an idiom, or a displacement word
/// read relative to one.
#[derive(Clone, Copy, PartialEq)]
struct Fact {
    reg: u32,
    value: u32,
    derived: bool,
}

type Facts = SmallVec<[Fact; 2]>;

/// Every instruction of the image, in the order the walk decoded them.
#[derive(Default)]
pub(super) struct GotBase {
    nodes: Vec<Node>,
    defs: Vec<(u32, Def)>,
    accs: Vec<(u32, u32, XrefKind)>,
    succ: Vec<u32>,
    cases: Vec<(u32, u32)>,
    idioms: usize,
    /// The registers calls preserve that the walk has seen hold a derived
    /// value, as [`cells`]: only an instruction that reads one is looked at
    /// closely.
    hot: u32,
    /// The link register, and how far the walk had got when an idiom first
    /// named it.
    lr: Option<(u32, u32)>,
}

/// The values written so far inside one instruction: registers and temporaries.
#[derive(Default)]
struct Env(SmallVec<[(bool, u64, u32, Sym); 6]>);

impl Env {
    fn read(&self, m: &Machine, vn: &VarnodeData) -> Sym {
        if is_constant(vn) {
            return Sym::Const(vn.offset as u32);
        }
        let reg = m.in_register_space(vn);
        if !reg && !is_temporary(vn) {
            return Sym::Unknown;
        }
        let span = |off: u64, size: u32| off < vn.offset.saturating_add(u64::from(vn.size)) && vn.offset < off.saturating_add(u64::from(size));
        match self.0.iter().find(|e| e.0 == reg && span(e.1, e.2)) {
            Some(&(_, off, size, sym)) if off == vn.offset && size == vn.size => sym,
            Some(_) => Sym::Unknown,
            None if reg && vn.size == WORD => u32::try_from(vn.offset).map_or(Sym::Unknown, |r| Sym::Based(r, 0)),
            None => Sym::Unknown,
        }
    }

    fn write(&mut self, m: &Machine, out: &VarnodeData, sym: Sym) {
        let reg = m.in_register_space(out);
        if !reg && !is_temporary(out) {
            return;
        }
        let span = |off: u64, size: u32| off < out.offset.saturating_add(u64::from(out.size)) && out.offset < off.saturating_add(u64::from(size));
        self.0.retain(|e| e.0 != reg || !span(e.1, e.2));
        self.0.push((reg, out.offset, out.size, if out.size == WORD { sym } else { Sym::Unknown }));
    }
}

fn fold(env: &Env, m: &Machine, op: &FullOp) -> Sym {
    let arg = |i: usize| op.ins.get(i).map_or(Sym::Unknown, |vn| env.read(m, vn));
    match op.opcode {
        OpCode::CPUI_COPY => arg(0),
        OpCode::CPUI_INT_OR if op.ins.len() == 2 && op.ins[0] == op.ins[1] => arg(0),
        OpCode::CPUI_INT_ADD => match (arg(0), arg(1)) {
            (Sym::Const(a), Sym::Const(b)) => Sym::Const(a.wrapping_add(b)),
            (Sym::Based(r, c), Sym::Const(k)) | (Sym::Const(k), Sym::Based(r, c)) => Sym::Based(r, c.wrapping_add(k)),
            (Sym::Based(a, 0), Sym::Based(b, 0)) => Sym::Sum(a, b),
            _ => Sym::Unknown,
        },
        OpCode::CPUI_INT_SUB => match (arg(0), arg(1)) {
            (Sym::Const(a), Sym::Const(b)) => Sym::Const(a.wrapping_sub(b)),
            (Sym::Based(r, c), Sym::Const(k)) => Sym::Based(r, c.wrapping_sub(k)),
            _ => Sym::Unknown,
        },
        OpCode::CPUI_INT_LEFT => match (arg(0), arg(1)) {
            (Sym::Const(a), Sym::Const(b)) => Sym::Const(a.checked_shl(b).unwrap_or(0)),
            _ => Sym::Unknown,
        },
        OpCode::CPUI_LOAD if m.through_image(op) => match arg(1) {
            Sym::Based(r, c) => Sym::Word(r, c),
            _ => Sym::Unknown,
        },
        _ => Sym::Unknown,
    }
}

impl GotBase {
    /// Forget everything: the walk is starting over.
    pub(super) fn reset(&mut self) {
        *self = GotBase::default();
    }

    /// Record one decoded instruction, in whatever order the walk reaches it:
    /// `fall` is where it falls through to, `branches` where else it goes.
    pub(super) fn step(&mut self, m: &Machine, vma: u64, len: u32, fall: Option<u64>, branches: &[u64], ops: &[FullOp]) {
        let next = vma.wrapping_add(u64::from(len));
        let (d0, a0, s0) = (self.defs.len(), self.accs.len(), self.succ.len());
        let lr = self.lr.map(|(reg, _)| u64::from(reg));
        let (mut calls, mut doubtful, mut conditional, mut reads, mut written, mut links) = (false, false, false, false, 0u32, false);
        let mut idiom = None;
        for op in ops {
            let target = op.ins.first().filter(|vn| !is_constant(vn)).map(|vn| vn.offset);
            match op.opcode {
                OpCode::CPUI_CALL => match target.and_then(|t| m.got_thunk(t)) {
                    Some(to) => idiom = Some(to),
                    None => calls = true,
                },
                OpCode::CPUI_CALLIND => calls = true,
                OpCode::CPUI_CALLOTHER => doubtful = true,
                OpCode::CPUI_BRANCH if target == Some(next) && ops.len() == 2 => idiom = Some(next & MASK),
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                    conditional = true;
                    doubtful |= op.opcode == OpCode::CPUI_CBRANCH && target.is_some();
                }
                _ => {}
            }
            for vn in op.ins.iter().filter(|vn| m.in_register_space(vn)) {
                reads |= cells(vn.offset, vn.size) & self.hot != 0 || Some(vn.offset) == lr;
            }
            if let Some(out) = op.out.as_ref().filter(|o| m.in_register_space(o)) {
                written |= cells(out.offset, out.size);
                links |= lr.is_some_and(|lr| out.offset < lr + u64::from(WORD) && lr < out.offset + u64::from(out.size));
            }
        }
        if reads || idiom.is_some() {
            self.closely(m, next, idiom, conditional, ops);
        } else if let (true, Some((reg, _))) = (links, self.lr) {
            self.defs.push((reg, Def::Unknown));
        }
        let mut edge = |to: u64| {
            if !self.succ[s0..].contains(&(to as u32)) {
                self.succ.push(to as u32);
            }
        };
        fall.into_iter().chain(branches.iter().copied()).for_each(&mut edge);
        if idiom.is_some() {
            edge(next);
        }
        let len = |start: usize, end: usize| (end - start).min(255) as u8;
        self.nodes.push(Node {
            vma: vma as u32,
            written,
            calls,
            doubtful,
            idiom: idiom.is_some(),
            at: [d0 as u32, a0 as u32, s0 as u32],
            len: [len(d0, self.defs.len()), len(a0, self.accs.len()), len(s0, self.succ.len())],
        });
    }

    /// Record what an instruction that reads a followed register, or is an
    /// idiom, leaves in the registers it writes and reaches through one.
    fn closely(&mut self, m: &Machine, next: u64, idiom: Option<u64>, conditional: bool, ops: &[FullOp]) {
        let mut env = Env::default();
        let mut branched = false;
        for op in ops {
            branched |= conditional && matches!(op.opcode, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH);
            if matches!(op.opcode, OpCode::CPUI_LOAD | OpCode::CPUI_STORE) && m.through_image(op) && !branched {
                if let Some(Sym::Based(reg, d)) = op.ins.get(1).map(|vn| env.read(m, vn)) {
                    if self.follows(reg) {
                        self.accs.push((reg, d, if op.opcode == OpCode::CPUI_LOAD { XrefKind::Read } else { XrefKind::Write }));
                    }
                }
            }
            if let Some(out) = &op.out {
                let sym = if branched { Sym::Unknown } else { fold(&env, m, op) };
                env.write(m, out, sym);
            }
        }
        for &(_, off, _, sym) in env.0.iter().filter(|e| e.0 && e.2 == WORD) {
            let Ok(reg) = u32::try_from(off) else { continue };
            let def = match sym {
                _ if conditional => Def::Unknown,
                Sym::Const(c) if u64::from(c) == next & MASK => match idiom {
                    Some(to) if cell(reg) == 0 && self.lr.is_none_or(|(lr, _)| lr == reg) => {
                        self.lr.get_or_insert((reg, self.nodes.len() as u32));
                        self.idioms += 1;
                        Def::Idiom(to as u32)
                    }
                    _ => Def::Unknown,
                },
                Sym::Based(r, c) if cell(reg) != 0 => Def::Based(r, c),
                Sym::Sum(a, b) if cell(reg) != 0 => Def::Sum(a, b),
                Sym::Word(r, c) if cell(reg) != 0 => Def::Word(r, c),
                _ => Def::Unknown,
            };
            if matches!(def, Def::Based(..) | Def::Sum(..)) && m.preserves(reg) && reg != SP {
                self.hot |= cell(reg);
            }
            if !matches!(def, Def::Unknown) || self.lr.is_some_and(|(lr, _)| lr == reg) {
                self.defs.push((reg, def));
            }
        }
    }

    /// Is `reg` one a derived value has been seen in?
    fn follows(&self, reg: u32) -> bool {
        cell(reg) & self.hot != 0 || self.lr.is_some_and(|(lr, _)| lr == reg)
    }

    /// The targets of a dispatch the walk resolved after decoding it.
    pub(super) fn cases(&mut self, vma: u64, targets: &[u64]) {
        self.cases.extend(targets.iter().map(|&to| (vma as u32, to as u32)));
    }

    /// What the instruction at `seq` leaves, given what it was handed. A value in the link
    /// register is not believed at an instruction the walk decoded before it
    /// knew which register that is: its writes were not being recorded.
    fn transfer(&self, m: &Machine, seq: u32, ins: &Facts) -> Facts {
        let node = &self.nodes[seq as usize];
        let defs = &self.defs[node.range(DEFS)];
        let held = |reg: u32| ins.iter().find(|f| f.reg == reg).copied();
        let since = self.lr.map_or(0, |(_, seq)| seq);
        let kept = |f: &Fact| match cell(f.reg) {
            0 => seq >= since && !defs.iter().any(|d| d.0 == f.reg),
            bit => node.written & bit == 0,
        };
        let mut out: Facts = ins.iter().copied().filter(kept).collect();
        for &(reg, def) in defs {
            let made = match def {
                Def::Unknown => None,
                Def::Idiom(value) => Some(Fact { reg, value, derived: true }),
                Def::Based(r, c) => held(r).map(|f| Fact { reg, value: f.value.wrapping_add(c), ..f }),
                Def::Sum(a, b) => match (held(a), held(b)) {
                    (Some(x), Some(y)) if x.derived != y.derived => Some(Fact { reg, value: x.value.wrapping_add(y.value), derived: true }),
                    _ => None,
                },
                Def::Word(r, c) => held(r).filter(|f| f.derived).and_then(|f| {
                    let word = m.pool.word32_at(u64::from(f.value.wrapping_add(c)))?;
                    Some(Fact { reg, value: word as u32, derived: false })
                }),
            };
            out.extend(made.filter(|_| out.len() < MAX_FACTS));
        }
        if node.calls {
            out.retain(|f| m.preserves(f.reg));
        }
        out
    }

    /// The accesses the image makes through the values its code derives, as
    /// `(instruction, address, kind)`, in address order. Every entry in `funcs`
    /// starts with nothing, so does an instruction no entry reaches, and
    /// nothing is brought by an edge out of a function's stated extent, or past
    /// a call, a conditional branch or an undefined operation in a function
    /// that states none.
    pub(super) fn finish(&self, m: &Machine, funcs: &BTreeSet<u64>) -> Vec<(u64, u64, XrefKind)> {
        if self.idioms == 0 {
            return Vec::new();
        }
        let index = Index::new(&self.nodes);
        let mut cases: Vec<(u32, u32)> = self.cases.iter().filter_map(|&(from, to)| Some((index.at(from)?, index.at(to)?))).collect();
        cases.sort_unstable();
        let mut state: Vec<Facts> = vec![Facts::new(); self.nodes.len()];
        let mut reached = vec![false; self.nodes.len()];
        let mut work: VecDeque<u32> = VecDeque::new();
        for i in funcs.iter().filter_map(|&f| u32::try_from(f).ok().and_then(|f| index.at(f))) {
            reached[i as usize] = true;
            work.push_back(i);
        }
        let mut rest = 0..self.nodes.len() as u32;
        let mut extent = None;
        while let Some(i) = work.pop_front().or_else(|| {
            let i = rest.find(|&i| !reached[i as usize])?;
            reached[i as usize] = true;
            Some(i)
        }) {
            let node = &self.nodes[i as usize];
            let ins = &state[i as usize];
            let out = if ins.is_empty() && !node.idiom { Facts::new() } else { self.transfer(m, i, ins) };
            if !out.is_empty() && extent.is_none_or(|(lo, hi)| node.vma < lo || node.vma >= hi) {
                extent = m.extent(node.vma);
            }
            let direct = self.succ[node.range(SUCC)].iter().filter_map(|&to| index.at(to));
            let first = cases.partition_point(|c| c.0 < i);
            let switched = cases[first..].iter().take_while(|c| c.0 == i).map(|c| c.1);
            for s in direct.chain(switched) {
                let to = self.nodes[s as usize].vma;
                let leaves = !out.is_empty()
                    && match extent.filter(|&(lo, hi)| node.vma >= lo && node.vma < hi) {
                        Some((lo, hi)) => to < lo || to >= hi,
                        None => node.calls || node.doubtful,
                    };
                let held = &mut state[s as usize];
                if !std::mem::replace(&mut reached[s as usize], true) {
                    if !leaves {
                        held.clone_from(&out);
                    }
                } else if held.is_empty() || (!leaves && held.iter().all(|f| out.contains(f))) {
                    continue;
                } else if leaves {
                    held.clear();
                } else {
                    held.retain(|f| out.contains(f));
                }
                work.push_back(s);
            }
        }
        let mut refs = Vec::new();
        for (node, ins) in self.nodes.iter().zip(&state) {
            for &(reg, d, kind) in &self.accs[node.range(ACCS)] {
                if let Some(f) = ins.iter().find(|f| f.reg == reg && f.derived) {
                    let to = u64::from(f.value.wrapping_add(d));
                    if in_range(m.mapped, to) {
                        refs.push((u64::from(node.vma), to, kind));
                    }
                }
            }
        }
        refs.sort_unstable_by_key(|r| (r.0, r.1));
        refs.dedup();
        refs
    }
}

/// Where each recorded instruction is, by address: a table of the words in
/// the span the instructions cover, or a sorted list when they lie too far
/// apart for one or not all a whole number of words apart.
enum Index {
    Dense(u32, Vec<u32>),
    Sparse(Vec<(u32, u32)>),
}

impl Index {
    fn new(nodes: &[Node]) -> Self {
        let lo = nodes.iter().map(|n| n.vma).min().unwrap_or(0);
        let hi = nodes.iter().map(|n| n.vma).max().unwrap_or(0);
        let slots = ((hi - lo) / WORD) as usize + 1;
        if slots <= nodes.len().saturating_mul(16) + 4096 && nodes.iter().all(|n| (n.vma - lo) % WORD == 0) {
            let mut table = vec![u32::MAX; slots];
            for (i, n) in nodes.iter().enumerate() {
                table[((n.vma - lo) / WORD) as usize] = i as u32;
            }
            return Index::Dense(lo, table);
        }
        let mut sorted: Vec<(u32, u32)> = nodes.iter().enumerate().map(|(i, n)| (n.vma, i as u32)).collect();
        sorted.sort_unstable();
        Index::Sparse(sorted)
    }

    fn at(&self, vma: u32) -> Option<u32> {
        match self {
            Index::Dense(lo, table) => {
                let at = vma.checked_sub(*lo).filter(|d| d % WORD == 0)? / WORD;
                table.get(at as usize).copied().filter(|&i| i != u32::MAX)
            }
            Index::Sparse(sorted) => sorted.binary_search_by_key(&vma, |e| e.0).ok().map(|i| sorted[i].1),
        }
    }
}

#[cfg(test)]
#[path = "kuna_ppcgotbase_tests.rs"]
mod tests;
