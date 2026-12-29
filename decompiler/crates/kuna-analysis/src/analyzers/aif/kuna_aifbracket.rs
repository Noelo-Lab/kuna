//! (kuna) `aifbracket` — refuse an AIF gap candidate that is a fragment of the
//! known function around it (P1 code/data partition).
//!
//! # The defect (GH-299)
//!
//! [`super::run_aif`] probes the bytes the recursive-descent walk left undecoded.
//! Some of those holes are not gaps between functions at all: they sit inside a
//! function the walk already knows, behind a dispatch it could not follow (an
//! unresolved jump table, a computed `jmp`), an undecodable instruction, or a call
//! it believed does not return. A block in such a hole that opens with a common
//! two-instruction prologue and branches back into the function's decoded code
//! passes both acceptance tests — a fingerprint shared by four discovered
//! functions, and a valid-subroutine walk, which counts the branch into decoded
//! code as "adds information" — and becomes a `sub_<addr>` in the middle of a body.
//! On the GH-299 witness, a 3.4 MB stripped i386 PE, 737 of the 2,067 mid-body AIF
//! entries sit inside a function kuna has the entry of.
//!
//! # The rule
//!
//! A kuna function is an entry with no extent, so "the hole lies inside a known
//! function" cannot be read off the function list: on a sparsely discovered image
//! nearly every hole lies between one known entry and the next. The candidate's own
//! speculative body supplies the missing proof instead. [`rejects`] refuses an
//! accept when that body falls through or jumps (not calls) into an instruction the
//! walk decoded that is not a function entry and lies in the same entry interval as
//! the candidate: the candidate's code rejoins the function that encloses it.
//!
//! A real function can do that too (a shared tail, a tail jump into code the walk
//! absorbed), so a joined candidate is still accepted on any boundary evidence that
//! a function starts there ([`boundary_evidence`]):
//!
//!  1. an inbound reference — the walk filed one, or an aligned pointer-sized word
//!     in an allocated section holds the candidate's address ([`BracketEvidence`]);
//!  2. it lies within the first word of a hole that a terminal opens: the decoded
//!     instruction before the hole is a return, a direct unconditional jump, or a
//!     call the walk did not fall through (a no-return call), or nothing decoded
//!     precedes it. The word allowance admits the function behind a one-word
//!     literal pool, which A32 code puts right after a return;
//!  3. the instruction that ends exactly at the candidate is alignment padding
//!     (`nop`, `int3`, a self-`mov` or self-`lea`, or PowerPC's group-ending
//!     `ori r1,r1,0` or `ori r2,r2,0`), a return or an unconditional jump.
//!
//! A refused candidate still consumes its body, as an `aif precise` refusal
//! does: otherwise the cursor resumes inside the fragment it just refused.
//!
//! # Measured
//!
//! Each stripped image scored against its unstripped twin's symbol table, AIF on
//! (`--mode aggressive` / `--mode reliable`), `aifbracket` off -> on:
//!
//! ```text
//! 98 ARM ELFs (49,530 functions)     aggressive  mid-body 7,132 -> 5,551   true starts lost 0, gained 0
//!                                    reliable    mid-body 12,637 -> 10,947  lost 0, gained 0
//! 43 i386 PEs (85,484 functions)     aggressive  mid-body 9,156 -> 7,865   lost 0, gained 0
//!                                    reliable    mid-body 13,027 -> 10,153  lost 0, gained 0
//! 696 x86-64 ELFs (146,571)          aggressive  unchanged
//! ```
//!
//! Most of the mid-body entries that remain never touch decoded code (a hole that
//! is the tail of a function, ending in its own return), which this rule cannot see.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::listing::{FlowKind, Listing};

use super::GapDecoder;

/// The longest x86 instruction; the backward search for the instruction ending at
/// a candidate tries every length up to it.
const MAX_INSN_LEN: u64 = 15;

/// How far into a terminal-opened hole a candidate may start and still count as
/// starting at its boundary: one 32-bit literal-pool word.
const HOLE_SLOT: u64 = 4;

