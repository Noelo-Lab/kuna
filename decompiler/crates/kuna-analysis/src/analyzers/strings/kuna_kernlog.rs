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

use object::read::{Object, ObjectSection};

use super::{is_loaded_initialized, is_string_char};
use crate::pass::StringFact;

/// `KERN_SOH_ASCII`.
const KERN_SOH: u8 = 0x01;

/// The character after `KERN_SOH`: levels `0`..`7`, `c` (`KERN_CONT`) and `d`
/// (`KERN_DEFAULT`).
fn is_level(b: u8) -> bool {
    matches!(b, b'0'..=b'7' | b'c' | b'd')
}

/// A kernel module carries a `.modinfo` section.
pub(crate) fn is_kernel_module(file: &object::File) -> bool {
    file.section_by_name(".modinfo").is_some()
}

/// Every level-prefixed literal of one section's bytes mapped at `vma`. The
/// prefix has to open a literal: it is the first byte or follows a NUL.
pub(crate) fn scan_kernlog(data: &[u8], vma: u64) -> Vec<StringFact> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 2 < data.len() {
        let opens = data[i] == KERN_SOH && is_level(data[i + 1]) && (i == 0 || data[i - 1] == 0);
        if !opens {
            i += 1;
            continue;
        }
        let text = &data[i + 2..];
        let run = text.iter().take_while(|&&b| is_string_char(b)).count();
        if text.get(run) == Some(&0) {
            out.push(StringFact { addr: vma + i as u64, len: (run + 3) as u32 });
        }
        i += run + 2;
    }
    out
}

/// Every level-prefixed literal of a kernel module's loaded sections. The
/// commit plants these ahead of the 1-byte facts, whose run inside each literal
/// then finds its address occupied.
pub(crate) fn kernlog_strings(file: &object::File) -> Vec<StringFact> {
    if !is_kernel_module(file) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for sec in file.sections() {
        if !is_loaded_initialized(&sec) {
            continue;
        }
        if let Ok(data) = sec.data() {
            found.extend(scan_kernlog(data, sec.address()));
        }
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
        let out = scan_kernlog(data, 0x1000);
        assert_eq!(
            out,
            vec![
                StringFact { addr: 0x1000, len: 10 },
                StringFact { addr: 0x1010, len: 3 },
                StringFact { addr: 0x1013, len: 4 },
            ]
        );
    }

    #[test]
    fn a_stray_control_byte_is_not_a_prefix() {
        // Not after a NUL, not a level character, not NUL-terminated.
        for data in [&b"ab\x014text\0"[..], b"\x019text\0", b"\x014text\xff\0", b"\x014"] {
            assert_eq!(scan_kernlog(data, 0), vec![], "{data:?}");
        }
    }
}
