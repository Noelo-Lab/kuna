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
//! prints as before. Rust and Go read `\x01` as exactly two digits, so their
//! literal stays escaped. A project's header defines each macro its bodies use
//! ([`definition`]).

use crate::architecture::Architecture;
use crate::context::OpId;
use crate::funcdata::Funcdata;
use kuna_base::address::Address;
use kuna_base::types::uintb;
use kuna_num::opcodes::OpCode;

/// `include/linux/kern_levels.h`.
const LEVELS: [(u8, &str); 10] = [
    (b'0', "KERN_EMERG"),
    (b'1', "KERN_ALERT"),
    (b'2', "KERN_CRIT"),
    (b'3', "KERN_ERR"),
    (b'4', "KERN_WARNING"),
    (b'5', "KERN_NOTICE"),
    (b'6', "KERN_INFO"),
    (b'7', "KERN_DEBUG"),
    (b'c', "KERN_CONT"),
    (b'd', "KERN_DEFAULT"),
];

fn is_literal(arch: &Architecture, offset: uintb) -> bool {
    arch.kernlog_literals.binary_search(&offset).is_ok()
}

/// The macro for the prefix of the literal at `addr`, when it is one of the
/// module's level-prefixed message literals.
pub(crate) fn level_macro(arch: &Architecture, addr: &Address, buffer: &[u8]) -> Option<&'static str> {
    if !is_literal(arch, addr.get_offset()) {
        return None;
    }
    match buffer {
        [0x01, level, ..] => LEVELS.iter().find(|(l, _)| l == level).map(|&(_, name)| name),
        _ => None,
    }
}

/// Is `name` one of the level macros?
pub fn is_level_macro(name: &str) -> bool {
    LEVELS.iter().any(|&(_, macro_name)| macro_name == name)
}

/// The macro the printed literal `text` opens with and what it stands for:
/// `KERN_ERR` and `"\001" "3"`.
pub(crate) fn definition(text: &str) -> Option<(&'static str, String)> {
    let name = text.split(' ').next()?;
    LEVELS.iter().find(|&&(_, n)| n == name).map(|&(level, n)| (n, format!("\"\\001\" \"{}\"", level as char)))
}

/// Does `op` compare the constant `offset`, the address of a message literal?
/// No source compares a pointer with a message; the address is the end of the
/// table in front of the literal (`p != table + N`), and stays an address.
pub(crate) fn is_compared(arch: &Architecture, fd: &Funcdata, op: OpId, offset: uintb) -> bool {
    if !is_literal(arch, offset) {
        return false;
    }
    let compares = |op: OpId| {
        fd.obank().get(op).is_some_and(|o| {
            matches!(
                o.code(),
                OpCode::CPUI_INT_EQUAL
                    | OpCode::CPUI_INT_NOTEQUAL
                    | OpCode::CPUI_INT_LESS
                    | OpCode::CPUI_INT_LESSEQUAL
                    | OpCode::CPUI_INT_SLESS
                    | OpCode::CPUI_INT_SLESSEQUAL
            )
        })
    };
    let Some(o) = fd.obank().get(op) else { return false };
    match o.code() {
        // The literal's address, or a cast of it, and the one operation that reads it.
        OpCode::CPUI_PTRSUB | OpCode::CPUI_CAST | OpCode::CPUI_COPY => o
            .get_out()
            .and_then(|out| fd.vbank().get(out))
            .is_some_and(|v| v.is_implied() && v.descend_iter().any(compares)),
        _ => compares(op),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_printed_prefix_gives_its_definition() {
        assert_eq!(definition("KERN_WARNING \"%s: up\\n\""), Some(("KERN_WARNING", "\"\\001\" \"4\"".to_string())));
        assert_eq!(definition("KERN_CONT"), Some(("KERN_CONT", "\"\\001\" \"c\"".to_string())));
        for text in ["\"KERN_ERR x\"", "\"plain\"", "KERN_SOH", ""] {
            assert_eq!(definition(text), None);
        }
        assert!(is_level_macro("KERN_EMERG") && !is_level_macro("GENERIC_READ"));
    }
}
