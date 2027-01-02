//! (kuna) `ppc64toc` — the references a PowerPC64 function forms through its
//! TOC pointer.
//!
//! # The gap
//!
//! [`super::xrefs`] reads a reference out of one instruction's p-code. 64-bit
//! PowerPC code reaches every global through `r2`, which the ABI keeps at the
//! module's TOC base:
//!
//! ```text
//! ld    r9,-32760(r2)        ; small model: the word at TOC - 32760
//! addis r9,r2,1              ; medium model: the high half,
//! ld    r9,-28672(r9)        ;   then the word
//! addis r9,r2,-2
//! addi  r9,r9,1234           ; or the address of a local datum
//! ```
//!
//! The address is in no instruction, so the word a function read, the datum
//! whose address it took and the slot of every import were referenced by
//! nothing.
//!
//! # The rule
//!
//! The image must have one TOC base: `.got` plus 0x8000, as both GNU ld and
//! LLD place it, declined when the linker marked the image multi-TOC or an
//! ELFv1 function descriptor states another base ([`detect`]). Each
//! instruction is summarized as it is walked: the accesses it makes at a
//! register plus a constant, the registers it writes, and what it does to
//! `r2` ([`summarize`]). A function's body is read when it is complete
//! ([`Pending::body`]): its accesses through `r2` are references where the
//! register holds the TOC base. The writes that leave it there are
//!
//!  * the ELFv2 global entry, `addis r2,r12,ha; addi r2,r2,lo`, when the
//!    address of the pair plus the two constants is the TOC base, or the
//!    `lis r2,hi; addi r2,r2,lo` the linker makes of it in an executable at a
//!    fixed address, when the two constants are; and
//!  * the reload after a call from the slot the image's ABI reserves for the
//!    caller's TOC pointer, `ld r2,24(r1)` (ELFv2) or `ld r2,40(r1)` (ELFv1).
//!
//! An entry pair is believed wherever the body has it, since a walk can run
//! past a call that does not return into the next function. A large-model
//! entry (`ld r2,-8(r12); add r2,r2,r12`) is not read.
//!
//! One other use of `r2` is followed ([`Away`]): another value written to
//! it, the callee's TOC pointer, for the call or jump through a register that
//! the straight run reaches (a call through an ELFv1 function descriptor, a
//! linker stub), and the reload that follows such a call, whether or not `r2`
//! was written before it. Nothing through `r2` is filed from the write or
//! the call to the reload.
//!
//! Everything else is `r2` used in a way this rule does not model, and the
//! body that does it is refused: it files nothing. That is a write of `r2`
//! whose run branches, returns, is joined or makes a direct call before its
//! indirect one, or does so after the call and before the reload; a store,
//! or a write of `r1`, while `r2` is away, since the save slot may no longer
//! hold the base; a store into the save slot of anything but `r2`; and an
//! entry pair whose second half something else lands on. A call through a
//! register that `r2` was not written for and no reload follows (glibc calls
//! the vDSO so) refuses nothing: the rest of its run files nothing. `r2`
//! is not known where such a body goes next, so a body it branches or runs
//! into is refused too, and so on from there ([`Pending::finish`]). A call is
//! not followed that way: the ABI has a callee return with the caller's `r2`
//! or the linker put the reload after the call, and a hand-written callee
//! that returns with another is not seen. Nor is a store to the save slot
//! through anything but `r1` plus its offset while `r2` is at the base.
//!
//! In an ELFv2 image that is not enough: Power10's pc-relative code has no TOC
//! pointer and allocates `r2` like any other register, so a row is also held
//! back unless the code states the base where it is formed ([`Reach`]).
//!
//! A high half (`addis rX,r2,ha`) is not an address and files nothing. It is
//! carried in `rX` along the straight run that follows, to the accesses and
//! the `addi` through `rX`, until `rX` is written, the run calls or stops
//! falling through, or a branch of the function joins it. A conditional branch
//! or return leaves it on the fall-through. A copy of `r2` (`mr rX,r2`, or the
//! `addis rX,r2,0` a linker left unoptimized) is carried the same way.
//!
//! A body is read when its walk drains, but its rows wait for the whole walk
//! ([`Pending`]): each instruction is decoded once, by whichever function's
//! walk reaches it first, so what another body does to this one is known only
//! at the end. A row through a carried value is dropped when any branch, call
//! or switch case of the walk, or any function entry, lands between the
//! instruction that formed the value and the access, and a body is refused
//! when one lands inside a stretch `r2` was away on.
//!
//! Only the access is filed: a load of a TOC word is a [`XrefKind::Read`] of
//! the word. A checked switch can use a sealed word as its table base
//! ([`super::kuna_ppc64switch`]). It files jumps, not a second data row.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use smallvec::SmallVec;

