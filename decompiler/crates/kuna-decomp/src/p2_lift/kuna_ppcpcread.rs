//! Follow canonical PowerPC PC reads into a body owned by the current function.
//!
//! `bcl 20,31,target` is the ISA's PC-read form. Branching to the next
//! instruction cannot be a call. Skipping one to three literal words is a PC read
//! only when the code at the destination reads them via LR and cannot
//! return to them. The LR read and literal load each have their own
//! scheduling window. A returning helper may load the same word, even
//! at the very end of the load window.
use crate::{context::OpId, funcdata::Funcdata};
use kuna_base::address::Address;

/// The longest inline literal a PC read branches over, in bytes after the `bcl`.
const MAX_SKIP: u64 = 12;
/// How many instructions the LR read may be scheduled after the target.
const LR_READ_WINDOW: usize = 32;
/// How many instructions after the LR read are searched for the literal load.
const LITERAL_LOAD_WINDOW: usize = 32;
const MFLR: u32 = 0x7c08_02a6;
const MTLR: u32 = 0x7c08_03a6;
const LR_MOVE_MASK: u32 = 0xfc1f_ffff;

pub(crate) fn is_pc_capture(
    fd: &Funcdata,
    op: OpId,
    language: &str,
    bodies: &[(u64, u64)],
    known: impl Fn(&Address) -> bool,
) -> bool {
    let Some(o) = fd.obank().get(op) else {
        return false;
    };
    let Some(dest) = o.get_in(0).and_then(|v| fd.vbank().get(v)) else {
        return false;
    };
    let site = o.get_addr();
    let entry = fd.get_address().get_offset();
    let n = bodies.partition_point(|&(start, _)| start <= entry);
    let Some(&(start, end)) = n.checked_sub(1).and_then(|i| bodies.get(i)) else {
        return false;
    };
    if entry != start
        || site.get_offset() < start
        || site.get_offset() >= end
        || dest.get_offset().saturating_sub(site.get_offset()) < 4
        || dest.get_offset() - site.get_offset() > 4 + MAX_SKIP
        || dest.get_offset() >= end
        || dest.get_space().get_index() != site.get_space().unwrap().get_index()
        || known(dest.get_addr())
    {
        return false;
    }
    if !word_at(fd, site).is_some_and(|w| w & 0xffff_0003 == 0x429f_0001) {
        return false;
    }
    let target = dest.get_addr();
    let skip = target.get_offset() - site.get_offset() - 4;
    if skip == 0 {
        return true;
    }
    let space = dest.get_space();
    if !ppc32(language, space.get_addr_size() as i32) {
        return loads_literal(fd, target, (start, end), skip).unwrap_or(true);
    }
    // Ordinary code calls or jumps away after its load. Only a path that
    // is still open at the end of the window needs the search below.
    if loads_literal(fd, target, (start, end), skip) == Some(true) {
        return true;
    }
    let read = |pc| {
        if pc < start || pc > end - 4 || (site.get_offset()..target.get_offset()).contains(&pc) {
            return None;
        }
        word_at(fd, &Address::new(space.clone(), pc))
    };
    let entry_at = |pc| known(&Address::new(space.clone(), pc));
    let Some(load) = literal_load(&read, target.get_offset(), skip, &entry_at) else {
        return false;
    };
    // A single full-word load can name a linker table. Otherwise we
    // must rule out a helper that resumes at the loaded instruction.
    (skip == 4 && load & 0xfc00_ffff == 0x8000_0000 && linker_word(fd, &(site + 4)))
        || no_resume(&read, target.get_offset(), &entry_at)
}

/// PPC32 PIC code loads the displacement to the GOT, or the encoding
/// of a branch into the dynamic table. Neither supplies an executable
/// continuation. A branch to code can be a real helper's continuation.
fn linker_word(fd: &Funcdata, at: &Address) -> bool {
    let Some(word) = word_at(fd, at) else { return false };
    let arch = fd.get_arch();
    let Some(image) = arch.loader.as_ref().and_then(|l| l.try_borrow().ok()) else {
        return false;
    };
    let (name, addr) = if word >> 26 == 0 && word & !1 != 0x200 {
        // Reserved primary opcode (excluding attn).
        (".got", at.get_offset() + u64::from(word))
    } else if word & 0xfc00_0003 == 0x4800_0000 {
        let dest = branch(at.get_offset(), word);
        if !image
            .backing_segment_flags(dest)
            .is_some_and(|flags| flags & kuna_sleigh::loadimage::section_flags::DATA != 0)
        {
            return false;
        }
        (".dynamic", dest)
    } else {
        return false;
    };
    image
        .kuna_section_names()
        .iter()
        .any(|(start, size, section)| section == name && addr.wrapping_sub(*start) < *size)
}

