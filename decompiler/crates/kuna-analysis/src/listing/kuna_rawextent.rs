//! (kuna #1288) Where a function of an x86 real-mode or ARM raw image ends.
//!
//! The inventory measures a function as the clip from its entry to the next
//! entry or the end of its CODE section (`kuna-console/src/funcextent.rs`).
//! That is an honest bound where the section table says which bytes are code.
//! An MS-DOS executable and a `--raw-image` real-mode program have no section
//! table: the loader publishes the whole load module as one CODE range, its
//! DGROUP and far data segments included, so a function that data follows ran
//! on to the next entry. On the unpacked DAZZLE.EXE of issue #1288 a 28-byte
//! function in front of DGROUP measured 12,174 bytes, and `kuna disassemble`
//! listed DGROUP as its instructions.
//!
//! [`measure`] ends each entry where its flow does, over the descent the raw
//! discovery already decoded: at the end of the last instruction its flow
//! reaches between the entry and the next entry, so the span is still
//! contiguous from the entry and can only be shorter than the clip. The flow
//! is followed wherever it goes short of another entry, since a path can leave
//! the span and come back into it, and only what it reaches in the span
//! counts. A fall-through or jump into another entry ends the path, where the
//! decompiler bounds the fall-through and prints the jump as a tail call, but
//! a conditional branch into one is followed on, as the decompiler's flow
//! follows it. Calls are not entered (the callee is another function) and fall
//! through unless the callee is no-return; a DOS exit
//! ([`super::kuna_dosexit`]) has no successor. A branch through a `cs:` table
//! that lies in the span, which the descent leaves unresolved, reaches the
//! table's words that name an address in the span, decoded here when the
//! descent did not decode them; a branch through a fixed word (`jmp
//! [0x2ef2]`) leaves the function, as the decompiler's tail call does; any
//! other computed branch has targets nothing names, so its entry is left
//! unmeasured and keeps the clip. An address a path reaches that does not
//! decode counts by its first byte. Bytes between reached instructions stay
//! in the span (a switch table in the body); a table after the last
//! instruction does not.
//!
//! A raw ARM image's one CODE range holds the firmware's data as well, and a
//! function's literal pool sits after its last instruction. There the walk
//! reads only the Listing's own records: a branch the descent left unresolved,
//! a missing or truncated instruction, or a successor outside the mapped bytes
//! leaves the entry unmeasured, as does running out of visits. A measured end
//! is then extended, up to the clip, over each nearby PC-relative load or
//! address formed by `adr` (a `ldr`/`vldr` from the pool, an `adr` ahead of
//! `ldrd`), so the pool and the alignment padding before it stay in the
//! function. Only references within [`POOL_REACH`] of the instruction count.
//! Code nothing in the flow reaches (an exception landing pad, a
//! `bx lr` after a tail branch) is past the end. Other raw languages keep the
//! clip.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::kuna_fasthash::FxHashSet;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::loadimage::LoadImage;
use kuna_sleigh::translate::Translate;

use crate::listing::classify::classify;
use crate::listing::decode::decode_one;
use crate::listing::kuna_dosexit::{self, DosExits, Op};
use crate::listing::{FlowKind, Listing};

/// Exclusive flow ends keyed by entry, or `None` when the language is neither
/// x86 real mode nor 32-bit ARM; an unmeasured entry keeps its clip.
///
/// `entries` is the whole inventory, ascending.
pub fn measure(
    arch: &Architecture,
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    listing: &Listing,
    entries: &[u64],
    exits: &DosExits,
) -> Option<BTreeMap<u64, u64>> {
    if !kuna_dosexit::is_real_mode(&arch.archid) {
        if !crate::loadimage_object::is_arm32_language(&arch.archid) {
            return None;
        }
        let ends = measure_arm(arch, translate, code_space, listing, entries, None);
        return (!ends.is_empty()).then_some(ends);
    }
    let walk = Walk {
        arch,
        translate,
        code_space,
        listing,
        entries,
        exits,
        noreturn: exits.noreturn.iter().map(|fact| fact.addr).collect(),
        segment: arch.userops.get_op_by_name(b"segment").map(|op| op.get_index() as u64),
        cs: translate.get_register_data("CS").ok(),
    };
    let ranges = listing.exec_ranges();
    Some(crate::loader::kuna_realmodecs::without_commits(arch, translate, || {
        let mut ends = BTreeMap::new();
        let mut seen = FxHashSet::default();
        let mut stack = Vec::new();
        for (i, &entry) in entries.iter().enumerate() {
            let Some(&(lo, hi)) = ranges.iter().find(|&&(lo, hi)| lo <= entry && entry < hi) else {
                continue;
            };
            let bound = entries.get(i + 1).copied().filter(|&next| next > entry && next < hi).unwrap_or(hi);
            if let Some(end) = walk.end(entry, bound, (lo, hi), &mut seen, &mut stack) {
                ends.insert(entry, end);
            }
        }
        ends
    }))
}