use super::kuna_tocreach::{Reach, Walked};
use super::xrefs::{in_range, FullOp, XrefKind};

/// The module's TOC pointer: its register and the value the ABI keeps there.
pub(super) struct Toc {
    register: Rc<AddrSpace>,
    /// Offsets of `r2`, `r1` and `r12` in the register space.
    r2: u64,
    r1: u64,
    r12: u64,
    /// The offset from `r1` of the slot the image's ABI saves `r2` in.
    save: u64,
    pub(super) value: u64,
    /// ELFv1 code entry to its descriptor addresses. Keep aliases until
    /// their relocations are checked. An unknown TOC rules out the entry.
    pub(super) descriptors: BTreeMap<u64, SmallVec<[Option<u64>; 1]>>,
}

/// The TOC pointer of a PowerPC64 ELF image with one TOC base.
pub(super) fn detect(
    file: &object::File,
    arch: &kuna_decomp::architecture::Architecture,
    translate: &dyn kuna_sleigh::translate::Translate,
) -> Option<Toc> {
    use object::Object;
    if file.architecture() != object::Architecture::PowerPc64 {
        return None;
    }
    let object::FileFlags::Elf { e_flags, .. } = file.flags() else { return None };
    let save = match e_flags & object::elf::EF_PPC64_ABI {
        2 => 24,
        1 => 40,
        _ if file.section_by_name(".opd").is_some() => 40,
        _ => 24,
    };
    let (value, stated) = crate::loader::kuna_ppc64_stubs::uniform_toc(file)?;
    let mut descriptors = BTreeMap::<_, SmallVec<_>>::new();
    for d in stated.0 {
        descriptors.entry(d.entry).or_default().push((d.toc == Some(value)).then_some(d.address));
    }
    let register = arch.manage().get_space_by_name("register").cloned()?;
    let reg = |name: &str| {
        let vn = translate.get_register_data(name).ok()?;
        (vn.size == 8 && vn.space.as_ref().is_some_and(|s| Rc::ptr_eq(s, &register))).then_some(vn.offset)
    };
    Some(Toc { r2: reg("r2")?, r1: reg("r1")?, r12: reg("r12")?, save, register, value, descriptors })
}

/// What an instruction does to `r2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Write {
    None,
    /// `r2 = c`, the first half of a global entry at a fixed address.
    Set(u64),
    /// `r2 = r12 + c`, the first half of a global entry.
    FromEntry(u64),
    /// `r2 = r2 + c`, its second half.
    Adjust(u64),
    /// `r2` reloaded from the slot the ABI saves it in.
    Reload,
    Other,
}

/// What an access does with the address it forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Read,
    Write,
    /// Left in the general register at this offset by an addition.
    Into(u64),
    /// The base register itself, copied to the register at this offset.
    Copy(u64),
}

/// How control leaves an instruction, as the walk decoded it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Flow {
    pub(super) end: u64,
    pub(super) call: bool,
    /// Does it run into the next instruction?
    pub(super) falls: bool,
    pub(super) branches: bool,
}

/// One walked instruction, as much of it as [`Pending::body`] needs.
#[derive(Debug, Clone)]
pub(super) struct Insn {
    pub(super) vma: u64,
    flow: Flow,
    /// The accesses at a general register plus a constant: `(register, constant, use)`.
    uses: SmallVec<[(u64, u64, Use); 2]>,
    /// The general registers written, by offset.
    writes: SmallVec<[u64; 2]>,
    toc: Write,
    /// Where its direct branches and calls go.
    targets: SmallVec<[u64; 1]>,
    /// Does it call or jump through a register (`bctrl`, `bctr`)?
    indirect: bool,
    /// Does it store anything anywhere?
    stores: bool,
    /// Does it store into the slot the ABI saves `r2` in, other than `r2` itself?
    overwrites_slot: bool,
}

