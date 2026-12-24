//! (kuna) `regoffset` — on MIPS a constant beside a register is a displacement
//! only where the register is proven not to hold page 0 of the GOT.
//!
//! Position-independent MIPS code reaches what its own image defines in two
//! instructions: it loads the 64 KiB page of the address from the GOT and adds
//! the signed low half.
//!
//! ```text
//! 0x16c8  lw    t9,-32732(gp)   ; the page of deregister_tm_clones, 0
//! 0x16cc  addiu t9,t9,0x1600    ; deregister_tm_clones
//! ```
//!
//! The page of an address below 0x8000 is 0, where a shared object or a PIE
//! keeps its first functions and, when it is small, its strings. The low half
//! is then the address itself, although it is added to a register, so
//! [`super::kuna_regoffset`] cannot call it a displacement from the instruction
//! alone.
//!
//! The rows are therefore filed, and [`Pages::displaced`] withdraws after the
//! walk the ones it can prove: it follows the base register back over every
//! edge into the instruction and wants each value that reaches it to come from
//! something else. That is a register the function was entered with, a constant,
//! the global or the stack pointer, or a load whose displacement is not that of
//! a GOT entry holding page 0, whatever its base (n32 and n64 leaf functions
//! compute `$gp` in any register). A sum follows both of its registers, and a
//! call is taken to leave every register alone. A value reloaded from the stack,
//! at an offset from its pointer or through an address computed from it, may be
//! a spilled page, and an edge out of code the walk did not decode may carry one,
//! so both keep the row, as does whatever else is not understood.
//!
//! Every row stays in an image whose GOT is not found or not the only one, or
//! whose code is not plain MIPS I to MIPS64r5 ([`Pages::new`]).

use std::collections::{BTreeSet, HashMap, HashSet};

use super::kuna_poolref::PoolImage;

/// How many register values one proof follows.
const MAX_STATES: usize = 1 << 14;

/// The registers no page is ever in: `$zero`, `$gp`, `$sp`.
const NEVER: [u32; 3] = [0, 28, 29];
const SP: u32 = 29;
const FP: u32 = 30;
/// `jr $ra`.
const RETURN: u32 = 0x03e0_0008;

/// What the walk found out about the image's code.
pub(super) struct Walk<'a> {
    /// The instructions decoded; one with a delay slot is one entry.
    pub(super) decoded: &'a HashSet<u64>,
    /// The function entries.
    pub(super) funcs: &'a BTreeSet<u64>,
    /// The executable ranges.
    pub(super) exec: &'a [(u64, u64)],
    /// Every jump and call filed, as `(from, to)`.
    pub(super) flows: &'a [(u64, u64)],
}

/// The GOT entries of a MIPS image that hold page 0, and its code.
pub(super) struct Pages<'a> {
    code: &'a PoolImage<'a>,
    little_endian: bool,
    /// Their displacements from `$gp`.
    slots: HashSet<i16>,
}

/// The words of the executable ranges and the edges between them.
struct Code {
    /// Each range's start, its words up to one the file has no bytes for, and
    /// what is known of them.
    ranges: Vec<(u64, Vec<(u32, u8)>)>,
    /// The branches to each address.
    jumps: HashMap<u64, Vec<u64>>,
    /// The function entries nothing reaches from the code before them.
    entries: BTreeSet<u64>,
    /// The computed jumps with no known target, by the function they are in.
    unread: HashMap<u64, Vec<u64>>,
}

/// The walk decoded the word, itself or in a delay slot.
const RAN: u8 = 1;
/// [`Code::jumps`] has the word.
const JUMPED: u8 = 2;
/// [`Code::entries`] has the word.
const ENTRY: u8 = 4;
/// What looks like a branch in bytes the walk left alone goes to the word.
const UNSEEN: u8 = 8;

