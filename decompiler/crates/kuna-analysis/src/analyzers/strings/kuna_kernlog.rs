//! (kuna `kernlog`) The log-level prefix of a Linux kernel message is part of
//! its string literal.
//!
//! # The gap
//!
//! `printk(KERN_WARNING "%s: ignore %u bytes\n", ...)` compiles to one literal
//! that opens with `KERN_SOH` (0x01) and a level character: `01 34 25 73 3a ...`.
//! [`super::is_string_char`] rejects 0x01, so the 1-byte matcher reports the run
//! one byte late, at the level character. Nothing in the image refers to that
//! address; the call's argument is the address of the 0x01, which covers no
//! string and prints as the integer `printk(0x401748, ...)`.
//!
//! # The reading
//!
//! In a Linux kernel module, 0x01 followed by a level character and a
//! NUL-terminated run of string characters is one literal that starts at the
//! 0x01. A module is recognised by its `.modinfo` section; any other image is
//! left as it was. The facts travel beside the 1-byte ones and the commit
//! (`kuna-console`) plants them first when the option is on.
//!
//! A prefix with little or no text after it (`KERN_ERR` passed to a function on
//! its own) is three bytes that a table holds too: the little-endian integer
//! 0x3401 reads as `KERN_WARNING`. Such a prefix counts only in a section of
//! string literals, or in read-only data right behind another literal (a module
//! linked with its string sections merged into `.rodata`), and never inside an
//! object the symbol table declares. A longer one inside a declared object has to
//! be the whole object, a message array: bytes in the middle of a table, or at
//! the start of one that goes on behind the NUL, are the table's. Code is not
//! scanned.

use object::elf::{SHF_EXECINSTR, SHF_STRINGS, SHF_WRITE};
use object::read::{Object, ObjectSection, ObjectSymbol};
use object::{SectionFlags, SymbolKind};

use super::{is_loaded_initialized, is_string_char};
use crate::pass::StringFact;

/// `KERN_SOH_ASCII`.
const KERN_SOH: u8 = 0x01;

/// Text of this length after the prefix is a message wherever it lies.
const MIN_TEXT: usize = 4;

/// The most NULs between two literals: the terminator and 8-byte alignment.
const MAX_GAP: usize = 8;

/// The character after `KERN_SOH`: levels `0`..`7`, `c` (`KERN_CONT`) and `d`
/// (`KERN_DEFAULT`).
fn is_level(b: u8) -> bool {
    matches!(b, b'0'..=b'7' | b'c' | b'd')
}

/// A kernel module carries a `.modinfo` section.
pub(crate) fn is_kernel_module(file: &object::File) -> bool {
    file.section_by_name(".modinfo").is_some()
}

/// Where a section admits a prefix with less than [`MIN_TEXT`] characters of text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Short {
    /// Anywhere: the section holds string literals only.
    Anywhere,
    /// Behind another literal: read-only data of any kind.
    BehindLiteral,
    /// Nowhere: writable data.
    Nowhere,
}

/// Does a string literal end right before `at`, alignment padding aside?
/// `accepted` is the end of the last prefixed literal found.
fn behind_literal(data: &[u8], at: usize, accepted: usize) -> bool {
    let gap = data[..at].iter().rev().take(MAX_GAP + 1).take_while(|&&b| b == 0).count();
    if gap == 0 || gap > MAX_GAP {
        return false;
    }
    let end = at - gap;
    (accepted != 0 && end < accepted)
        || data[..end].iter().rev().take(MIN_TEXT).filter(|&&b| is_string_char(b)).count() == MIN_TEXT
}

/// Every level-prefixed literal of one section's bytes mapped at `vma`. The
/// prefix has to open a literal: it is the first byte or follows a NUL.
pub(crate) fn scan_kernlog(data: &[u8], vma: u64, short: Short) -> Vec<StringFact> {
    let mut out = Vec::new();
    let mut accepted = 0;
    let mut i = 0;
    while i + 2 < data.len() {
        let opens = data[i] == KERN_SOH && is_level(data[i + 1]) && (i == 0 || data[i - 1] == 0);
        if !opens {
            i += 1;
            continue;
        }
        let text = &data[i + 2..];
        let run = text.iter().take_while(|&&b| is_string_char(b)).count();
        let admitted = run >= MIN_TEXT
            || match short {
                Short::Anywhere => true,
                Short::BehindLiteral => behind_literal(data, i, accepted),
                Short::Nowhere => false,
            };
        if admitted && text.get(run) == Some(&0) {
            out.push(StringFact { addr: vma + i as u64, len: (run + 3) as u32 });
            accepted = i + run + 3;
        }
        i += run + 2;
    }
    out
}

/// Is `fact` part of the object `(address, size)` and not all of it? A message
/// array fills its object up to trailing NULs; a prefix with little text is an
/// integer there. `data` holds the object's section, mapped at `vma`.
fn is_part_of(fact: &StringFact, (at, size): (u64, u64), data: &[u8], vma: u64) -> bool {
    if fact.addr.wrapping_sub(at) >= size {
        return false;
    }
    let rest = |addr: u64| usize::try_from(addr.wrapping_sub(vma)).ok();
    let tail = rest(fact.addr + u64::from(fact.len)).zip(rest(at.saturating_add(size)));
    fact.addr != at
        || (fact.len as usize) < MIN_TEXT + 3
        || tail.and_then(|(from, to)| data.get(from..to.min(data.len()))).is_some_and(|t| t.iter().any(|&b| b != 0))
}

