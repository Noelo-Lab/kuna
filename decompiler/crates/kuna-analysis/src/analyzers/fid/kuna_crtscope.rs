//! (kuna `crtnames`) The functions whose names a run of some functions can show.
//!
//! A decompile prints the names and reads the prototypes of what its function calls,
//! jumps to and takes the address of, and it drives callees to learn what they return,
//! so this follows those transitively. The code is walked from each function, and the
//! bytes of each instruction walked are also read as displacements, addresses and image
//! offsets, and so is the address in the data each one points to, which a call through
//! it may be folded to. The decompiler also folds a read of the code section to the
//! value stored there, so a function whose address is stored in the code is always
//! shown. Where a call or jump goes when its target is computed, only the decompiler
//! can tell, so a walk that meets one gives up. Reading too much costs time, never
//! output.

use std::collections::{BTreeSet, HashSet};
use std::hash::BuildHasherDefault;

use kuna_sleigh::loadimage::ImageBytes;

use crate::listing::model::FlowKind;

use super::kuna_insnmemo::InsnMemo;
use super::kuna_pcodevm::Spread;

type Addresses = HashSet<u64, BuildHasherDefault<Spread>>;

/// What [`reach`] reads the image with.
pub(super) struct Code<'a> {
    pub(super) image: &'a dyn ImageBytes,
    pub(super) exec: &'a [(u64, u64)],
    /// The sections that hold data.
    pub(super) data: &'a [(u64, u64)],
    /// The entries of the inventory, sorted.
    pub(super) entries: &'a [u64],
    /// The entries that are functions only if they get a name, sorted.
    pub(super) joins: &'a [u64],
    /// The address an image offset counts from.
    pub(super) image_base: u64,
    /// The size of an address, 4 or 8.
    pub(super) pointer: usize,
}

/// The bytes of code a walk reads before it stops: past that it costs more than the
/// decompiles of what it leaves out.
const READ_BUDGET: usize = 1 << 16;

impl Code<'_> {
    fn executable(&self, vma: u64) -> bool {
        self.exec.iter().any(|&(lo, hi)| (lo..hi).contains(&vma))
    }

    fn in_data(&self, vma: u64) -> bool {
        self.data.iter().any(|&(lo, hi)| (lo..hi).contains(&vma))
    }

    /// What the bytes at `at`, `bytes` long, may refer to.
    fn referred(&self, bytes: &[u8], at: u64, mut found: impl FnMut(u64)) {
        for o in 0..bytes.len().saturating_sub(3) {
            let word = u32::from_le_bytes(bytes[o..o + 4].try_into().expect("four bytes"));
            found(at.wrapping_add(o as u64 + 4).wrapping_add(i64::from(word as i32) as u64));
            found(self.image_base.wrapping_add(u64::from(word)));
            found(u64::from(word));
            if self.pointer == 8 {
                // A 32-bit immediate, sign-extended, as a `mov` to a 64-bit register has it.
                found(i64::from(word as i32) as u64);
                if let Some(wide) = bytes.get(o..o + 8) {
                    found(u64::from_le_bytes(wide.try_into().expect("eight bytes")));
                }
            }
        }
    }

    /// The `candidates` (sorted) whose address the code stores as a word, an image
    /// offset or a pointer: a read there folds to it.
    fn stored_in_code(&self, candidates: &[u64]) -> Vec<u64> {
        let (Some(&low), Some(&high)) = (candidates.first(), candidates.last()) else { return Vec::new() };
        let mut stored = BTreeSet::new();
        let mut note = |vma: u64| {
            if (low..=high).contains(&vma) && candidates.binary_search(&vma).is_ok() {
                stored.insert(vma);
            }
        };
        for &(lo, hi) in self.exec {
            let mut bytes = vec![0; usize::try_from(hi.saturating_sub(lo)).unwrap_or(0)];
            self.image.fill_span(&mut bytes, lo);
            for o in 0..bytes.len().saturating_sub(3) {
                let word = u32::from_le_bytes(bytes[o..o + 4].try_into().expect("four bytes"));
                note(u64::from(word));
                note(self.image_base.wrapping_add(u64::from(word)));
                if let Some(wide) = bytes.get(o..o + 8).filter(|_| self.pointer == 8) {
                    note(u64::from_le_bytes(wide.try_into().expect("eight bytes")));
                }
            }
        }
        stored.into_iter().collect()
    }

    /// Where the bytes of an instruction that ends at `end` may go as a displacement.
    fn displaced(bytes: &[u8], end: u64, mut found: impl FnMut(u64)) {
        for window in bytes.windows(4) {
            let word = u32::from_le_bytes(window.try_into().expect("four bytes"));
            found(end.wrapping_add(i64::from(word as i32) as u64));
        }
    }
}