/// The most instructions one entry's walk visits before it gives up and the
/// entry keeps its clip.
const MAX_VISITS: usize = 1 << 14;

/// Allow modest shared flow between entries, but not an unbounded number of
/// repeated walks over the same suffix. One pass over disjoint bodies uses
/// at most one visit per decoded instruction.
const LISTING_VISIT_MULTIPLIER: usize = 4;

/// The farthest past the instruction that reads it a fixed-address read can
/// name a word of its function's literal pool.
const POOL_REACH: u64 = 1 << 13;

/// Use only the raw Listing's instruction and flow records. In particular, a
/// missing target is not a reason to try a fresh decode in a different context.
pub(super) fn measure_arm(
    arch: &Architecture,
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    listing: &Listing,
    entries: &[u64],
    only: Option<&BTreeSet<u64>>,
) -> BTreeMap<u64, u64> {
    let _scope = translate.decode_context_scope();
    let loader = arch.translate().loader_rc();
    let language = kuna_decomp::kuna_langfamily::language_id(&arch.archid);
    let big_endian = arch
        .language_family(language)
        .map_or_else(|| translate.is_big_endian(), |family| family.instruction_big_endian);
    let ranges = listing.exec_ranges();
    let mut ends = BTreeMap::new();
    let mut seen = FxHashSet::default();
    let mut pending = Vec::new();
    let mut remaining = listing.num_instructions().saturating_mul(LISTING_VISIT_MULTIPLIER);
    for (i, &entry) in entries.iter().enumerate() {
        if remaining == 0 {
            break;
        }
        if only.is_some_and(|roots| !roots.contains(&entry)) {
            continue;
        }
        let Some(&(_, hi)) = ranges.iter().find(|&&(lo, hi)| (lo..hi).contains(&entry)) else {
            continue;
        };
        let bound = entries.get(i + 1).map_or(hi, |&next| hi.min(next));
        if let Some(end) = listing_end(listing, entry, bound, &mut seen, &mut pending, &mut remaining) {
            let walk = Reached {
                arch,
                translate,
                code_space,
                listing,
                loader: &loader,
                reached: &seen,
                big_endian,
            };
            ends.insert(entry, walk.pool_end(entry, end, bound));
        }
    }
    ends
}

/// Return a shorter end only after all paths close in the decoded graph.
fn listing_end(
    listing: &Listing,
    entry: u64,
    bound: u64,
    seen: &mut FxHashSet<u64>,
    pending: &mut Vec<u64>,
    remaining: &mut usize,
) -> Option<u64> {
    seen.clear();
    pending.clear();
    pending.push(entry);
    let mut end = entry;
    while let Some(vma) = pending.pop() {
        if !seen.insert(vma) {
            continue;
        }
        if seen.len() > MAX_VISITS || *remaining == 0 {
            return None;
        }
        *remaining -= 1;
        let insn = listing.instruction_at(vma)?;
        let next = vma.checked_add(u64::from(insn.len))?;
        if insn.len == 0
            || !listing.exec_ranges().iter().any(|&(lo, hi)| lo <= vma && next <= hi)
        {
            return None;
        }
        if (entry..bound).contains(&vma) {
            end = end.max(next);
            if end >= bound {
                return None;
            }
        }

        let flow = insn.flow;
        if flow.is_call
            && (flow.is_terminal
                || insn.fall_through.is_none()
                || (flow.kind == FlowKind::Call && insn.calls().len() != 1))
        {
            return None;
        }
        if (flow.is_computed && flow.kind != FlowKind::ComputedCall)
            || (!flow.is_terminal && insn.branches().is_empty() && insn.fall_through.is_none())
            || (flow.is_conditional && insn.fall_through.is_none() && !insn.branches().contains(&next))
        {
            return None;
        }
        pending.extend(insn.branches().iter().copied());
        pending.extend(insn.fall_through);
    }
    Some(end)
}