/// What an instruction leaves in a register.
enum Def {
    /// The values these registers had before it.
    From([u32; 2]),
    /// A word from the address in this register, no page unless it was spilled.
    Loaded(u32),
    /// Something that is no page.
    Other,
    /// A page 0, or something unknown.
    Maybe,
}

impl<'a> Pages<'a> {
    /// `None` where nothing can be proven: the GOT is not found, a second one
    /// may exist, or the code holds an encoding this module does not read.
    pub(super) fn new(view: &dyn crate::kuna_imageview::ImageView, code: Option<&'a PoolImage<'a>>) -> Option<Self> {
        let file = view.object()?;
        if !crate::loader::kuna_mipsgot::is_plain_mips(file) {
            return None;
        }
        let slots = crate::loader::kuna_mipsgot::zero_page_displacements(file)?;
        Some(Pages { code: code?, little_endian: view.is_little_endian(), slots: slots.into_iter().collect() })
    }

    /// The rows of `held`, as `(instruction, constant)`, whose constant is a
    /// displacement from something that is not page 0.
    pub(super) fn displaced(&self, held: &[(u64, u64)], walk: &Walk) -> HashSet<(u64, u64)> {
        // With no page 0 in the GOT, no register holds one.
        if self.slots.is_empty() || held.is_empty() {
            return held.iter().copied().collect();
        }
        let code = Code::new(self, walk);
        let mut known = HashMap::new();
        let mut displaced = |&(vma, value): &(u64, u64)| {
            code.base(vma, value).is_some_and(|(at, base)| self.proven(at, base, &code, &mut known))
        };
        held.iter().copied().filter(|row| displaced(row)).collect()
    }

    /// Is every value `base` can have before `at` something else than page 0?
    /// `known` has the values already shown to be, a bit each by address.
    fn proven(&self, at: u64, base: u32, code: &Code, known: &mut HashMap<u64, u64>) -> bool {
        // The last field asks instead whether the register may point into the
        // frame: a frame past 32 KiB spills through an address in a register.
        let mut seen: HashMap<u64, u64> = HashMap::new();
        let mut states = 0;
        let mut queue = vec![(at, base, false)];
        let mut before = Vec::new();
        while let Some((at, reg, address)) = queue.pop() {
            if address && (reg == SP || reg == FP) {
                return false;
            }
            let bit = 1 << (reg + 32 * u32::from(address));
            if NEVER.contains(&reg) || known.get(&at).is_some_and(|bits| bits & bit != 0) {
                continue;
            }
            let bits = seen.entry(at).or_insert(0);
            if *bits & bit != 0 {
                continue;
            }
            *bits |= bit;
            states += 1;
            before.clear();
            if states > MAX_STATES || code.before(at, &mut before).is_none() {
                return false;
            }
            for &(at, runs) in &before {
                let Some(w) = code.word(at) else { return false };
                match if runs { self.leaves(w, reg) } else { Def::From([reg, 0]) } {
                    Def::From(regs) => queue.extend(regs.map(|r| (at, r, address))),
                    Def::Loaded(from) if !address => queue.push((at, from, true)),
                    Def::Maybe if !(address && loads(w)) => return false,
                    _ => {}
                }
            }
        }
        for (at, bits) in seen {
            *known.entry(at).or_insert(0) |= bits;
        }
        true
    }