/// The `candidates` (sorted entries) whose names a decompile of the functions at
/// `roots` can show or read: each function their code reaches, transitively, and each
/// whose address the code stores. As a candidate that joins the inventory by its name
/// may end a function or hold an address, also those of them before a root that is no
/// entry, back to an entry that is a function whatever it is named, and those after
/// each function up to such an entry. `None` once that is all of them, once the walk
/// is past its budget, or once it meets a call or jump whose target is computed or a
/// return the decompiler may take for a jump.
pub(super) fn reach(
    memo: &mut InsnMemo<'_>,
    code: &Code<'_>,
    candidates: &[u64],
    roots: &[u64],
) -> Option<BTreeSet<u64>> {
    let entries = code.entries;
    let (Some(&low), Some(&high)) = (entries.first(), entries.last()) else { return None };
    let starts: Addresses = entries.iter().copied().collect();
    let is_entry = |vma: u64| (low..=high).contains(&vma) && starts.contains(&vma);
    let data_span = code.data.iter().fold((u64::MAX, 0), |(lo, hi), &(from, to)| (lo.min(from), hi.max(to)));
    let in_data = |vma: u64| (data_span.0..data_span.1).contains(&vma) && code.in_data(vma);
    let candidate = |vma: u64| candidates.binary_search(&vma).is_ok();
    let settled = |vma: u64| !candidate(vma) || code.joins.binary_search(&vma).is_err();
    let mut shown = BTreeSet::new();
    let show = |shown: &mut BTreeSet<u64>, vma: u64| {
        if candidate(vma) {
            shown.insert(vma);
        }
    };
    let mut functions: Vec<u64> = roots.to_vec();
    for &root in roots.iter().filter(|&&root| !is_entry(root)) {
        let before = entries.partition_point(|&entry| entry <= root);
        for &entry in entries[..before].iter().rev() {
            show(&mut shown, entry);
            if settled(entry) {
                break;
            }
        }
    }
    let mut followed: Addresses = functions.iter().copied().collect();
    let (mut walked, mut read) = (Addresses::default(), Addresses::default());
    let mut budget = READ_BUDGET;
    while let Some(start) = functions.pop() {
        if shown.len() == candidates.len() {
            return None;
        }
        show(&mut shown, start);
        let after = entries.partition_point(|&entry| entry <= start);
        for &entry in entries[after..].iter().take_while(|&&entry| !settled(entry)) {
            show(&mut shown, entry);
        }
        if returns_where_it_stored(memo, start) {
            return None;
        }
        let mut targets: Vec<u64> = Vec::new();
        let mut data: Vec<u64> = Vec::new();
        let found = |to: u64, targets: &mut Vec<u64>, data: &mut Vec<u64>| {
            if is_entry(to) {
                targets.push(to);
            } else if in_data(to) {
                data.push(to);
            }
        };
        let mut pending = vec![start];
        while let Some(vma) = pending.pop() {
            if !code.executable(vma) || !walked.insert(vma) {
                continue;
            }
            // Code that runs on into an entry, as a part placed apart from the rest of
            // its function may, ends there if the entry is a function.
            if vma != start && is_entry(vma) {
                show(&mut shown, vma);
            }
            let Some(step) = memo.step(vma) else { continue };
            // A jump table's cases, or a call to an address the code works out, may be
            // anywhere and call anything.
            if step.computed {
                return None;
            }
            let mut insn = [0; 16];
            let insn = &mut insn[..(step.len as usize).min(16)];
            code.image.fill_span(insn, vma);
            budget = budget.checked_sub(insn.len())?;
            let next = vma + u64::from(step.len);
            code.referred(insn, vma, |to| found(to, &mut targets, &mut data));
            Code::displaced(insn, next, |to| found(to, &mut targets, &mut data));
            targets.extend(step.flow.calls().iter().copied());
            for &to in step.flow.branches() {
                if is_entry(to) && to != start {
                    targets.push(to);
                } else {
                    pending.push(to);
                }
            }
            pending.extend(step.flow.fall_through.filter(|_| !step.flow.flow.is_terminal));
        }
        // The address the data the code points into holds.
        for at in data {
            if !read.insert(at) {
                continue;
            }
            let mut word = [0; 8];
            code.image.fill_span(&mut word[..code.pointer], at);
            let word = u64::from_le_bytes(word);
            let offset = code.image_base.wrapping_add(word & 0xffff_ffff);
            targets.extend([word, offset].into_iter().filter(|&to| is_entry(to)));
        }
        functions.extend(targets.into_iter().filter(|&to| code.executable(to) && followed.insert(to)));
    }
    shown.extend(code.stored_in_code(candidates));
    (shown.len() < candidates.len()).then_some(shown)
}