/// The instructions one completed walk reached, with what reading them takes.
struct Reached<'a> {
    arch: &'a Architecture,
    translate: &'a dyn Translate,
    code_space: &'a Rc<AddrSpace>,
    listing: &'a Listing,
    loader: &'a RefCell<Box<dyn LoadImage>>,
    reached: &'a FxHashSet<u64>,
    big_endian: bool,
}

impl Reached<'_> {
    fn read_bytes(&self, vma: u64, bytes: &mut [u8]) -> bool {
        let at = Address::new(Rc::clone(self.code_space), vma);
        self.loader.try_borrow_mut().is_ok_and(|mut loader| loader.load_fill(bytes, &at).is_ok())
    }

    /// Extend a measured `end` over the bytes past it, up to `bound`, that the
    /// function's own reached instructions load or address relative to the PC.
    /// Only a plausible 32-bit reference is lifted again, and its fresh decode
    /// must agree with the Listing's length.
    fn pool_end(&self, entry: u64, end: u64, bound: u64) -> u64 {
        let mut scratch = [0; 4];
        let mut body = vec![0u8; (end - entry).min(MAX_BODY_BYTES) as usize];
        if !self.read_bytes(entry, &mut body) {
            body.clear();
        }
        let mut out = end;
        let mut extend = |vma: u64, at: u64, width: u32| {
            if (end..bound).contains(&at) && at - vma <= POOL_REACH {
                out = out.max(at.saturating_add(u64::from(width)).min(bound));
            }
        };
        for &vma in self.reached.iter().filter(|&&vma| (entry..end).contains(&vma)) {
            let Some(insn) = self.listing.instruction_at(vma) else { continue };
            let offset = (vma - entry) as usize;
            let len = insn.len as usize;
            let bytes = match body.get(offset..offset + len) {
                Some(bytes) => bytes,
                None => {
                    let Some(bytes) = scratch.get_mut(..len) else { continue };
                    if !self.read_bytes(vma, bytes) {
                        continue;
                    }
                    bytes
                }
            };
            match pc_form(bytes, self.big_endian, vma, || {
                let at = Address::new(Rc::clone(self.code_space), vma);
                self.arch.with_context_db(|db| db.get_variable_value(b"TMode", &at).ok()) == Some(1)
            }) {
                PcForm::None => {}
                PcForm::Ref(at, width) => extend(vma, at, width),
                PcForm::Decode { adr } => {
                    let Some((len, ops)) = kuna_dosexit::decode_sized(self.translate, self.code_space, vma) else {
                        continue;
                    };
                    if len == insn.len {
                        fixed_refs(&ops, self.code_space, adr, |at, width| extend(vma, at, width));
                    }
                }
            }
        }
        out
    }
}

/// The most bytes of one function [`Reached::pool_end`] reads at once; a
/// reached instruction outside this buffer is read separately.
const MAX_BODY_BYTES: u64 = 1 << 20;

/// What an ARM or Thumb instruction's bytes say about a PC-relative reference.
enum PcForm {
    /// It cannot address memory relative to the PC.
    None,
    /// A 16-bit Thumb `ldr rN,[pc,#..]` reads, or `adr` forms, this address.
    Ref(u64, u32),
    /// A 32-bit encoding with a possible PC base; p-code proves the reference.
    /// Only a recognized `adr` can contribute a constant register assignment.
    Decode { adr: bool },
}

/// Read one instruction's `bytes` at `vma` for its [`PcForm`].
fn pc_form(bytes: &[u8], big_endian: bool, vma: u64, thumb: impl FnOnce() -> bool) -> PcForm {
    let half = |i: usize| {
        let pair = [bytes[i], bytes[i + 1]];
        if big_endian { u16::from_be_bytes(pair) } else { u16::from_le_bytes(pair) }
    };
    match bytes.len() {
        2 => {
            let insn = half(0);
            let at = ((vma + 4) & !3) + u64::from(insn & 0xff) * 4;
            match insn >> 11 {
                0b01001 => PcForm::Ref(at, 4),
                0b10100 => PcForm::Ref(at, FORMED_WIDTH),
                _ => PcForm::None,
            }
        }
        4 => {
            let word = [bytes[0], bytes[1], bytes[2], bytes[3]];
            let word = if big_endian { u32::from_be_bytes(word) } else { u32::from_le_bytes(word) };
            let first = half(0);
            let thumb_pc = first & 0xf == 0xf;
            let arm_pc = (word >> 16) & 0xf == 0xf;
            if !thumb_pc && !arm_pc {
                return PcForm::None;
            }
            // Do not treat an A32 register/immediate nibble as a Thumb PC
            // base (or vice versa). Check TMode only for these candidates.
            if thumb() {
                if !thumb_pc {
                    return PcForm::None;
                }
                // ADR.W aliases ADDW/SUBW with Rn=pc. Rd=pc is a branch.
                let adr = matches!(first & 0xfbff, 0xf20f | 0xf2af)
                    && half(2) & 0x8000 == 0
                    && half(2) & 0xf00 != 0xf00;
                PcForm::Decode { adr }
            } else {
                if !arm_pc {
                    return PcForm::None;
                }
                // ADR aliases ADD/SUB (immediate, without flags) with Rn=pc.
                let adr = matches!((word >> 16) & 0xfff, 0x28f | 0x24f)
                    && word >> 28 != 0xf
                    && (word >> 12) & 0xf != 0xf;
                PcForm::Decode { adr }
            }
        }
        _ => PcForm::None,
    }
}