    /// What the instruction `w` leaves in the register `reg`.
    fn leaves(&self, w: u32, reg: u32) -> Def {
        let (op, rs, rt, rd) = (w >> 26, field(w, 21), field(w, 16), field(w, 11));
        let same = Def::From([reg, 0]);
        match op {
            // lw, ld, lwu
            0x23 | 0x37 | 0x27 if rt == reg && self.slots.contains(&(w as u16 as i16)) => Def::Maybe,
            // The same, their unaligned halves, sc and scd.
            0x1a | 0x1b | 0x22 | 0x23 | 0x26 | 0x27 | 0x37 | 0x38 | 0x3c if rt == reg => {
                if rs == SP || rs == FP { Def::Maybe } else { Def::Loaded(rs) }
            }
            // Loads narrower than a page, ll and lld.
            0x20 | 0x21 | 0x24 | 0x25 | 0x30 | 0x34 if rt == reg => Def::Other,
            // addi, addiu, daddi, daddiu
            0x08 | 0x09 | 0x18 | 0x19 if rt == reg => Def::From([rs, 0]),
            // slti, sltiu, andi, ori, xori, lui
            0x0a..=0x0f if rt == reg => Def::Other,
            0 => match w & 0x3f {
                // Jumps, traps, sync and what writes hi and lo.
                0x08 | 0x09 | 0x0c | 0x0d | 0x0f | 0x11 | 0x13 | 0x18..=0x1f | 0x30..=0x36 => same,
                _ if rd != reg => same,
                // movf, movt, movz, movn keep the old value or take another.
                0x01 | 0x0a | 0x0b => Def::From([rs, reg]),
                // Sums, differences, `or`, `and`, lsa and dlsa.
                0x05 | 0x15 | 0x20..=0x25 | 0x2c..=0x2f => Def::From([rs, rt]),
                // A shift by nothing, and the halves of a zero extension.
                0x00 | 0x02 | 0x03 | 0x38 | 0x3a..=0x3c | 0x3e | 0x3f if field(w, 6) == 0 => Def::From([rt, 0]),
                _ => Def::Other,
            },
            // Moves out of a coprocessor.
            0x10..=0x12 if rs < 4 && rt == reg => Def::Maybe,
            // SPECIAL2, SPECIAL3 and what later revisions put beside them.
            0x1c..=0x1f | 0x3b if rt == reg || rd == reg => Def::Maybe,
            _ => same,
        }
    }
}