/// The instructions of an entry's straight-line run that [`returns_where_it_stored`]
/// reads: more than the decompiler's proof of a return's target takes.
const RUN: usize = 512;

/// Whether the straight-line run from `start` returns after a write to memory. The
/// decompiler takes such a return to a target the run proves constant (`returnbranch`,
/// as `push offset code; ret` does) for a jump, and follows it.
fn returns_where_it_stored(memo: &mut InsnMemo<'_>, start: u64) -> bool {
    let (mut at, mut stored) = (start, false);
    for _ in 0..RUN {
        let Some(step) = memo.step(at) else { return false };
        let flow = &step.flow.flow;
        if flow.kind == FlowKind::Return {
            return stored;
        }
        stored |= step.stores;
        match step.flow.fall_through {
            Some(next) if !flow.is_call && !flow.is_jump => at = next,
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Bytes(u64, Vec<u8>);

    impl ImageBytes for Bytes {
        fn fill_span(&self, dst: &mut [u8], start: u64) -> usize {
            dst.fill(0);
            let Some(offset) = start.checked_sub(self.0).filter(|&offset| offset < self.1.len() as u64) else {
                return dst.len();
            };
            let from = &self.1[offset as usize..];
            let n = from.len().min(dst.len());
            dst[..n].copy_from_slice(&from[..n]);
            dst.len() - n
        }

        fn mapped_covers(&self, lo: u64, hi: u64) -> bool {
            lo >= self.0 && hi <= self.0 + self.1.len() as u64
        }
    }

    /// A call's displacement, an address in the code and an image offset in data are
    /// each read, at any byte.
    #[test]
    fn every_reading_of_four_bytes_is_tried() {
        let code = Code {
            image: &Bytes(0, Vec::new()),
            exec: &[],
            data: &[],
            entries: &[],
            image_base: 0x40_0000,
            joins: &[],
            pointer: 4,
        };
        let mut seen = Vec::new();
        // e8 <rel32 = 0x10>: the call goes to 0x1005 + 0x10.
        code.referred(&[0xe8, 0x10, 0, 0, 0], 0x1000, |to| seen.push(to));
        assert!(seen.contains(&0x1015));
        // 83 3d <disp32 = 0x10> 00: the compare reads 0x1007 + 0x10, from its end.
        Code::displaced(&[0x83, 0x3d, 0x10, 0, 0, 0, 0], 0x1007, |to| seen.push(to));
        assert!(seen.contains(&0x1017));
        assert!(seen.contains(&0x40_0010), "an image offset");
        assert!(seen.contains(&0x10), "an address");
    }

    /// An image below 4 GiB may hold a 64-bit program's address in 32 bits:
    /// `mov ecx, offset f` takes it as an immediate.
    #[test]
    fn a_64_bit_program_reads_four_bytes_as_an_address_too() {
        let code = Code {
            image: &Bytes(0, Vec::new()),
            exec: &[],
            data: &[],
            entries: &[],
            image_base: 0x40_0000,
            joins: &[],
            pointer: 8,
        };
        let mut seen = Vec::new();
        // b9 <imm32 = 0x401020>: mov ecx, 0x401020.
        code.referred(&[0xb9, 0x20, 0x10, 0x40, 0], 0x40_1000, |to| seen.push(to));
        assert!(seen.contains(&0x40_1020));
    }

    /// A word the code section stores is shown, at any byte, as an address, an image
    /// offset or a 64-bit pointer: the decompiler folds a read of it.
    #[test]
    fn a_routine_whose_address_the_code_stores_is_shown() {
        let mut text = vec![0xcc; 0x40];
        text[0x13..0x17].copy_from_slice(&0x40_1030u32.to_le_bytes());
        text[0x21..0x25].copy_from_slice(&0x1038u32.to_le_bytes());
        let image = Bytes(0x40_1000, text);
        let mut code = Code {
            image: &image,
            exec: &[(0x40_1000, 0x40_1040)],
            data: &[],
            entries: &[],
            image_base: 0x40_0000,
            joins: &[],
            pointer: 4,
        };
        assert_eq!(code.stored_in_code(&[0x40_1008, 0x40_1030, 0x40_1038]), [0x40_1030, 0x40_1038]);
        let mut wide = vec![0xcc; 0x40];
        wide[0x09..0x11].copy_from_slice(&0x1_4000_1020u64.to_le_bytes());
        let image = Bytes(0x1_4000_1000, wide);
        code.image = &image;
        code.exec = &[(0x1_4000_1000, 0x1_4000_1040)];
        code.image_base = 0x1_4000_0000;
        code.pointer = 8;
        assert_eq!(code.stored_in_code(&[0x1_4000_1010, 0x1_4000_1020]), [0x1_4000_1020]);
    }
}