/// The aligned pointer-sized words in the image's allocated sections whose value
/// (with or without the Thumb bit) is an executable address.
#[derive(Default)]
pub struct BracketEvidence {
    pointers: HashSet<u64>,
    /// The data between an i386 image's functions ([`super::kuna_aifrunin`]).
    data: Option<CodeData>,
}

/// What tells data in executable memory from code.
#[derive(Default)]
struct CodeData {
    /// The words, aligned or not, that hold a code address, and that address.
    words: HashMap<u64, u64>,
    /// The code addresses among them: what an operand or a table names.
    named: HashSet<u64>,
    /// The addresses of the bytes of a constant: what an operand a little in front
    /// reads, a string, and [`MARKS`].
    constants: HashSet<u64>,
}

/// The fewest characters of a string.
const MIN_STRING: usize = 6;

/// Data compilers put right in front of a function, where it decodes as code that
/// runs into it: the text in front of MSVC's `_except_handler3`, and the second half
/// of `IID_IUnknown` and the other identifiers COM itself defines.
const MARKS: [&[u8; 8]; 2] = [b"VC20XC00", b"\xc0\0\0\0\0\0\0\x46"];

/// How far behind the instruction that names it a constant between two functions
/// may lie.
const MAX_CONSTANT_DISTANCE: u32 = 0x1000;

impl BracketEvidence {
    pub fn from_object(file: &object::File, exec: &[(u64, u64)]) -> Self {
        use object::read::{Object, ObjectSection};
        use object::SectionKind;
        let width = if file.is_64() { 8 } else { 4 };
        let little = file.is_little_endian();
        let mut evidence = BracketEvidence::default();
        if file.architecture() == object::Architecture::I386 {
            evidence.data = Some(CodeData::default());
        }
        for sec in file.sections() {
            let allocated = match sec.flags() {
                object::SectionFlags::Elf { sh_flags } => {
                    sh_flags & u64::from(object::elf::SHF_ALLOC) != 0
                }
                object::SectionFlags::Coff { characteristics } => {
                    characteristics & object::pe::IMAGE_SCN_MEM_DISCARDABLE == 0
                }
                _ => true,
            };
            let skipped = matches!(
                sec.kind(),
                SectionKind::Debug
                    | SectionKind::DebugString
                    | SectionKind::Metadata
                    | SectionKind::Note
                    | SectionKind::Linker
                    | SectionKind::UninitializedData
                    | SectionKind::UninitializedTls
                    | SectionKind::Common
            );
            if !allocated || skipped || sec.address() == 0 {
                continue;
            }
            let Ok(data) = sec.data() else { continue };
            evidence.add_pointers(sec.address(), data, width, little, exec);
            if let Some(held) = &mut evidence.data {
                if exec.iter().any(|&(lo, hi)| lo <= sec.address() && sec.address() < hi) {
                    held.add(sec.address(), data, exec);
                }
            }
        }
        evidence
    }

    /// [`Self::from_object`] over any image: a view with no object file reads
    /// the words of every region that holds bytes.
    pub(crate) fn from_view(
        view: &dyn crate::kuna_imageview::ImageView,
        exec: &[(u64, u64)],
        ptr: u32,
    ) -> Self {
        if let Some(file) = view.object() {
            return Self::from_object(file, exec);
        }
        let width = u64::from(ptr);
        let little = view.is_little_endian();
        let mut evidence = BracketEvidence::default();
        for region in view.regions() {
            let data = region.byte_slice();
            if !data.is_empty() {
                evidence.add_pointers(region.address, data, width, little, exec);
            }
        }
        evidence
    }

    #[cfg(test)]
    pub(crate) fn contains_for_test(&self, addr: u64) -> bool {
        self.pointers.contains(&addr)
    }

    /// Whether something says that data lies in `hole..end`, where a routine would
    /// start at `start`. True off i386, where nothing is known.
    pub(super) fn holds_data(&self, hole: u64, start: u64, end: u64) -> bool {
        let Some(data) = &self.data else { return true };
        (hole..end).any(|at| {
            data.constants.contains(&at)
                || at != start && (data.named.contains(&at) || self.pointers.contains(&at))
                || at + 4 < end && data.words.contains_key(&at) && data.words.contains_key(&(at + 4))
        })
    }