fn ppc32(language: &str, address_size: i32) -> bool {
    address_size == 4 && language.split(':').nth(2) == Some("32")
}

fn literal_load(
    read: &impl Fn(u64) -> Option<u32>,
    target: u64,
    skip: u64,
    known: impl Fn(u64) -> bool,
) -> Option<u32> {
    // Search for a use of this particular link address. A second mflr
    // supplies another base but does not restart the load window.
    let mut left = LR_READ_WINDOW;
    let mut bases = 0u32;
    let mut at = target;
    let mut original_link = true;
    let mut first = true;
    while left > 0 {
        left -= 1;
        let word = read(at)?;
        let rt = word >> 21 & 31;
        let ra = word >> 16 & 31;
        if word & LR_MOVE_MASK == MFLR && original_link {
            if first {
                first = false;
                left = LITERAL_LOAD_WINDOW;
            }
            bases |= 1 << rt;
        } else if word & LR_MOVE_MASK == MTLR {
            original_link = bases & (1 << rt) != 0;
            if bases == 0 {
                return None;
            }
        } else if bases & (1 << ra) != 0 && is_load_from(word, ra, skip) {
            return Some(word);
        } else if leaves_path(word) || word >> 26 == 16 && word & 2 != 0 {
            return None;
        } else if bases != 0 {
            let mut regs = bases;
            while regs != 0 {
                let r = regs.trailing_zeros();
                if writes_gpr(word, r) {
                    bases &= !(1 << r);
                }
                regs &= regs - 1;
            }
        }
        at = if word & 3 == 0
            && (word >> 26 == 18 || word >> 26 == 16 && (word >> 21 & 20 == 20 || shared(read, at, word)))
        {
            let dest = branch(at, word);
            if known(dest) {
                return None;
            }
            dest
        } else {
            at + 4
        };
    }
    None
}

/// The taken edge skips another PC read to the same target.
fn shared(read: &impl Fn(u64) -> Option<u32>, at: u64, word: u32) -> bool {
    let dest = branch(at, word);
    (8..=16)
        .step_by(4)
        .any(|delta| dest > at + delta && read(dest - delta) == Some(0x429f_0001 | delta as u32))
}

fn branch(at: u64, word: u32) -> u64 {
    let offset = if word >> 26 == 18 {
        ((word & 0x03ff_fffc) << 6) as i32 >> 6
    } else {
        (word & 0xfffc) as i16 as i32
    };
    at.wrapping_add_signed(i64::from(offset))
}

/// Preserve the call if a path may execute the skipped instructions.
/// A register written after the link was made might hold a copy, even
/// through arithmetic. Only a clean load can disprove a previous copy.
/// An unknown store may alias any reload.
#[derive(Clone, Copy, PartialEq)]
struct Link {
    written: u32,
    live: bool,
    first: i32,
    end: i32,
}

