//! (kuna) An address argument that lies outside the image.
//!
//! Every address argument is read as hexadecimal, with or without `0x`, while
//! `--json` gives addresses in decimal. One copied from there still reads as a
//! hexadecimal number, a place far outside the image, so the messages about an
//! unmapped address also say what its digits are in decimal.

use crate::engine::ConsoleProgram;

impl ConsoleProgram {
    /// The address the hexadecimal digits of `vma` spell in decimal, when the image
    /// maps that one and not `vma`.
    pub fn decimal_reading(&self, vma: u64) -> Option<u64> {
        let meant = format!("{vma:x}").parse().ok()?;
        (!self.vma_is_mapped(vma) && self.vma_is_mapped(meant)).then_some(meant)
    }

    /// Says that `vma` is outside the image, where the image is, and `so`, what that
    /// makes of the answer, when no section holds `vma` and nothing is mapped there.
    pub fn outside_image(&self, vma: u64, so: &str) -> Option<String> {
        if self.vma_is_mapped(vma) || self.vma_bytes_mapped(vma) {
            return None;
        }
        let mut text = format!("0x{vma:x} is outside the image");
        let mut ranges = self.segments();
        if ranges.is_empty() {
            ranges = self.sections();
        }
        let start = ranges.iter().map(|&(start, _, _)| start).min();
        let end = ranges.iter().map(|&(start, size, _)| start.saturating_add(size)).max();
        if let (Some(start), Some(end)) = (start, end) {
            text.push_str(&format!(", which spans 0x{start:x}-0x{end:x}"));
        }
        text.push_str(&format!(": {so}"));
        if let Some(meant) = self.decimal_reading(vma) {
            text.push_str(&decimal_hint(vma, meant));
        }
        Some(text)
    }
}

/// What a message about `vma` adds for its [`ConsoleProgram::decimal_reading`].
pub fn decimal_hint(vma: u64, meant: u64) -> String {
    format!("; addresses are hexadecimal, and {vma:x} read as decimal is 0x{meant:x}, which is mapped")
}