/// The bytes counted at an address an instruction forms without reading it
/// (`adr r3,..` ahead of `ldrd r2,r3,[r3]`): the widest literal one load reads.
const FORMED_WIDTH: u32 = 8;

/// Report fixed memory reads and the address a recognized `adr` forms. A
/// direct code-space operand is a read; a `LOAD` can also use a constant or
/// an address computed in temporaries (`vldr` aligns the PC in p-code). For
/// ARM's `ldrd`, `ldrh`, `ldrsh` and `ldrsb` literal forms, a code-space
/// operand of `LOAD` (or `INT_ADD` for `ldrd`'s second word) stands for its
/// own address. A folded integer assignment alone is never pool evidence.
fn fixed_refs(
    ops: &[Op],
    code_space: &Rc<AddrSpace>,
    adr: bool,
    mut reference: impl FnMut(u64, u32),
) {
    let mut temps: Vec<(&VarnodeData, u64)> = Vec::new();
    let value = |temps: &[(&VarnodeData, u64)], vn: &VarnodeData| {
        if kuna_dosexit::is_const(vn) {
            return Some(vn.offset);
        }
        temps.iter().rev().find(|(t, _)| kuna_dosexit::same(t, vn)).map(|&(_, v)| v)
    };
    let in_code = |vn: &VarnodeData| vn.space.as_ref().is_some_and(|space| Rc::ptr_eq(space, code_space));
    let address = |temps: &[(&VarnodeData, u64)], vn: &VarnodeData| {
        value(temps, vn).or_else(|| in_code(vn).then_some(vn.offset))
    };
    for op in ops {
        let skip = match op.opcode {
            OpCode::CPUI_STORE => op.ins.len(),
            OpCode::CPUI_LOAD | OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_CALL => 1,
            _ => 0,
        };
        for (i, vn) in op.ins.iter().enumerate().skip(skip) {
            if op.opcode == OpCode::CPUI_LOAD && i == 1 {
                if let (Some(at), Some(out)) = (address(&temps, vn), op.out.as_ref()) {
                    reference(at, out.size);
                }
            } else if in_code(vn) {
                reference(vn.offset, vn.size);
            }
        }
        let Some(out) = op.out.as_ref().filter(|out| out.size <= 8) else { continue };
        if !kuna_dosexit::is_unique(out) {
            if adr && out.size == 4 && op.opcode == OpCode::CPUI_COPY {
                if let Some(at) = op.ins.first().filter(|vn| kuna_dosexit::is_const(vn)) {
                    reference(at.offset, FORMED_WIDTH);
                }
            }
            continue;
        }
        let a = op.ins.first().and_then(|vn| value(&temps, vn));
        let b = op.ins.get(1).and_then(|vn| value(&temps, vn));
        let sum = op.ins.first().and_then(|vn| address(&temps, vn));
        let folded = match (op.opcode, a, b) {
            (OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT, Some(a), _) => Some(a),
            (OpCode::CPUI_INT_ADD, _, Some(b)) => sum.map(|a| a.wrapping_add(b)),
            (OpCode::CPUI_INT_SUB, _, Some(b)) => sum.map(|a| a.wrapping_sub(b)),
            (OpCode::CPUI_INT_AND, Some(a), Some(b)) => Some(a & b),
            (OpCode::CPUI_INT_OR, Some(a), Some(b)) => Some(a | b),
            _ => None,
        };
        let mask = if out.size >= 8 { u64::MAX } else { (1u64 << (8 * out.size)) - 1 };
        let folded = folded.map(|v| v & mask);
        temps.retain(|(t, _)| !kuna_dosexit::same(t, out));
        if let Some(v) = folded {
            temps.push((out, v));
        }
    }
}