    /// Whether `at` is a word of the switch table behind a function: the word there and
    /// a neighbour hold addresses inside that function. False off i386, where nothing
    /// is known.
    pub(super) fn in_switch_table(&self, listing: &Listing, at: u64) -> bool {
        let Some(data) = self.data.as_ref().filter(|data| data.words.contains_key(&at)) else { return false };
        let Some(owner) = listing.function_containing(at).map(|f| f.entry) else { return false };
        let case = |word: u64| data.words.get(&word).is_some_and(|&to| owner < to && to < at);
        case(at) && (case(at + 4) || at.checked_sub(4).is_some_and(case))
    }

    /// Add each aligned `width`-byte word of `data`, mapped at `address`, whose
    /// value (with or without the Thumb bit) lies in `exec`.
    fn add_pointers(&mut self, address: u64, data: &[u8], width: u64, little: bool, exec: &[(u64, u64)]) {
        if !matches!(width, 4 | 8) {
            return;
        }
        let in_exec = |v: u64| exec.iter().any(|&(lo, hi)| lo <= v && v < hi);
        let skew = ((width - address % width) % width) as usize;
        for word in data.get(skew..).unwrap_or(&[]).chunks_exact(width as usize) {
            let value = match (width, little) {
                (8, true) => u64::from_le_bytes(word.try_into().unwrap()),
                (8, false) => u64::from_be_bytes(word.try_into().unwrap()),
                (4, true) => u64::from(u32::from_le_bytes(word.try_into().unwrap())),
                (4, false) => u64::from(u32::from_be_bytes(word.try_into().unwrap())),
                _ => return,
            };
            for v in [value, value & !1] {
                if in_exec(v) {
                    self.pointers.insert(v);
                }
            }
        }
    }
}

impl CodeData {
    /// Add what the i386 code `data`, mapped at `address`, holds.
    fn add(&mut self, address: u64, data: &[u8], exec: &[(u64, u64)]) {
        for (at, word) in (address..).zip(data.windows(4)) {
            let value = u64::from(u32::from_le_bytes([word[0], word[1], word[2], word[3]]));
            if exec.iter().any(|&(lo, hi)| lo <= value && value < hi) {
                self.words.insert(at, value);
                self.named.insert(value);
            }
        }
        let mut length = 0;
        for (at, byte) in (address..).zip(data) {
            match byte {
                b'\t' | b'\r' | b'\n' | b' '..=b'~' => length += 1,
                _ => {
                    if *byte == 0 && length >= MIN_STRING {
                        self.constants.extend(at - length as u64..=at);
                    }
                    length = 0;
                }
            }
        }
        for (at, bytes) in (address..).zip(data.windows(8)) {
            if MARKS.iter().any(|mark| bytes == *mark) {
                self.constants.extend(at..at + 8);
            }
            // An x87 or integer instruction with a `[disp32]` operand, or a `mov`
            // between one and the accumulator.
            let (disp, size) = match (bytes[0], bytes[1]) {
                (0xa0..=0xa3, _) => (&bytes[1..5], 4),
                (0xdc | 0xdd, m) if m & 0xc7 == 0x05 => (&bytes[2..6], 8),
                (0xdb, 0x2d | 0x3d) => (&bytes[2..6], 10),
                (_, m) if m & 0xc7 == 0x05 => (&bytes[2..6], 4),
                _ => continue,
            };
            let read = u32::from_le_bytes([disp[0], disp[1], disp[2], disp[3]]);
            if (4..MAX_CONSTANT_DISTANCE).contains(&read.wrapping_sub(at as u32)) {
                self.constants.extend(u64::from(read)..u64::from(read) + size);
            }
        }
    }
}

/// True iff the accepted gap candidate at `entry`, whose speculative body is
/// `body`, is a fragment of its enclosing known function with no boundary evidence.
pub(super) fn rejects(
    listing: &Listing,
    decoder: &mut GapDecoder,
    evidence: &BracketEvidence,
    entry: u64,
    body: &BTreeSet<u64>,
) -> bool {
    joins_enclosing_interior(listing, decoder, entry, body)
        && !boundary_evidence(listing, decoder, evidence, entry)
}

