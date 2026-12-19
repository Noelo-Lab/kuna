//! (kuna `kernlog`) Spell the log-level prefix of a Linux kernel message
//! literal as its `KERN_*` macro.
//!
//! `printk(KERN_WARNING "%s: up\n", ...)` holds one literal, `"\x01" "4" "%s: up\n"`.
//! Escaped as bytes it prints `"\x014%s: up\n"`, which a C compiler reads as the
//! single character 0x14 followed by `%s`; the hex escape swallows the level.
//! The macro is what the source said and recompiles to the same bytes.
//!
//! Only a literal the analysis tier reported
//! (`kuna_analysis::strings::kuna_kernlog`) is respelled, so every other image
//! prints as before.

use kuna_base::address::Address;
use crate::architecture::Architecture;

/// `include/linux/kern_levels.h`.
fn macro_name(level: u8) -> Option<&'static str> {
    Some(match level {
        b'0' => "KERN_EMERG",
        b'1' => "KERN_ALERT",
        b'2' => "KERN_CRIT",
        b'3' => "KERN_ERR",
        b'4' => "KERN_WARNING",
        b'5' => "KERN_NOTICE",
        b'6' => "KERN_INFO",
        b'7' => "KERN_DEBUG",
        b'c' => "KERN_CONT",
        b'd' => "KERN_DEFAULT",
        _ => return None,
    })
}

/// The macro for the prefix of the literal at `addr`, when it is one of the
/// module's level-prefixed message literals.
pub(crate) fn level_macro(arch: &Architecture, addr: &Address, buffer: &[u8]) -> Option<&'static str> {
    if arch.kernlog_literals.binary_search(&addr.get_offset()).is_err() {
        return None;
    }
    match buffer {
        [0x01, level, ..] => macro_name(*level),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kernel_level_has_its_macro() {
        for (level, name) in [(b'0', "KERN_EMERG"), (b'4', "KERN_WARNING"), (b'7', "KERN_DEBUG"), (b'c', "KERN_CONT"), (b'd', "KERN_DEFAULT")] {
            assert_eq!(macro_name(level), Some(name));
        }
        assert_eq!(macro_name(b'8'), None);
        assert_eq!(macro_name(b'x'), None);
    }
}
