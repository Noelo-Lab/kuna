//! (kuna) `tocreach` — where the code of an ELFv2 image says `r2` is the TOC
//! base, for [`super::kuna_ppc64toc`].
//!
//! Code compiled for Power10's pc-relative mode has no TOC pointer. `r2` is an
//! ordinary register there, often written by a prefixed instruction the walk
//! does not decode, and one image can hold both kinds of code. So an access
//! through `r2` is read only where something states the base:
//!
//!  * an entry pair that computes it (`addis r2,r12,ha; addi r2,r2,lo`), which
//!    a compiled function that uses the TOC opens with, and all the code that
//!    function goes on to; or
//!  * a linker stub, for itself: it saves `r2` in the slot the ABI keeps for it,
//!    loads its target through `r2` from the image's own `.plt`, `.iplt`, `.got`
//!    or `.branch_lt` and jumps there. The save alone says only that `r2` is some
//!    module's base, and one image can carry another's code.
//!
//! The code is followed as raw words, because the walk stops at an instruction
//! it cannot decode and takes the function up again behind it. Jumps and the
//! switch cases the walk read are followed, calls are not, and a function that
//! an `.eh_frame` range states is taken whole. The code is not followed on into
//! the next function's entry, past an unconditional trap, nor past a call to an
//! address other code jumps to: the call may not return, and what follows it may
//! be another function's cold part. Nothing is followed into a body the rule
//! refused, or past an undecoded write of `r2`.

use std::collections::{BTreeSet, HashSet};

use object::{Object, ObjectSection};

use crate::entry::kuna_fdeinterior::scan_fde_bodies;

const NOP: u32 = 0x6000_0000;
/// `ori r2,r2,0`, which ends a dispatch group.
const GROUP_NOP: u32 = 0x6042_0000;
/// `ld r2,24(r1)` and `std r2,24(r1)`.
const RELOAD: u32 = 0xe841_0018;
const SAVE: u32 = 0xf841_0018;
const MTCTR_R12: u32 = 0x7d89_03a6;
const BCTR: u32 = 0x4e80_0420;
const BCTRL: u32 = 0x4e80_0421;
const BEQLR: u32 = 0x4d82_0020;

/// In no body the walk read.
const UNWALKED: u32 = u32::MAX;

/// What the walk found.
pub(super) struct Walked<'a> {
    /// The straight runs of each body, `(first, last, body)`.
    pub(super) runs: &'a [(u64, u64, u32)],
    /// `(from, to, call)`, sorted.
    pub(super) edges: &'a [(u64, u64, bool)],
    pub(super) funcs: &'a BTreeSet<u64>,
    pub(super) refused: &'a HashSet<u32>,
}

/// The instructions `r2` is known to reach at the TOC base.
pub(super) struct Reach {
    code: Code,
    known: Vec<bool>,
}

/// The words of an image's executable sections.
struct Code {
    /// `(address, index of the first word, words)`, by address.
    sections: Vec<(u64, usize, usize)>,
    words: Vec<u32>,
}