/// The most words read from one table, as [`super::kuna_dosexit`] reads.
const MAX_TABLE: u64 = 256;

struct Walk<'a> {
    arch: &'a Architecture,
    translate: &'a dyn Translate,
    code_space: &'a Rc<AddrSpace>,
    listing: &'a Listing,
    entries: &'a [u64],
    exits: &'a DosExits,
    noreturn: BTreeSet<u64>,
    segment: Option<u64>,
    cs: Option<VarnodeData>,
}

/// One instruction's length and successors, from the Listing or a fresh decode.
struct Step<'a> {
    len: u32,
    call_count: usize,
    is_conditional: bool,
    unresolved_jump: bool,
    flows: Cow<'a, [u64]>,
    fall_through: Option<u64>,
}

/// Where a computed branch the Listing left without targets goes.
enum Through {
    /// The words of a `cs:` table at this segment offset.
    Table(u64),
    /// A fixed word: another function.
    Word,
    /// Nowhere this pass can name.
    Unknown,
}

impl Walk<'_> {
    /// The end of the flow from `entry` inside `[entry, bound)`, or `None` when
    /// the descent never decoded the entry, a computed branch on the way cannot
    /// be followed, or the walk outgrows [`MAX_VISITS`]. `range` is the
    /// executable range holding the entry.
    fn end(
        &self,
        entry: u64,
        bound: u64,
        range: (u64, u64),
        seen: &mut FxHashSet<u64>,
        stack: &mut Vec<(u64, bool)>,
    ) -> Option<u64> {
        self.listing.instruction_at(entry)?;
        seen.clear();
        stack.clear();
        stack.push((entry, false));
        let mut end = entry;
        while let Some((vma, branched)) = stack.pop() {
            let foreign = vma != entry && !branched && self.entries.binary_search(&vma).is_ok();
            if vma < range.0 || vma >= range.1 || foreign {
                continue;
            }
            if !seen.insert(vma) {
                continue;
            }
            if seen.len() > MAX_VISITS {
                return None;
            }
            let inside = (entry..bound).contains(&vma);
            let Some(step) = self.step(vma) else {
                if inside {
                    end = end.max(vma + 1);
                }
                continue;
            };
            if inside {
                end = end.max(vma + u64::from(step.len));
            }
            if self.exits.sites.binary_search(&vma).is_ok() {
                continue;
            }
            let (calls, branches) = step.flows.split_at(step.call_count);
            stack.extend(branches.iter().map(|&target| (target, step.is_conditional)));
            if step.is_conditional || !matches!(calls, [target] if self.noreturn.contains(target)) {
                stack.extend(step.fall_through.map(|next| (next, false)));
            }
            if step.unresolved_jump {
                match self.through(vma) {
                    Through::Table(offset) => {
                        let cases = self.table(vma, offset, entry, bound, range)?;
                        stack.extend(cases.into_iter().map(|case| (case, false)));
                    }
                    Through::Word => {}
                    Through::Unknown => return None,
                }
            }
        }
        Some(end.min(bound))
    }

    fn step(&self, vma: u64) -> Option<Step<'_>> {
        if let Some(insn) = self.listing.instruction_at(vma) {
            return Some(Step {
                len: insn.len,
                call_count: insn.call_count as usize,
                is_conditional: insn.flow.is_conditional,
                unresolved_jump: insn.flow.is_computed && insn.flow.is_jump && insn.branches().is_empty()
                    && (!insn.flow.is_call || insn.flow.kind == super::FlowKind::ComputedJump),
                flows: Cow::Borrowed(&insn.flows),
                fall_through: insn.fall_through,
            });
        }
        let decoded = decode_one(self.translate, vma, self.code_space, false, false).ok()?;
        if decoded.len == 0 {
            return None;
        }
        let c = classify(&decoded.ops, vma, decoded.len);
        Some(Step {
            len: decoded.len,
            call_count: c.call_count,
            is_conditional: c.flow.is_conditional,
            unresolved_jump: c.flow.is_computed && c.flow.is_jump && c.branches().is_empty()
                && (!c.flow.is_call || c.flow.kind == super::FlowKind::ComputedJump),
            flows: Cow::Owned(c.flows),
            fall_through: c.fall_through,
        })
    }

    /// Read the computed branch at `vma`: `jmp cs:[reg+table]` names a table,
    /// `jmp [word]` a fixed word.
    fn through(&self, vma: u64) -> Through {
        let (Some(segment), Some(cs)) = (self.segment, self.cs.as_ref()) else {
            return Through::Unknown;
        };
        let Some(ops) = kuna_dosexit::decode(self.translate, self.code_space, vma) else {
            return Through::Unknown;
        };
        through(&ops, segment, cs)
    }

    /// The case targets inside `[entry, bound)` of the `cs:` table the branch
    /// at `vma` reads at `offset`: its words before `bound`, read while they
    /// name an address in `range` (at most [`MAX_TABLE`]). `None` unless the
    /// table itself lies in `[entry, bound)` and names an address there:
    /// otherwise the constant is a displacement off a pointer (`jmp
    /// cs:[bx+0eh]` after a value search), not a table.
    fn table(&self, vma: u64, offset: u64, entry: u64, bound: u64, range: (u64, u64)) -> Option<Vec<u64>> {
        let at = Address::new(Rc::clone(self.code_space), vma);
        let cs = self.arch.with_context_db(|db| db.get_variable_value(b"realCS", &at)).unwrap_or(0);
        let base = u64::from(cs) << 4;
        let offset = offset & 0xffff;
        let table = base + offset;
        if !(entry..bound).contains(&table) {
            return None;
        }
        let mut words = vec![0u8; (bound - table).min(2 * MAX_TABLE).min(0x1_0000 - offset) as usize];
        let loader = self.arch.translate().loader_rc();
        let mut loader = loader.try_borrow_mut().ok()?;
        loader.load_fill(&mut words, &Address::new(Rc::clone(self.code_space), table)).ok()?;
        let targets: Vec<u64> = words
            .chunks_exact(2)
            .map(|word| base + u64::from(u16::from_le_bytes([word[0], word[1]])))
            .take_while(|target| (range.0..range.1).contains(target))
            .filter(|target| (entry..bound).contains(target))
            .collect();
        (!targets.is_empty()).then_some(targets)
    }
}