/// A value inside one instruction: a constant, or a general register as it
/// entered the instruction plus a constant, and whether an addition made it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Val {
    Const(u64),
    Based(u64, u64, bool),
}

type Vals = SmallVec<[(VarnodeData, Option<Val>); 6]>;

impl Toc {
    fn general(&self, vn: &VarnodeData) -> Option<u64> {
        (vn.size == 8 && self.in_registers(vn)).then_some(vn.offset)
    }

    fn in_registers(&self, vn: &VarnodeData) -> bool {
        vn.space.as_ref().is_some_and(|s| Rc::ptr_eq(s, &self.register))
    }

    /// The value of `vn` at this point of the instruction, if it is one [`Val`] can say.
    fn read(&self, vals: &Vals, vn: &VarnodeData) -> Option<Val> {
        if vn.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT) {
            return Some(Val::Const(vn.offset));
        }
        if let Some((_, v)) = vals.iter().rev().find(|(known, _)| known == vn) {
            return *v;
        }
        let overlaps = |known: &VarnodeData| {
            known.space.as_ref().zip(vn.space.as_ref()).is_some_and(|(a, b)| Rc::ptr_eq(a, b))
                && known.offset < vn.offset + u64::from(vn.size)
                && vn.offset < known.offset + u64::from(known.size)
        };
        if vals.iter().any(|(known, _)| overlaps(known)) {
            return None;
        }
        self.general(vn).map(|reg| Val::Based(reg, 0, false))
    }
}