/// Every level-prefixed literal of a kernel module's loaded sections. The
/// commit plants these ahead of the 1-byte facts, whose run inside each literal
/// then finds its address occupied.
pub(crate) fn kernlog_strings(file: &object::File) -> Vec<StringFact> {
    if !is_kernel_module(file) {
        return Vec::new();
    }
    let mut objects: Vec<(u64, u64)> = file
        .symbols()
        .filter(|s| s.kind() == SymbolKind::Data && !s.is_undefined() && s.size() != 0)
        .map(|s| (s.address(), s.size()))
        .collect();
    objects.sort_unstable();
    let mut found = Vec::new();
    for sec in file.sections() {
        let SectionFlags::Elf { sh_flags } = sec.flags() else { continue };
        let has = |flag: u32| sh_flags & u64::from(flag) != 0;
        if !is_loaded_initialized(&sec) || has(SHF_EXECINSTR) {
            continue;
        }
        let short = if has(SHF_STRINGS) {
            Short::Anywhere
        } else if has(SHF_WRITE) {
            Short::Nowhere
        } else {
            Short::BehindLiteral
        };
        let Ok(data) = sec.data() else { continue };
        let (vma, end) = (sec.address(), sec.address().saturating_add(sec.size()));
        let first = objects.partition_point(|&(at, _)| at < vma);
        let last = objects.partition_point(|&(at, _)| at < end);
        let mut facts = scan_kernlog(data, vma, short);
        for &object in &objects[first..last.max(first)] {
            if facts.is_empty() {
                break;
            }
            // The facts of one section are in address order.
            let from = facts.partition_point(|f| f.addr < object.0);
            let to = facts.partition_point(|f| f.addr < object.0.saturating_add(object.1));
            for i in (from..to).rev() {
                if is_part_of(&facts[i], object, data, vma) {
                    facts.remove(i);
                }
            }
        }
        found.extend(facts);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_prefix_opens_the_literal_it_belongs_to() {
        // "\x014%s: up\n", a plain string, "\x01c" (KERN_CONT alone), "\x016x".
        let data = b"\x014%s: up\n\0plain\0\x01c\0\x016x\0";
        let all = vec![
            StringFact { addr: 0x1000, len: 10 },
            StringFact { addr: 0x1010, len: 3 },
            StringFact { addr: 0x1013, len: 4 },
        ];
        assert_eq!(scan_kernlog(data, 0x1000, Short::Anywhere), all);
        assert_eq!(scan_kernlog(data, 0x1000, Short::BehindLiteral), all);
        assert_eq!(scan_kernlog(data, 0x1000, Short::Nowhere), all[..1]);
    }

    #[test]
    fn a_stray_control_byte_is_not_a_prefix() {
        // Not after a NUL, not a level character, not NUL-terminated.
        for data in [&b"ab\x014text\0"[..], b"\x019text\0", b"\x014text\xff\0", b"\x014"] {
            assert_eq!(scan_kernlog(data, 0, Short::Anywhere), vec![], "{data:?}");
        }
    }

    #[test]
    fn an_integer_in_a_table_is_not_a_prefix() {
        // The words 0, 0x3401, 0x3001, 7; and 0x3401 behind a word that ends in text bytes.
        for data in [
            &b"\0\0\0\0\x014\0\0\x010\0\0\x07\0\0\0"[..],
            b"\x07\0ab\0\0\0\0\x014\0\0",
            b"text\0\0\0\0\0\0\0\0\0\x014\0\0",
        ] {
            assert_eq!(scan_kernlog(data, 0, Short::BehindLiteral), vec![], "{data:?}");
        }
        assert_eq!(scan_kernlog(b"text\0\0\0\0\x014\0\0", 0, Short::BehindLiteral).len(), 1);
    }

    #[test]
    fn a_match_inside_a_table_is_the_tables() {
        let fact = |addr, len| StringFact { addr, len };
        // KERN_INFO "banner" and padding; a byte table with text bytes in it.
        let data = b"\x016banner\0\0\0\0\0\0\x0133353\0\x02\0";
        assert_eq!(scan_kernlog(data, 0x1000, Short::Nowhere), vec![fact(0x1000, 9), fact(0x100e, 7)]);
        for (part, f, object) in [
            (false, fact(0x1000, 9), (0x1000, 9)),
            (false, fact(0x1000, 9), (0x1000, 14)),
            (false, fact(0x1000, 9), (0x1009, 4)),
            (true, fact(0x100e, 7), (0x100e, 8)),
            (true, fact(0x100e, 7), (0x100d, 8)),
            (true, fact(0x1000, 5), (0x1000, 5)),
        ] {
            assert_eq!(is_part_of(&f, object, data, 0x1000), part, "{f:?} {object:?}");
        }
    }
}