impl Link {
    fn step(&mut self, w: u32) {
        let (op, rt, ra, xo) = (w >> 26, w >> 21 & 31, w >> 16 & 31, w >> 1 & 1023);
        if w & LR_MOVE_MASK == MTLR {
            self.live = self.written & (1 << rt) != 0;
            return;
        }
        if op == 24 && w as u16 == 0 || op == 31 && xo == 444 && w >> 11 & 31 == rt {
            // ori rD,rS,0 (including nop) or mr rD,rS.
            self.written = (self.written & !(1 << ra)) | ((self.written >> rt & 1) << ra);
            return;
        }
        let stores = match op {
            36..=39 | 44 | 45 => 1 << rt,
            47 => u32::MAX << rt,
            31 if matches!(xo, 150 | 151 | 183 | 215 | 247 | 407 | 439 | 662 | 918) => 1 << rt,
            31 if matches!(xo, 661 | 725) => u32::MAX,
            _ => 0,
        };
        let slot = i32::from(w as i16);
        let fixed = ra == 1 && self.written & 2 == 0;
        if stores & self.written != 0 {
            if op != 31 && fixed {
                let size = if op == 47 { 4 * (32 - rt as i32) } else { 4 };
                self.first = self.first.min(slot);
                self.end = self.end.max(slot + size);
            } else {
                self.first = i32::MIN;
                self.end = i32::MAX;
            }
        }
        if op == 32 && fixed && (slot + 4 <= self.first || self.end <= slot) {
            self.written &= !(1 << rt);
        } else if op == 46 {
            self.written |= u32::MAX << rt;
        } else if op == 31 && matches!(xo, 533 | 597) {
            // An unknown count can leave a copy untouched. Without
            // a spill the load cannot introduce another copy.
            if self.first < self.end {
                for reg in 0..32 {
                    if writes_gpr(w, reg) {
                        self.written |= 1 << reg;
                    }
                }
            }
        } else {
            for reg in [rt, ra] {
                if writes_gpr(w, reg) {
                    self.written |= 1 << reg;
                }
            }
        }
    }
}

/// Share a bound across taken edges, fall-through and loop back edges.
/// Unresolved exits or exhaustion keep the call.
fn no_resume(read: &impl Fn(u64) -> Option<u32>, target: u64, known: &impl Fn(u64) -> bool) -> bool {
    use std::collections::btree_map::Entry;
    let start = Link {
        written: 0,
        live: true,
        first: i32::MAX,
        end: i32::MIN,
    };
    let mut seen = std::collections::BTreeMap::new();
    let mut work = vec![(target, start)];
    let mut budget = 4096;
    while let Some((mut at, mut state)) = work.pop() {
        loop {
            if budget == 0 {
                return false;
            }
            budget -= 1;
            match seen.entry(at) {
                Entry::Vacant(v) => {
                    v.insert(state);
                }
                Entry::Occupied(mut o) => {
                    let old = o.get_mut();
                    let before = *old;
                    old.live |= state.live;
                    old.written |= state.written;
                    old.first = old.first.min(state.first);
                    old.end = old.end.max(state.end);
                    if *old == before {
                        break;
                    }
                    state = *old;
                }
            }
            let Some(w) = read(at) else { return false };
            let op = w >> 26;
            let xo = w >> 1 & 1023;
            let always = op == 18 || w >> 21 & 20 == 20;
            if op == 19 && xo == 16 {
                if state.live || w & 1 != 0 {
                    return false;
                }
                if always {
                    break;
                }
            } else if op == 19 && matches!(xo, 18 | 38 | 39 | 50 | 51 | 528 | 560) {
                return false;
            } else if op == 16 || op == 18 {
                let dest = branch(at, w);
                if w & 2 != 0 || known(dest) {
                    return false;
                }
                if w & 1 != 0 {
                    // A nearby linked branch may itself be a call. Only
                    // follow a second proven read. Check returns through
                    // either incoming link at the join.
                    if w & 0xffff_0003 != 0x429f_0001
                        || !(4..=4 + MAX_SKIP).contains(&dest.wrapping_sub(at))
                        || dest != at + 4 && literal_load(read, dest, dest - at - 4, known).is_none()
                    {
                        return false;
                    }
                    state.live = true;
                }
                work.push((dest, state));
                if always {
                    break;
                }
            } else {
                state.step(w);
            }
            at += 4;
        }
    }
    true
}

/// A return, call, CTR/TAR jump, absolute branch, system call or trap.
fn leaves_path(word: u32) -> bool {
    let (op, xo) = (word >> 26, (word >> 1) & 0x3ff);
    matches!(op, 3 | 17)
        || op == 18 && word & 3 != 0
        || op == 16 && word & 1 != 0
        || op == 19 && matches!(xo, 16 | 528 | 560)
        || op == 31 && xo == 4
}

/// A D-form load based on `reg` whose displacement lies within `skip` bytes.
fn is_load_from(word: u32, reg: u32, skip: u64) -> bool {
    matches!(word >> 26, 32..=35 | 40..=43 | 48..=51)
        && reg != 0
        && (word >> 16) & 31 == reg
        && u64::try_from(word as u16 as i16).is_ok_and(|disp| disp < skip)
}