impl Code {
    fn new(pages: &Pages, walk: &Walk) -> Self {
        let read = |at: u64| {
            let b: [u8; 4] = pages.code.bytes_at(at, 4)?.try_into().ok()?;
            Some(if pages.little_endian { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
        };
        let words = |&(lo, hi): &(u64, u64)| {
            let lo = lo.checked_next_multiple_of(4)?;
            Some((lo, (lo..hi).step_by(4).map_while(|at| Some((read(at)?, 0))).collect()))
        };
        let mut code = Code {
            ranges: walk.exec.iter().filter_map(words).collect(),
            jumps: HashMap::new(),
            entries: BTreeSet::new(),
            unread: HashMap::new(),
        };
        for &at in walk.decoded {
            code.mark(at, RAN);
            if code.branch(at).is_some() {
                code.mark(at + 4, RAN);
            }
        }
        let mut called: HashSet<u64> = HashSet::new();
        let mut resolved: HashSet<u64> = HashSet::new();
        for &(from, to) in walk.flows {
            // `bal .+8` reads the PC and enters nothing.
            if code.word(from).is_some_and(links) && to != from.wrapping_add(8) {
                called.insert(to);
            } else {
                code.mark(to, JUMPED);
                code.jumps.entry(to).or_default().push(from);
                resolved.insert(from);
            }
        }
        code.entries = walk.funcs.iter().copied().filter(|at| called.contains(at) || code.starts(*at)).collect();
        for at in code.entries.clone() {
            code.mark(at, ENTRY);
        }
        // Any `jr` but `jr $ra`.
        let computed = |w: u32| w >> 26 == 0 && is_branch(w) && !links(w) && field(w, 21) != 31;
        let (mut unread, mut unseen) = (Vec::new(), Vec::new());
        for (at, &(word, flags)) in code.ranges.iter().flat_map(|(lo, words)| (*lo..).step_by(4).zip(words)) {
            if flags & RAN == 0 {
                unseen.extend(target(word, at));
            } else if computed(word) && !resolved.contains(&at) {
                unread.push(at);
            }
        }
        for at in unread {
            code.unread.entry(code.function(at)).or_default().push(at);
        }
        for at in unseen {
            code.mark(at, UNSEEN);
        }
        code
    }

    /// The instruction at `vma`, or the one in its delay slot, that adds
    /// `value` to a register, and the register.
    fn base(&self, vma: u64, value: u64) -> Option<(u64, u32)> {
        let adds = |at: u64| self.word(at).filter(|&w| takes_base(w) && u64::from(w & 0xffff) == value).map(|w| (at, field(w, 21)));
        match (adds(vma), self.branch(vma).and_then(|_| adds(vma + 4))) {
            (Some(one), None) | (None, Some(one)) => Some(one),
            _ => None,
        }
    }

    /// Collects the instructions that can run right before the one at `at`, and
    /// whether each leaves anything in a general register (a branch does not).
    /// None at a function's entry; `None` where an edge may be missing.
    fn before(&self, at: u64, before: &mut Vec<(u64, bool)>) -> Option<()> {
        let flags = self.flags(at);
        if flags & RAN == 0 || flags & UNSEEN != 0 {
            return None;
        }
        let entry = flags & ENTRY != 0;
        if self.ran(at.wrapping_sub(4)) && self.branch(at - 4).is_some() {
            before.push((at - 4, false));
        } else if !entry {
            match self.branch(at.wrapping_sub(8)) {
                // The delay slot of a branch that is not taken; a likely one skips it.
                Some(w) if returns(w) => {
                    if !self.ran(at - 8) {
                        return None;
                    }
                    before.push(if is_likely(w) { (at - 8, false) } else { (at - 4, true) });
                }
                Some(_) => {
                    if self.flags(at - 4) & JUMPED != 0 {
                        before.push((at - 4, true));
                    }
                }
                None if self.ran(at.wrapping_sub(4)) => before.push((at - 4, true)),
                // Bytes the walk left alone must end before `at`.
                None => {
                    self.last(at)?;
                }
            }
        }
        if flags & JUMPED != 0 {
            for &from in self.jumps.get(&at).into_iter().flatten() {
                self.branch(from)?;
                before.push((from + 4, true));
            }
        }
        if before.is_empty() && !entry {
            return None;
        }
        if !self.unread.is_empty() {
            before.extend(self.unread.get(&self.function(at)).into_iter().flatten().map(|&from| (from + 4, true)));
        }
        Some(())
    }

    /// Does nothing run from the code before `at` into it? A case of an unread
    /// jump table and a block after an unknown no-return call are taken for
    /// entries too, so after anything but a return it must look like one.
    fn starts(&self, at: u64) -> bool {
        self.last(at).is_some_and(|w| w == RETURN || self.has_prologue(at))
    }

    /// The jump that ends the code before `at`, past any `nop` the walk left
    /// alone; [`RETURN`] where no code is, `None` where it runs on into `at`.
    fn last(&self, at: u64) -> Option<u32> {
        let mut end = at;
        while end >= 4 && self.word(end - 4) == Some(0) && !self.ran(end - 4) {
            end -= 4;
        }
        if end < 4 || self.word(end - 4).is_none() {
            return Some(RETURN);
        }
        // The delay slot may be one of those `nop`s.
        let ends = |back: u64| self.branch(end.checked_sub(back)?).filter(|&w| !returns(w));
        ends(8).or_else(|| ends(4).filter(|_| end != at))
    }

    /// `addiu sp,sp,-n` or the `lui gp` of a `$gp` computed from `$t9`.
    fn has_prologue(&self, at: u64) -> bool {
        (0..6).filter_map(|i| self.word(at + 4 * i)).any(|w| matches!(w >> 16, 0x27bd | 0x67bd) && w & 0x8000 != 0 || w >> 16 == 0x3c1c)
    }

    /// The entry of the function `at` is in.
    fn function(&self, at: u64) -> u64 {
        self.entries.range(..=at).next_back().copied().unwrap_or(0)
    }

    fn at(&self, at: u64) -> Option<(u32, u8)> {
        let (lo, words) = self.ranges.iter().find(|(lo, words)| (*lo..*lo + 4 * words.len() as u64).contains(&at))?;
        (at % 4 == 0).then(|| words[((at - lo) / 4) as usize])
    }

    fn mark(&mut self, at: u64, flag: u8) {
        let range = self.ranges.iter_mut().find(|(lo, words)| (*lo..*lo + 4 * words.len() as u64).contains(&at));
        if let Some((lo, words)) = range.filter(|_| at % 4 == 0) {
            words[((at - *lo) / 4) as usize].1 |= flag;
        }
    }

    fn word(&self, at: u64) -> Option<u32> {
        self.at(at).map(|(w, _)| w)
    }

    fn flags(&self, at: u64) -> u8 {
        self.at(at).map_or(0, |(_, flags)| flags)
    }

    fn ran(&self, at: u64) -> bool {
        self.flags(at) & RAN != 0
    }

    fn branch(&self, at: u64) -> Option<u32> {
        self.word(at).filter(|&w| is_branch(w))
    }
}

fn field(w: u32, shift: u32) -> u32 {
    (w >> shift) & 0x1f
}

/// Does `w` add its immediate to a register: `addiu`, `daddiu`, a load, a
/// store or `pref`?
fn takes_base(w: u32) -> bool {
    matches!(w >> 26, 0x08 | 0x09 | 0x18..=0x1b | 0x20..=0x3f)
}

/// Does `w` load from memory into a general register?
fn loads(w: u32) -> bool {
    matches!(w >> 26, 0x1a | 0x1b | 0x20..=0x27 | 0x30 | 0x34 | 0x37)
}

/// Is `w` a jump or a branch, with a delay slot?
fn is_branch(w: u32) -> bool {
    match w >> 26 {
        0 => matches!(w & 0x3f, 8 | 9),
        0x01..=0x07 | 0x14..=0x17 | 0x1d => true,
        // On a condition flag of a coprocessor, or on a vector.
        0x11 | 0x12 => matches!(field(w, 21), 8..=11 | 15 | 24..=31),
        _ => false,
    }
}

/// Does the branch `w` run its delay slot only when it is taken?
fn is_likely(w: u32) -> bool {
    match w >> 26 {
        0x14..=0x17 => true,
        0x01 => matches!(field(w, 16), 0x02 | 0x03 | 0x12 | 0x13),
        0x11 | 0x12 => field(w, 21) == 8 && w & (1 << 17) != 0,
        _ => false,
    }
}

/// Does the branch `w` keep a return address: `jal`, `jalx`, `jalr`, `bal`?
fn links(w: u32) -> bool {
    match w >> 26 {
        0x03 | 0x1d => true,
        0 => w & 0x3f == 9 && field(w, 11) != 0,
        0x01 => matches!(field(w, 16), 0x10..=0x13),
        _ => false,
    }
}

/// Can what follows the delay slot of the branch `w` run after it?
fn returns(w: u32) -> bool {
    let (rs, rt) = (field(w, 21), field(w, 16));
    match w >> 26 {
        0x02 => false,
        0 => links(w),
        // `b` is `beq zero,zero` or `bgez zero`.
        0x04 | 0x14 => rs != rt,
        0x01 => (rs, rt) != (0, 1),
        _ => true,
    }
}

/// Where the branch `w` at `at` goes, if it says so and does not link.
fn target(w: u32, at: u64) -> Option<u64> {
    if !is_branch(w) || links(w) {
        return None;
    }
    match w >> 26 {
        0 => None,
        0x02 => Some((at.wrapping_add(4) & !0xfff_ffff) | u64::from(w & 0x3ff_ffff) << 2),
        _ => Some(at.wrapping_add(4).wrapping_add_signed(i64::from(w as u16 as i16) << 2)),
    }
}

#[cfg(test)]
#[path = "kuna_mipspage_tests.rs"]
mod tests;