/// Whether `body` falls through or jumps to a decoded non-entry instruction in the
/// same entry interval as `entry`.
fn joins_enclosing_interior(
    listing: &Listing,
    decoder: &GapDecoder,
    entry: u64,
    body: &BTreeSet<u64>,
) -> bool {
    let Some(owner) = listing.function_containing(entry).map(|f| f.entry) else {
        return false;
    };
    body.iter().any(|&at| {
        let insn = decoder.recorded(at);
        insn.fall_through.iter().chain(insn.branches()).any(|&target| {
            !body.contains(&target)
                && listing.is_instruction_start(target)
                && listing.function_at(target).is_none()
                && listing.function_containing(target).map(|f| f.entry) == Some(owner)
        })
    })
}

fn boundary_evidence(
    listing: &Listing,
    decoder: &mut GapDecoder,
    evidence: &BracketEvidence,
    entry: u64,
) -> bool {
    if listing.has_refs_to(entry) || evidence.pointers.contains(&entry) {
        return true;
    }
    if let Some(lo) = hole_start_within(listing, entry, HOLE_SLOT) {
        if opens_hole(listing, lo) {
            return true;
        }
        if lo == entry {
            return false;
        }
    }
    follows_boundary_instruction(decoder, entry)
}

/// The first byte of the undefined hole containing `entry`, when it lies at most
/// `slot` bytes before `entry`.
fn hole_start_within(listing: &Listing, entry: u64, slot: u64) -> Option<u64> {
    let mut lo = entry;
    while lo > entry.saturating_sub(slot) && listing.is_undefined(lo - 1) {
        lo -= 1;
    }
    (lo == 0 || !listing.is_undefined(lo - 1)).then_some(lo)
}

/// Whether the walk stopped at `lo` because flow ended there: the decoded
/// instruction before it has no fall-through and is not a computed jump, or no
/// decoded instruction ends right before it.
fn opens_hole(listing: &Listing, lo: u64) -> bool {
    let Some(prev) = lo.checked_sub(1) else { return true };
    let Some(insn) = listing.instruction_before(lo) else { return true };
    if insn.addr.saturating_add(u64::from(insn.len)) <= prev {
        return true;
    }
    insn.fall_through.is_none() && insn.flow.kind != FlowKind::ComputedJump
}

/// Whether some speculative instruction ending exactly at `entry` is padding, a
/// return or an unconditional jump.
fn follows_boundary_instruction(decoder: &mut GapDecoder, entry: u64) -> bool {
    (1..=MAX_INSN_LEN).any(|len| {
        let Some(at) = entry.checked_sub(len) else { return false };
        decoder.probe(at).is_some_and(|insn| {
            u64::from(insn.len) == len
                && (matches!(insn.kind, FlowKind::Return | FlowKind::UnconditionalBranch)
                    || is_padding(&insn.mnemonic, &insn.operands))
        })
    })
}