/// Whether `word` may write general register `reg`; unlisted forms are assumed to
/// write both register fields.
fn writes_gpr(word: u32, reg: u32) -> bool {
    let (op, rt, ra, xo) = (word >> 26, (word >> 21) & 31, (word >> 16) & 31, (word >> 1) & 0x3ff);
    match op {
        3 | 10 | 11 | 16..=19 | 36 | 38 | 44 | 47 | 48 | 50 | 52 | 54 | 59 | 63 => false,
        37 | 39 | 45 | 49 | 51 | 53 | 55 => ra == reg,
        7 | 8 | 12..=15 | 32 | 34 | 40 | 42 => rt == reg,
        46 => rt <= reg,
        31 if matches!(
            xo,
            0 | 4 | 32 | 150 | 151 | 215 | 407 | 467 | 661..=663 | 725 | 727 | 918 | 983
        ) =>
        {
            false
        }
        31 if matches!(xo, 339 | 371) => rt == reg,
        31 if matches!(xo, 183 | 247 | 439 | 695 | 759) => ra == reg,
        // lfsux and lfdux write an FPR and update RA. Leave reserved forms to the fallback.
        31 if matches!(xo, 567 | 631) && ra != 0 && word & 1 == 0 => ra == reg,

        21 | 24 | 28 => ra == reg,
        31 if matches!(xo, 316 | 444) => ra == reg,
        31 if matches!(xo, 40 | 266) => rt == reg,
        31 if matches!(xo, 23 | 87) && word & 1 == 0 => rt == reg,
        31 if xo == 597 && word & 1 == 0 => {
            let count = (word >> 11) & 31;
            let len = if count == 0 { 8 } else { count.div_ceil(4) };
            (ra != 0 && (ra.wrapping_sub(rt) & 31) < len) || (reg.wrapping_sub(rt) & 31) < len
        }
        31 if matches!(xo, 533 | 597) => true,
        _ => rt == reg || ra == reg,
    }
}

// Keep the original conservative treatment for wide targets.
fn writes_wide_gpr(word: u32, reg: u32) -> bool {
    let (op, xo) = (word >> 26, (word >> 1) & 1023);
    if op == 31 && xo == 597 {
        return true;
    }
    if matches!(op, 21 | 24 | 28) || op == 31 && (matches!(xo, 23 | 40 | 87 | 266 | 316 | 444)) {
        return word >> 21 & 31 == reg || word >> 16 & 31 == reg;
    }
    writes_gpr(word, reg)
}

/// The fall-through path from `target` reads LR before anything could consume or
/// replace it, then loads one of the `skip` bytes after the `bcl` through the
/// register that read. `None` when the window ends after the load, which leaves
/// the return unseen.
fn loads_literal(fd: &Funcdata, target: &Address, body: (u64, u64), skip: u64) -> Option<bool> {
    let mut path = FallThrough {
        fd,
        pc: Some(target.clone()),
        body,
    };
    for word in path.by_ref().take(LR_READ_WINDOW) {
        if word & LR_MOVE_MASK == MFLR {
            return reads_skipped_word(path.take(LITERAL_LOAD_WINDOW), (word >> 21) & 31, skip);
        }
        if leaves_path(word) || word & LR_MOVE_MASK == MTLR {
            return Some(false);
        }
    }
    Some(false)
}

/// After `mflr reg`: a load through `reg` reads a skipped word before `reg` may be
/// overwritten or the path leaves, and LR is neither set from `reg` nor returned
/// through before another register restores it.
fn reads_skipped_word(path: impl Iterator<Item = u32>, reg: u32, skip: u64) -> Option<bool> {
    let (mut loaded, mut restored) = (false, false);
    for word in path {
        if word & LR_MOVE_MASK == MTLR {
            if (word >> 21) & 31 == reg {
                return Some(false);
            }
            restored = true;
        } else if !loaded && is_load_from(word, reg, skip) {
            loaded = true;
        } else if leaves_path(word) {
            return Some(loaded && (restored || !(word >> 26 == 19 && (word >> 1) & 0x3ff == 16)));
        } else if !loaded && writes_wide_gpr(word, reg) {
            return Some(false);
        }
        if loaded && restored {
            return Some(true);
        }
    }
    (!loaded).then_some(false)
}

