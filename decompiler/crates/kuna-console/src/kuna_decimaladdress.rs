//! (kuna, issue #2409) An address argument copied from a decimal JSON field.
//!
//! Every address argument is read as hexadecimal, with or without `0x`, while
//! the numeric address fields of `--json` output are decimal. The digits of one
//! passed back still parse, as a place usually far outside the image, so the
//! messages about an unmapped address also say what they are in decimal.

use crate::engine::ConsoleProgram;

impl ConsoleProgram {
    /// `; `-led text for a message about `vma`: the address its hexadecimal
    /// digits spell in decimal, when the image maps that one and not `vma`.
    /// `None` when the digits are not decimal, nothing is mapped there either, or
    /// the target's addresses count words, not the bytes `vma` does.
    pub fn decimal_address_hint(&self, vma: u64) -> Option<String> {
        if self.code_unit_bytes() != 1 {
            return None;
        }
        let digits = format!("{vma:x}");
        let meant = digits.parse().ok()?;
        (!self.vma_is_mapped(vma) && !self.vma_bytes_mapped(vma) && self.vma_is_mapped(meant)).then(|| {
            format!("; addresses are hexadecimal, and {digits} read as decimal is 0x{meant:x}, which is mapped")
        })
    }
}