/// Summarize one instruction's p-code. `targets` is where its direct
/// branches and calls go. A register written after a branch inside the
/// instruction (`isel`) holds no one value.
pub(super) fn summarize(toc: &Toc, vma: u64, flow: Flow, targets: &[u64], ops: &[FullOp]) -> Insn {
    let mut vals = Vals::new();
    let targets = targets.iter().copied().filter(|&to| to != flow.end).collect();
    let mut insn = Insn {
        vma,
        flow,
        uses: SmallVec::new(),
        writes: SmallVec::new(),
        toc: Write::None,
        targets,
        indirect: false,
        stores: false,
        overwrites_slot: false,
    };
    // The address each written general register holds when the instruction ends.
    let mut left: SmallVec<[(u64, Option<(u64, u64, bool)>); 2]> = SmallVec::new();
    let mut branched = false;
    for op in ops {
        let a = op.ins.first().and_then(|vn| toc.read(&vals, vn));
        let b = op.ins.get(1).and_then(|vn| toc.read(&vals, vn));
        let mut reload = false;
        let out = match (op.opcode, a, b) {
            (OpCode::CPUI_COPY, a, _) => a,
            (OpCode::CPUI_INT_OR | OpCode::CPUI_INT_AND, a, _) if op.ins.first() == op.ins.get(1) => a,
            (OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR, a, Some(Val::Const(0))) => a,
            (OpCode::CPUI_INT_ADD, Some(Val::Const(x)), Some(Val::Const(y))) => Some(Val::Const(x.wrapping_add(y))),
            (OpCode::CPUI_INT_ADD, Some(Val::Based(r, x, _)), Some(Val::Const(y)))
            | (OpCode::CPUI_INT_ADD, Some(Val::Const(y)), Some(Val::Based(r, x, _))) => {
                Some(Val::Based(r, x.wrapping_add(y), true))
            }
            (OpCode::CPUI_INT_SUB, Some(Val::Const(x)), Some(Val::Const(y))) => Some(Val::Const(x.wrapping_sub(y))),
            (OpCode::CPUI_INT_SUB, Some(Val::Based(r, x, _)), Some(Val::Const(y))) => {
                Some(Val::Based(r, x.wrapping_sub(y), true))
            }
            (OpCode::CPUI_INT_LEFT, Some(Val::Const(x)), Some(Val::Const(y))) if y < 64 => Some(Val::Const(x << y)),
            (OpCode::CPUI_LOAD, _, Some(Val::Based(reg, c, _))) => {
                insn.uses.push((reg, c, Use::Read));
                reload = reg == toc.r1 && c == toc.save;
                None
            }
            (OpCode::CPUI_STORE, _, Some(Val::Based(reg, c, _))) => {
                insn.uses.push((reg, c, Use::Write));
                let size = op.ins.get(2).map_or(8, |vn| u64::from(vn.size));
                let saves = c == toc.save && op.ins.get(2).and_then(|vn| toc.read(&vals, vn)) == Some(Val::Based(toc.r2, 0, false));
                let overlaps = c.wrapping_sub(toc.save) < 8 || toc.save.wrapping_sub(c) < size;
                insn.overwrites_slot |= reg == toc.r1 && overlaps && !saves;
                None
            }
            _ => None,
        };
        insn.stores |= op.opcode == OpCode::CPUI_STORE;
        insn.indirect |= matches!(op.opcode, OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCHIND);
        branched |= matches!(op.opcode, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH);
        let Some(o) = &op.out else { continue };
        let out = out.filter(|_| !branched);
        if toc.in_registers(o) {
            if o.offset < toc.r2 + 8 && toc.r2 < o.offset + u64::from(o.size) {
                insn.toc = match (toc.general(o), out, insn.toc) {
                    (Some(_), Some(Val::Based(reg, 0, false)), unchanged) if reg == toc.r2 => unchanged,
                    (Some(_), _, Write::None) if reload && !branched => Write::Reload,
                    (Some(_), Some(Val::Const(c)), Write::None) => Write::Set(c),
                    (Some(_), Some(Val::Based(reg, c, _)), Write::None) if reg == toc.r12 => Write::FromEntry(c),
                    (Some(_), Some(Val::Based(reg, c, _)), Write::None) if reg == toc.r2 => Write::Adjust(c),
                    _ => Write::Other,
                };
            }
            // A write of part of a general register leaves the whole unknown.
            let (reg, address) = match (toc.general(o), out) {
                (Some(reg), Some(Val::Based(base, c, added))) => (reg, Some((base, c, added))),
                (Some(reg), _) => (reg, None),
                (None, _) => (o.offset & !7, None),
            };
            left.retain(|&mut (r, _)| r != reg);
            left.push((reg, address));
        }
        vals.push((o.clone(), out));
    }
    for (reg, address) in left {
        insn.writes.push(reg);
        // An update-form access leaves the address it used: one reference.
        if let Some((base, c, added)) = address.filter(|&(base, c, _)| !insn.uses.iter().any(|&(b, d, _)| (b, d) == (base, c))) {
            insn.uses.push((base, c, if added { Use::Into(reg) } else { Use::Copy(reg) }));
        }
    }
    insn
}

/// Does the instruction at `i` of `body`, which is in address order, belong
/// to an entry pair that computes the TOC base? `Some(true)` for the second
/// half of one, which leaves `r2` there, `Some(false)` for the first.
fn entry_half(toc: &Toc, body: &[Insn], i: usize) -> Option<bool> {
    let first = |at: usize| {
        let (insn, next) = (body.get(at)?, body.get(at + 1)?);
        let Write::Adjust(lo) = next.toc else { return None };
        let high = match insn.toc {
            Write::FromEntry(ha) => insn.vma.wrapping_add(ha),
            Write::Set(hi) => hi,
            _ => return None,
        };
        (next.vma == insn.vma.wrapping_add(4) && high.wrapping_add(lo) == toc.value).then_some(())
    };
    match body[i].toc {
        Write::FromEntry(_) | Write::Set(_) => first(i).map(|()| false),
        Write::Adjust(_) => i.checked_sub(1).and_then(first).map(|()| true),
        _ => None,
    }
}

/// A reference of the walk that is not yet filed.
struct Row {
    /// The body it is in, by number.
    body: u32,
    /// The instruction that formed the value the access goes through: the
    /// access itself when that is `r2`.
    formed: u64,
    vma: u64,
    to: u64,
    kind: XrefKind,
}