impl Code {
    fn new(file: &object::File) -> Self {
        let mut texts: Vec<(u64, &[u8])> = file
            .sections()
            .filter(|s| {
                let object::SectionFlags::Elf { sh_flags } = s.flags() else { return false };
                sh_flags & u64::from(object::elf::SHF_EXECINSTR) != 0 && s.address() & 3 == 0
            })
            .filter_map(|s| Some((s.address(), s.data().ok()?)))
            .collect();
        texts.sort_unstable();
        let (mut sections, mut words, mut end) = (Vec::new(), Vec::new(), 0);
        for (address, text) in texts {
            // Sections share no address in a linked image.
            if text.is_empty() || address < end {
                continue;
            }
            end = address.saturating_add(text.len() as u64);
            sections.push((address, words.len(), text.len() / 4));
            words.extend(text.chunks_exact(4).map(|b| {
                let b = [b[0], b[1], b[2], b[3]];
                if file.is_little_endian() { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) }
            }));
        }
        Self { sections, words }
    }

    fn index(&self, vma: u64) -> Option<usize> {
        let &(start, first, len) = self.sections[..self.sections.partition_point(|s| s.0 <= vma)].last()?;
        let i = usize::try_from((vma - start) / 4).ok()?;
        (i < len).then_some(first + i)
    }

    /// What to add to four times an index to get its address, in its section.
    fn bias(&self, i: usize) -> u64 {
        let section = self.sections[..self.sections.partition_point(|s| s.1 <= i)].last();
        section.map_or(0, |&(start, first, _)| start.wrapping_sub(4 * first as u64))
    }

    /// The words that come first behind a call, its reload and padding aside.
    fn behind_calls(&self) -> Vec<bool> {
        let mut call = false;
        let behind = |&w: &u32| {
            let was = call;
            if !matches!(w, NOP | GROUP_NOP | RELOAD) {
                call = matches!(w >> 26, 16 | 18 | 19) && w & 1 == 1;
            }
            was
        };
        self.words.iter().map(behind).collect()
    }

    /// The end of the linker stub at `i`: `std r2,24(r1)`, a load through `r2`
    /// of a word of `slots`, in one instruction or two, `mtctr` and `bctr`. GNU
    /// ld's stub for `__tls_get_addr` calls instead, behind a return of its own.
    fn stub(&self, i: usize, base: u64, slots: &[(u64, u64)]) -> Option<usize> {
        let word = |at: usize| self.words.get(at).copied().unwrap_or(0);
        let high = word(i + 1);
        // `addis r11,r2,ha` or `addis r12,r2,ha`.
        let (at, through, from) = match high >> 16 {
            0x3d62 | 0x3d82 => (i + 2, high >> 21 & 31, base.wrapping_add(low(high) << 16)),
            _ => (i + 1, 2, base),
        };
        let load = word(at);
        let to = from.wrapping_add(low(load & 0xfffc));
        let loads = load & 0xfc00_0003 == 0xe800_0000 && load >> 16 & 31 == through && load >> 21 & 31 == 12;
        let last = word(at + 2);
        let ends = last == BCTR || (last == BCTRL && i >= 4 && word(i - 4) == BEQLR);
        let jumps = word(at + 1) == MTCTR_R12 && ends;
        let stub = word(i) == SAVE && loads && jumps && slots.iter().any(|&(lo, hi)| lo <= to && to < hi);
        stub.then_some(at + 3)
    }
}

/// The low immediate of a global entry that forms the module's TOC base,
/// and whether it relies on the incoming r12 holding the entry address.
pub(super) fn entry_offset(high: u32, next: u32, vma: u64, base: u64) -> Option<(u64, bool)> {
    let (from, relative) = match high >> 16 {
        0x3c4c => (vma, true),
        0x3c40 => (0, false),
        _ => return None,
    };
    let lo = low(next);
    (next >> 16 == 0x3842 && from.wrapping_add(low(high) << 16).wrapping_add(lo) == base)
        .then_some((lo, relative))
}

impl Reach {
    pub(super) fn holds(&self, vma: u64) -> bool {
        self.code.index(vma).is_some_and(|i| self.known[i])
    }

