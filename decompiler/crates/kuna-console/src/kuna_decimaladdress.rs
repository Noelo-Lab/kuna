//! (kuna, issue #2409) An address argument copied from a decimal JSON field.
//!
//! Every address argument is read as hexadecimal, with or without `0x`, while
//! the numeric address fields of `--json` output are decimal. The digits of one
//! passed back still parse, as a place usually far outside the image, so the
//! messages about an unmapped address also say what they are in decimal.

use crate::engine::ConsoleProgram;

/// `; `-led text for a message about `vma`: the address its hexadecimal digits
/// spell in decimal, when the image has bytes there and not at `vma`. `None`
/// when the digits are not decimal or neither place has any.
pub(crate) fn hint(vma: u64, has_bytes: impl Fn(u64) -> bool) -> Option<String> {
    let digits = format!("{vma:x}");
    let meant = digits.parse().ok()?;
    (!has_bytes(vma) && has_bytes(meant)).then(|| {
        format!("; addresses are hexadecimal, and {digits} read as decimal is 0x{meant:x}, which is mapped")
    })
}

impl ConsoleProgram {
    /// [`hint`] about this image. A section is no evidence of bytes: debug
    /// sections are listed at address 0 and never loaded. `None` too when the
    /// target's addresses count words, not the bytes `vma` does.
    pub fn decimal_address_hint(&self, vma: u64) -> Option<String> {
        (self.code_unit_bytes() == 1).then(|| hint(vma, |at| self.vma_bytes_mapped(at)))?
    }
}