/// Where `r2` is in a straight run of a body.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Away {
    /// At the TOC base.
    No,
    /// Written with another value at this address, for the indirect call or
    /// jump the run has to reach.
    Loading(u64),
    /// Left to the callee of the indirect call at this address, until the
    /// reload. `loaded` says `r2` was written for the call: without that it
    /// may be the base still, and a run that never reloads it (a call into
    /// the vDSO) only files nothing more.
    Called { from: u64, loaded: bool },
}

/// The rows of every body read so far, and what the rest of the walk can say
/// against them.
#[derive(Default)]
pub(super) struct Pending {
    rows: Vec<Row>,
    /// How many bodies were read.
    bodies: u32,
    /// The straight runs of instructions of each body, `(first, last, body)`.
    runs: Vec<(u64, u64, u32)>,
    /// Every direct branch, call and switch case, and every run of one body
    /// into another's instruction, `(from, to, call)`.
    edges: Vec<(u64, u64, bool)>,
    /// The jumps read as switches.
    switches: HashSet<u64>,
    /// The second halves of the entry pairs believed.
    pairs: Vec<(u64, u32)>,
    /// The stretches `r2` was away on, `(from, to, body)`: nothing may land
    /// after `from` up to and including `to`.
    away: Vec<(u64, u64, u32)>,
    /// The bodies that use `r2` in a way the rule does not follow.
    refused: Vec<u32>,
}

impl Pending {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    /// A switch at `from` goes to `cases`.
    pub(super) fn cases(&mut self, from: u64, cases: &[u64]) {
        self.edges.extend(cases.iter().map(|&to| (from, to, false)));
        if !cases.is_empty() {
            self.switches.insert(from);
        }
    }