    pub(super) fn new(file: &object::File, base: u64, walked: &Walked) -> Self {
        let code = Code::new(file);
        let functions = scan_fde_bodies(file);
        let mut body = vec![UNWALKED; code.words.len()];
        for &(first, last, id) in walked.runs {
            if let (Some(first), Some(last)) = (code.index(first), code.index(last)) {
                body[first..=last.max(first)].fill(id);
            }
        }
        // What nothing falls into.
        let mut entry = vec![false; code.words.len()];
        let called = walked.edges.iter().filter(|e| e.2).map(|e| e.1);
        let stated = functions.iter().map(|f| f.0);
        for i in walked.funcs.iter().copied().chain(called).chain(stated).filter_map(|vma| code.index(vma)) {
            entry[i] = true;
        }
        let behind_calls = code.behind_calls();
        let mut work = Vec::new();
        for &(start, first, len) in &code.sections {
            for i in first..first + len {
                let vma = start.wrapping_add(4 * (i - first) as u64);
                let next = code.words.get(i + 1).copied().unwrap_or(0);
                if entry_offset(code.words[i], next, vma, base).is_some() {
                    work.push(i + 2);
                }
                let Some((to, call)) = branch(code.words[i], vma) else { continue };
                let Some(to) = code.index(to) else { continue };
                let elsewhere = body[i] == UNWALKED || body[i] != body[to];
                entry[to] |= (call && to != i + 1) || (elsewhere && behind_calls[to]);
            }
            if let Some(entry) = entry.get_mut(first) {
                *entry = true;
            }
        }
        let refuses = |i: usize| walked.refused.contains(&body[i]);
        let mut known = vec![false; code.words.len()];
        let mut whole = vec![false; functions.len()];
        while let Some(mut i) = work.pop() {
            let bias = code.bias(i);
            while let Some(&w) = code.words.get(i) {
                if known[i] || refuses(i) || (body[i] == UNWALKED && (w == 0 || writes_r2(w))) {
                    break;
                }
                known[i] = true;
                let vma = bias.wrapping_add(4 * i as u64);
                if let Some(f) = functions.partition_point(|f| f.0 <= vma).checked_sub(1) {
                    let (start, end) = functions[f];
                    let end = functions.get(f + 1).map_or(end, |next| end.min(next.0));
                    if vma < end && !std::mem::replace(&mut whole[f], true) {
                        work.extend((start..end).step_by(4).map_while(|vma| code.index(vma)));
                    }
                }
                let jump = branch(w, vma).filter(|&(_, call)| !call);
                work.extend(jump.and_then(|(to, _)| code.index(to)));
                // `blr` and `bctr`, conditional ones too.
                let through = w >> 26 == 19 && matches!(w >> 1 & 0x3ff, 16 | 528) && w & 1 == 0;
                if through {
                    let from = walked.edges.partition_point(|e| e.0 < vma);
                    let cases = walked.edges[from..].iter().take_while(|e| e.0 == vma && !e.2);
                    work.extend(cases.filter_map(|e| code.index(e.1)));
                }
                let always = w >> 26 == 18 || w >> 21 & 0x14 == 0x14;
                if traps(w) || always && (through || jump.is_some()) {
                    break;
                }
                i += 1;
                if w >> 26 == 1 {
                    // A prefixed instruction. A function with a TOC pointer has
                    // no pc-relative one.
                    if w & 0x0010_0000 != 0 || code.words.get(i).is_none_or(|&w| writes_r2(w)) {
                        break;
                    }
                    i += 1;
                }
                if entry.get(i) == Some(&true) {
                    break;
                }
            }
        }
        let slots: Vec<(u64, u64)> = [".plt", ".iplt", ".got", ".branch_lt"]
            .iter()
            .filter_map(|name| file.section_by_name(name))
            .map(|s| (s.address(), s.address().saturating_add(s.size())))
            .collect();
        for i in 0..code.words.len() {
            if let Some(end) = code.stub(i, base, &slots).filter(|_| !refuses(i)) {
                known[i..end].fill(true);
            }
        }
        Self { code, known }
    }
}

/// The low half of an instruction, sign extended.
fn low(w: u32) -> u64 {
    i64::from(w as u16 as i16) as u64
}

/// Where a relative branch at `vma` goes, and whether it is a call.
fn branch(w: u32, vma: u64) -> Option<(u64, bool)> {
    let offset = match w >> 26 {
        16 => low(w & 0xfffc),
        18 => i64::from(((w & 0x03ff_fffc) << 6) as i32 >> 6) as u64,
        _ => return None,
    };
    (w & 2 == 0).then_some((vma.wrapping_add(offset), w & 1 == 1))
}

/// Does it always trap (`trap`, `twui r0,0`)?
fn traps(w: u32) -> bool {
    let always = w >> 21 & 31 == 31;
    always && (matches!(w >> 26, 2 | 3) || (w >> 26 == 31 && matches!(w >> 1 & 0x3ff, 4 | 68)))
}

/// May an instruction the walk did not decode write `r2`? A store of `r2`
/// other than the ABI's save counts too.
fn writes_r2(w: u32) -> bool {
    let (op, rt, ra) = (w >> 26, w >> 21 & 31, w >> 16 & 31);
    !matches!(w, GROUP_NOP | RELOAD | SAVE)
        && !matches!(op, 16 | 18 | 19)
        && (rt == 2 || (ra == 2 && matches!(op, 20..=31)))
}