/// Whether a decoded instruction is alignment padding: `nop`, `int3`, a move or address
/// computation that leaves its register unchanged, or PowerPC's group-ending `ori r1,r1,0`
/// or `ori r2,r2,0`, which the assembler writes as the last word of a fill. PowerPC's
/// `nop`, `ori r0,r0,0`, also follows each call, so it is no boundary.
fn is_padding(mnemonic: &str, operands: &str) -> bool {
    let mnemonic = mnemonic.to_ascii_lowercase();
    if mnemonic == "nop" || mnemonic == "int3" {
        return true;
    }
    let operands: String = operands
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    let Some((dst, src)) = operands.split_once(',') else { return false };
    match mnemonic.as_str() {
        "mov" | "cpy" | "xchg" => dst == src,
        "ori" => matches!(operands.as_str(), "r1,r1,0x0" | "r1,r1,0" | "r2,r2,0x0" | "r2,r2,0"),
        "lea" => {
            let inner = src.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or("");
            inner.strip_suffix("+0x0").unwrap_or(inner) == dst
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_forms() {
        assert!(is_padding("NOP", ""));
        assert!(is_padding("NOP", "dword ptr [EAX + EAX*0x1]"));
        assert!(is_padding("INT3", ""));
        assert!(is_padding("MOV", "ESI,ESI"));
        assert!(is_padding("MOV", "EDI,EDI"));
        assert!(is_padding("LEA", "ESI,[ESI]"));
        assert!(is_padding("LEA", "ESI,[ESI + 0x0]"));
        assert!(is_padding("mov", "r8,r8"));
        assert!(is_padding("nop", ""));
        assert!(!is_padding("MOV", "EBP,ESP"));
        assert!(!is_padding("LEA", "ECX,[ESP + 0x4]"));
        assert!(!is_padding("LEA", "ESI,[ESI + 0x8]"));
        assert!(!is_padding("PUSH", "EBP"));
        assert!(!is_padding("movs", "r0,r0"));
        assert!(is_padding("ori", "r2,r2,0x0"));
        assert!(is_padding("ori", "r1, r1, 0x0"));
        assert!(!is_padding("ori", "r0,r0,0x0"));
        assert!(!is_padding("ori", "r2,r2,0x1"));
        assert!(!is_padding("ori", "r3,r2,0x0"));
    }

    #[test]
    fn ignores_unsupported_pointer_widths() {
        let data = [0x00, 0x10, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00];
        let exec = [(0x1000, 0x2000)];
        let mut evidence = BracketEvidence::default();
        for width in [0, 1, 2, 3, 16] {
            evidence.add_pointers(0x1000, &data, width, true, &exec);
        }
        assert!(evidence.pointers.is_empty());
    }

    /// A constant is as long as the instruction that reads it says: the code behind
    /// a zero dword is code, the upper half of a double is not.
    #[test]
    fn a_constant_ends_where_the_operand_does() {
        // mov al,[0x100c] ; fmul qword ptr [0x1010] ; ret, from 0x1000
        let mut code = vec![0xa0, 0x0c, 0x10, 0, 0, 0xdc, 0x0d, 0x10, 0x10, 0, 0, 0xc3];
        code.extend([0, 0, 0, 0]);
        code.extend([0, 0, 0, 0, 0, 0x88, 0xc3, 0x40]);
        code.extend([0x55, 0x8b, 0xec, 0x5d, 0xc3, 0xcc, 0xcc, 0xcc]);
        let mut data = CodeData::default();
        data.add(0x1000, &code, &[]);
        let constants: Vec<u64> = (0x1000..0x1020).filter(|at| data.constants.contains(at)).collect();
        assert_eq!(constants, (0x100c..0x1018).collect::<Vec<u64>>());
    }

    #[test]
    fn known_data_in_front_of_a_function_is_a_constant() {
        let mut data = CodeData::default();
        data.add(0x1000, b"\xc3VC20XC00\x55\x8b\xec\x83\xec\x08\x5d\xc3", &[]);
        assert!((0x1000..0x100c).all(|at| data.constants.contains(&at) == (0x1001..0x1009).contains(&at)));
    }

    #[test]
    fn a_range_is_data_where_its_address_or_its_words_say_so() {
        // mov edx,0x1009 ; two code addresses at an odd address ; a string
        let mut code = vec![0xba, 0x09, 0x10, 0, 0, 0xc3, 0xc3, 0xc3, 0xc3, 0x40, 0xc3];
        code.extend([0x01, 0x10, 0, 0, 0x02, 0x10, 0, 0, 0x40]);
        code.extend(b"\xc3string\0\x40");
        let mut data = CodeData::default();
        data.add(0x1000, &code, &[(0x1000, 0x2000)]);
        let evidence = BracketEvidence { data: Some(data), ..Default::default() };
        assert!(evidence.holds_data(0x1005, 0x1005, 0x100b));
        assert!(!evidence.holds_data(0x1009, 0x1009, 0x100b));
        assert!(evidence.holds_data(0x100a, 0x100a, 0x1014));
        assert!(evidence.holds_data(0x1013, 0x1013, 0x1018));
        assert!(BracketEvidence::default().holds_data(0x1009, 0x1009, 0x100b));
    }
}