    /// Read a function's body: the instructions its walk decoded, in address
    /// order. `joins` is the addresses its branches go to, sorted.
    pub(super) fn body(&mut self, toc: &Toc, body: &[Insn], joins: &[u64], mapped: &[(u64, u64)]) {
        let admit = |to: u64| in_range(mapped, to);
        // The values in flight, `(register, value, half, formed)`: a high
        // half, or a copy of the base itself, and the instruction it is from.
        let mut carried: SmallVec<[(u64, u64, bool, u64); 2]> = SmallVec::new();
        let mut away = Away::No;
        // Was the save slot possibly written, or `r1` moved, since `r2` went away?
        let mut dirty = false;
        let id = self.bodies;
        self.bodies += 1;
        let mut refused = false;
        let mut next = None;
        for (i, insn) in body.iter().enumerate() {
            let mut refuse = || refused = true;
            self.edges.extend(insn.targets.iter().map(|&to| (insn.vma, to, insn.flow.call)));
            match self.runs.last_mut() {
                Some(run) if next == Some(insn.vma) => run.1 = insn.vma,
                _ => self.runs.push((insn.vma, insn.vma, id)),
            }
            let joined = next != Some(insn.vma) || joins.binary_search(&insn.vma).is_ok();
            next = insn.flow.falls.then_some(insn.flow.end);
            // Is `r2` another value now, one the reload has to bring back?
            let replaced = |away| matches!(away, Away::Loading(_) | Away::Called { loaded: true, .. });
            if joined {
                carried.clear();
                if replaced(away) {
                    refuse();
                }
                away = Away::No;
            }
            if away == Away::No {
                dirty = false;
            } else if insn.stores || insn.writes.contains(&toc.r1) {
                dirty = true;
            }
            if insn.overwrites_slot || (dirty && replaced(away)) {
                refuse();
            }
            let mut formed: SmallVec<[(u64, u64, bool, u64); 1]> = SmallVec::new();
            for &(base, c, kind) in &insn.uses {
                let (value, high, from) = if base == toc.r2 && away == Away::No {
                    (toc.value, false, insn.vma)
                } else if let Some(&(_, v, half, from)) = carried.iter().find(|&&(reg, ..)| reg == base && reg != toc.r2) {
                    (v, half, from)
                } else {
                    continue;
                };
                let to = value.wrapping_add(c);
                let mut row = |kind| {
                    if admit(to) {
                        self.rows.push(Row { body: id, formed: from, vma: insn.vma, to, kind });
                    }
                };
                match kind {
                    Use::Read => row(XrefKind::Read),
                    Use::Write => row(XrefKind::Write),
                    Use::Into(reg) | Use::Copy(reg) if reg == toc.r2 => {}
                    Use::Copy(reg) => formed.push((reg, to, high, from)),
                    // `addis rX,r2,ha`, or a second one through the first: a
                    // high half, not an address.
                    Use::Into(reg) if c != 0 && c & 0xffff == 0 => formed.push((reg, to, true, from)),
                    // The base itself (`addis rX,r2,0`).
                    Use::Into(reg) if !high && c == 0 => formed.push((reg, to, false, from)),
                    // A half whose low part is zero is complete (`addi rX,rY,0`).
                    Use::Into(reg) if c == 0 => {
                        row(XrefKind::Data);
                        formed.push((reg, to, true, from));
                    }
                    Use::Into(_) => row(XrefKind::Data),
                }
            }
            let back = |pending: &mut Self, from: u64, to: u64| pending.away.push((from, to, id));
            let half = entry_half(toc, body, i);
            // Even in a refused body, a lis overwrites the previous r2.
            if half == Some(true) { self.pairs.push((insn.vma, id)); }
            match (insn.toc, half, away) {
                (Write::None, ..) => {}
                (_, Some(_), Away::Loading(_)) | (Write::Reload, _, Away::Loading(_)) => refuse(),
                (_, Some(false), _) => {}
                (_, Some(true), _) => {
                    // The stretch ends before the pair, which is an entry.
                    if let Away::Called { from, .. } = away {
                        back(self, from, insn.vma.wrapping_sub(5));
                    }
                    away = Away::No;
                }
                (Write::Reload, _, Away::Called { from, .. }) => {
                    if dirty {
                        refuse();
                    }
                    back(self, from, insn.vma);
                    away = Away::No;
                }
                (Write::Reload, _, Away::No) => {}
                (_, _, Away::Loading(from) | Away::Called { from, .. }) => away = Away::Loading(from),
                (_, _, Away::No) => away = Away::Loading(insn.vma),
            }
            let direct = insn.flow.call && !insn.indirect;
            match away {
                // A stub would store this `r2` in the save slot.
                _ if direct && replaced(away) => refuse(),
                Away::Loading(from) if insn.indirect && insn.flow.call => away = Away::Called { from, loaded: true },
                // A jump through a register ends the stretch when it is
                // the only way on and no switch of this function.
                Away::Loading(from) if insn.indirect && !insn.flow.falls && !self.switches.contains(&insn.vma) => {
                    back(self, from, insn.vma);
                    away = Away::No;
                }
                Away::No if insn.indirect && insn.flow.call => away = Away::Called { from: insn.vma, loaded: false },
                _ => {}
            }
            carried.retain(|(reg, ..)| !insn.writes.contains(reg));
            if insn.flow.call || !insn.flow.falls {
                carried.clear();
            } else {
                carried.extend(formed);
            }
            // The run ends, or leaves by a branch, with `r2` away.
            let leaves = !insn.flow.call && (!insn.flow.falls || insn.flow.branches);
            let ends = body.get(i + 1).is_none_or(|n| n.vma != insn.flow.end);
            if away != Away::No && (leaves || ends) {
                if replaced(away) {
                    refuse();
                }
                away = Away::No;
            }
            // It runs on into an instruction another body has.
            if ends && insn.flow.falls {
                self.edges.push((insn.vma, insn.flow.end, false));
            }
        }
        if refused {
            self.refused.push(id);
        }
    }