/// Classify a computed branch's p-code `ops`: the address its target is
/// loaded from is `segment(seg, offset)`, a constant offset is a fixed word,
/// and a constant added to a register under `cs` is a table.
fn through(ops: &[Op], segment: u64, cs: &VarnodeData) -> Through {
    let Some(branch) = ops.iter().rev().find(|op| op.opcode == OpCode::CPUI_BRANCHIND) else {
        return Through::Unknown;
    };
    let Some(mut target) = branch.ins.first() else {
        return Through::Unknown;
    };
    if let Some(seg) = defining(ops, target).filter(|op| is_segment(op, segment)) {
        target = &seg.ins[2];
    }
    let Some(load) = defining(ops, target).filter(|op| op.opcode == OpCode::CPUI_LOAD && op.ins.len() == 2) else {
        return Through::Unknown;
    };
    let Some(seg) = defining(ops, &load.ins[1]).filter(|op| is_segment(op, segment)) else {
        return Through::Unknown;
    };
    let offset = &seg.ins[2];
    if kuna_dosexit::is_const(offset) {
        return Through::Word;
    }
    if !kuna_dosexit::same(&seg.ins[1], cs) {
        return Through::Unknown;
    }
    match defining(ops, offset) {
        Some(add) if add.opcode == OpCode::CPUI_INT_ADD && add.ins.len() == 2 => {
            match add.ins.iter().find(|v| kuna_dosexit::is_const(v)) {
                Some(table) => Through::Table(table.offset),
                None => Through::Unknown,
            }
        }
        _ => Through::Unknown,
    }
}

/// The last op of `ops` that writes the temporary `v`.
fn defining<'o>(ops: &'o [Op], v: &VarnodeData) -> Option<&'o Op> {
    if !kuna_dosexit::is_unique(v) {
        return None;
    }
    ops.iter().rev().find(|op| op.out.as_ref().is_some_and(|out| kuna_dosexit::same(out, v)))
}

fn is_segment(op: &Op, segment: u64) -> bool {
    op.opcode == OpCode::CPUI_CALLOTHER
        && op.ins.len() == 3
        && kuna_dosexit::is_const(&op.ins[0])
        && op.ins[0].offset == segment
}