/// Instruction words on the fall-through path inside `body`, following direct
/// relative branches and ending at an absolute or CTR/TAR jump.
struct FallThrough<'a> {
    fd: &'a Funcdata,
    pc: Option<Address>,
    body: (u64, u64),
}

impl Iterator for FallThrough<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        let pc = self.pc.take()?;
        if pc.get_offset() < self.body.0 || pc.get_offset() >= self.body.1 {
            return None;
        }
        let word = word_at(self.fd, &pc)?;
        let (op, xo, link) = (word >> 26, (word >> 1) & 0x3ff, word & 1 != 0);
        self.pc = if op == 18 && word & 3 == 0 {
            Some(&pc + i64::from(((word & 0x03ff_fffc) << 6) as i32 >> 6))
        } else if !link && (op == 18 || op == 19 && matches!(xo, 528 | 560)) {
            None
        } else {
            Some(&pc + 4)
        };
        Some(word)
    }
}

pub(super) fn word_at(fd: &Funcdata, at: &Address) -> Option<u32> {
    let mut bytes = [0; 4];
    fd.get_arch().loader_fill(&mut bytes, at).ok()?;
    Some(if at.get_space()?.is_big_endian() {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(words: &[u32]) -> bool {
        let read = |at: u64| words.get(at.checked_sub(8)? as usize / 4).copied();
        literal_load(&read, 8, 4, |_| false).is_some() && no_resume(&read, 8, &|_| false)
    }

    const READ: u32 = 0x7d28_02a6; // mflr r9
    const LOAD: u32 = 0x8069_0000; // lwz r3,0(r9)
    const RESTORE: u32 = 0x7c08_03a6; // mtlr r0
    const RETURN: u32 = 0x4e80_0020;

    #[test]
    fn a_branch_can_only_share_a_non_returning_read() {
        let body = [0x4182_000c, 0x429f_0009, 9, READ, LOAD, RESTORE, RETURN];
        assert!(capture(&body));
        assert!(!capture(&body[..5]));
        assert!(!capture(&[0x4182_000c, 0x429f_0009, 9, READ, LOAD, RETURN]));
        assert!(!capture(&[
            0x4182_000c,
            0x429f_0009,
            9,
            READ,
            LOAD,
            0x4182_0008,
            RESTORE,
            RETURN
        ]));
        assert!(!capture(&[0x4800_0000, READ, LOAD, RESTORE, RETURN]));
        let read = |at: u64| body.get(at.checked_sub(8)? as usize / 4).copied();
        assert!(literal_load(&read, 8, 4, |at| at == 20).is_none());
    }

    #[test]
    fn returning_call_keeps_a_nonvolatile_copy() {
        // mflr r30; lwz r3,0(r30); bl callee; mtlr r30; blr
        assert!(!capture(&[0x7fc8_02a6, 0x807e_0000, 0x4800_0011, 0x7fc8_03a6, RETURN]));
    }

    #[test]
    fn indirect_spills_can_alias_the_reload() {
        // stwx r9,0,r1 or mr r8,r1; stw r9,0(r8). Reload into r9.
        for spill in [&[0x7d20_092e][..], &[0x7c28_0b78, 0x9128_0000]] {
            assert!(!capture(
                &[&[READ, LOAD][..], spill, &[0x8121_0000, 0x7d28_03a6, RETURN]].concat()
            ));
        }
    }

    #[test]
    fn conditional_exits_still_reach_the_return() {
        for exit in [0x0c83_0000, 0x4d82_0420, 0x4182_0008] {
            // tweqi, beqctr, beq
            assert!(!capture(&[READ, LOAD, exit, RETURN, RESTORE, RETURN]));
        }
    }

    #[test]
    fn a_nop_preserves_the_saved_caller_link() {
        assert!(capture(&[READ, LOAD, 0x6000_0000, RESTORE, RETURN]));
    }

    #[test]
    fn reading_back_a_saved_link_provides_a_new_base() {
        // mflr r8; mtlr r8; li r8,0; mflr r9
        assert!(capture(&[
            0x7d08_02a6,
            0x7d08_03a6,
            0x3900_0000,
            READ,
            LOAD,
            RESTORE,
            RETURN
        ]));
        assert!(!capture(&[0x7d08_02a6, RESTORE, READ, LOAD, RESTORE, RETURN]));
    }

    #[test]
    fn reconverging_paths_share_the_work_budget() {
        let mut body = vec![READ, LOAD];
        body.extend(std::iter::repeat_n(0x4182_0008, 100));
        body.extend([0x6063_0000, RESTORE, RETURN]);
        assert!(capture(&body));
    }

    #[test]
    fn wide_targets_keep_their_existing_source_guard() {
        let path = [0x6128_0001, LOAD, 0x7d28_4b78, 0x7d08_03a6, RETURN];
        assert_eq!(reads_skipped_word(path.into_iter(), 9, 4), Some(false));
    }

    #[test]
    fn a_return_can_go_through_ctr() {
        assert!(!capture(&[0x7d08_02a6, READ, LOAD, 0x7d29_03a6, 0x4e80_0420]));
    }

    #[test]
    fn a_nearby_call_can_return_to_an_outer_restore() {
        assert!(!capture(&[READ, LOAD, 0x429f_000d, 0x7d28_03a6, RETURN, RETURN]));
    }

    #[test]
    fn a_store_through_an_unknown_pointer_may_alias_the_stack() {
        assert!(!capture(&[READ, LOAD, 0x9128_0008, 0x8121_0008, 0x7d28_03a6, RETURN]));
    }

    #[test]
    fn a_short_runtime_string_load_may_spare_the_base() {
        assert!(!capture(&[READ, LOAD, 0x7c85_342a, 0x7d28_03a6, RETURN]));
    }

    #[test]
    fn an_indexed_reload_can_restore_the_link() {
        assert!(!capture(&[
            READ,
            LOAD,
            0x9121_0000,
            0x3920_0000,
            0x7d21_506e,
            0x7d28_03a6,
            RETURN
        ]));
    }

    #[test]
    fn saving_the_last_two_gprs_does_not_spill_r9() {
        assert!(capture(&[READ, LOAD, 0xbfc1_fff8, 0x8001_0014, RESTORE, RETURN]));
    }

    #[test]
    fn a_direct_branch_can_resume_without_using_lr() {
        // The branch at 28 targets the skipped instruction at 4.
        assert!(!capture(&[READ, LOAD, 0x7d28_03a6, 0x3920_0000, RESTORE, 0x4bff_ffe8]));
    }

    #[test]
    fn truncated_addresses_do_not_narrow_the_gprs() {
        assert!(!ppc32("PowerPC:BE:64:64-32addr:gcc", 4));
        assert!(ppc32("PowerPC:BE:32:default:gcc", 4));
        assert!(ppc32("PowerPC:LE:32:default:gcc", 4));
    }

    #[test]
    fn interrupt_returns_do_not_reach_the_next_epilogue() {
        assert!(!capture(&[READ, LOAD, 0x7d3a_03a6, 0x4c00_0064, RESTORE, RETURN]));
    }

    #[test]
    fn only_a_disjoint_stack_reload_is_clean() {
        assert!(capture(&[READ, LOAD, 0x9121_0008, 0x8001_0004, RESTORE, RETURN]));
        assert!(!capture(&[READ, LOAD, 0x9121_0008, 0x8001_0008, RESTORE, RETURN]));
    }

    #[test]
    fn a_register_copy_preserves_the_caller_link() {
        assert!(capture(&[READ, LOAD, 0x7d80_6378, RESTORE, RETURN])); // mr r0,r12
        assert!(!capture(&[READ, LOAD, 0x7d20_4b78, RESTORE, RETURN])); // mr r0,r9
    }

    #[test]
    fn the_next_instruction_can_read_a_new_pc() {
        assert!(capture(&[READ, LOAD, 0x429f_0005, RESTORE, RETURN]));
    }

    #[test]
    fn a_runtime_string_load_cannot_load_an_unspilled_link() {
        assert!(capture(&[READ, LOAD, 0x7d03_342a, 0x7d88_03a6, RETURN]));
    }
}