    /// Scalar rows a verified ELFv2 entry would supersede. Unlike a TOC
    /// access later in the body, this needs only the two entry words.
    pub(super) fn entry_offsets(
        &self,
        toc: &Toc,
        file: &object::File,
        pool: &super::kuna_poolref::PoolImage,
        mapped: &[(u64, u64)],
        global_entry: impl Fn(u64) -> bool,
    ) -> Vec<(u64, u64)> {
        use object::elf::{PF_R, PF_W, PF_X};
        if toc.save != 24 { return Vec::new(); }
        let entries = std::cell::OnceCell::new();
        self.pairs.iter().filter_map(|&(half, _)| {
            let start = half.checked_sub(4)?;
            let end = half.checked_add(4)?;
            let high = pool.word32_at(start)? as u32;
            let next = pool.word32_at(half)? as u32;
            let (lo, relative) = super::kuna_tocreach::entry_offset(high, next, start, toc.value)?;
            if !super::xrefs::looks_like_address(lo) || !in_range(mapped, lo) { return None; }
            let flags = crate::loader::kuna_dynrelocs::mapped_flags(file, start, end)?;
            if flags & (PF_R | PF_W | PF_X) != (PF_R | PF_X) { return None; }
            // Only a distinct local entry after the pair establishes the
            // ABI promise about r12. A local entry at the addi bypasses
            // even an absolute high half.
            let locals = entries.get_or_init(|| super::kuna_ppclocalentry::declared_local_entries(file));
            if locals.contains_key(&half) || (relative && (locals.get(&end) != Some(&start) || !global_entry(start))) {
                return None;
            }
            Some((half, lo))
        }).collect()
    }

    /// The references that hold now the whole walk is known, as `(from, to,
    /// kind)` in order. `funcs` is the function entries. A refused body
    /// files none, nor does any body it branches or runs into, and so on
    /// from there: `r2` is not known to be the base where it arrives.
    /// In an ELFv2 `file` the base must be stated where a row is formed too.
    pub(super) fn finish(&mut self, toc: &Toc, funcs: &BTreeSet<u64>, file: &object::File) -> Vec<(u64, u64, XrefKind)> {
        if self.rows.is_empty() {
            return Vec::new();
        }
        let mut joins: Vec<u64> = self.edges.iter().map(|&(_, to, _)| to).chain(funcs.iter().copied()).collect();
        joins.sort_unstable();
        // Does anything land after `from`, up to and including `to`?
        let joined = |from: u64, to: u64| joins.get(joins.partition_point(|&j| j <= from)).is_some_and(|&j| j <= to);
        let mut work = std::mem::take(&mut self.refused);
        work.extend(self.away.iter().filter(|&&(from, to, _)| joined(from, to)).map(|&(.., body)| body));
        work.extend(self.pairs.iter().filter(|&&(half, _)| joined(half - 1, half)).map(|&(_, body)| body));
        let mut refused: HashSet<u32> = HashSet::new();
        let elf_v2 = toc.save == 24;
        if elf_v2 || !work.is_empty() {
            self.edges.sort_unstable();
            self.runs.sort_unstable();
        }
        if !work.is_empty() {
            let mut of_body: Vec<(u32, u64, u64)> = self.runs.iter().map(|&(lo, hi, body)| (body, lo, hi)).collect();
            of_body.sort_unstable();
            let body_at = |at: u64| {
                let run = self.runs.partition_point(|&(lo, ..)| lo <= at).checked_sub(1).map(|i| self.runs[i])?;
                (at <= run.1).then_some(run.2)
            };
            while let Some(body) = work.pop() {
                if !refused.insert(body) {
                    continue;
                }
                let first = of_body.partition_point(|&(b, ..)| b < body);
                for &(_, lo, hi) in of_body[first..].iter().take_while(|&&(b, ..)| b == body) {
                    let from = self.edges.partition_point(|&(from, ..)| from < lo);
                    let out = self.edges[from..].iter().take_while(|&&(from, ..)| from <= hi);
                    work.extend(out.filter(|&&(.., call)| !call).filter_map(|&(_, to, _)| body_at(to)));
                }
            }
        }
        let walked = Walked { runs: &self.runs, edges: &self.edges, funcs, refused: &refused };
        let reach = elf_v2.then(|| Reach::new(file, toc.value, &walked));
        let holds = |row: &Row| reach.as_ref().is_none_or(|reach| reach.holds(row.formed));
        let mut out: Vec<(u64, u64, XrefKind)> = std::mem::take(&mut self.rows)
            .into_iter()
            .filter(|row| !refused.contains(&row.body) && holds(row) && !joined(row.formed, row.vma))
            .map(|row| (row.vma, row.to, row.kind))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}
