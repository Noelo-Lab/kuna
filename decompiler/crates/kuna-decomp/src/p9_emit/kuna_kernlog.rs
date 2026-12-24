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
use crate::context::{OpId, VarnodeId};
use crate::dtype::type_metatype;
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

fn is_literal(literals: &[u64], offset: uintb) -> bool {
    literals.binary_search(&offset).is_ok()
}

/// The macro for the prefix of the literal at `addr`, when it is one of the
/// module's level-prefixed message literals.
pub(crate) fn level_macro(arch: &Architecture, addr: &Address, buffer: &[u8]) -> Option<&'static str> {
    if !is_literal(&arch.kernlog_literals, addr.get_offset()) {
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

fn is_comparison(code: OpCode) -> bool {
    matches!(
        code,
        OpCode::CPUI_INT_EQUAL
            | OpCode::CPUI_INT_NOTEQUAL
            | OpCode::CPUI_INT_LESS
            | OpCode::CPUI_INT_LESSEQUAL
            | OpCode::CPUI_INT_SLESS
            | OpCode::CPUI_INT_SLESSEQUAL
    )
}

/// Does `op` compare with `addr`, where a message literal starts? No source
/// compares a pointer with a message: the address is the end of the table in
/// front of it (`p != table + N`). As a reference to the literal it would give
/// the walking pointer the literal's type, so it stays a constant.
pub(crate) fn is_table_end(fd: &Funcdata, op: OpId, addr: &Address) -> bool {
    is_literal(&fd.get_arch().kernlog_literals, addr.get_offset()) && fd.obank().get(op).is_some_and(|o| is_comparison(o.code()))
}

/// Is the constant `vn` that `op` reads the address of a message literal
/// (`offset`) used as something else than text? The address where a message
/// starts is also the end of the table in front of it, and stays an address
/// there, whatever casts and variables stand in between.
pub(crate) fn is_address_only(arch: &Architecture, fd: &Funcdata, op: OpId, vn: VarnodeId, offset: uintb) -> bool {
    is_literal(&arch.kernlog_literals, offset) && is_used_as_address(fd, op, vn)
}

/// Is `vn` a pointer to an object of more than one byte (`short *`, a structure)?
fn points_to_object(fd: &Funcdata, vn: VarnodeId) -> bool {
    let Some(to) = fd.vbank().get(vn).and_then(|v| v.get_type().get_ptr_to()) else { return false };
    let to = to.get_array_base().unwrap_or(to);
    to.get_size() > 1 && !matches!(to.get_metatype(), type_metatype::TYPE_VOID | type_metatype::TYPE_UNKNOWN)
}

/// Follow the address `vn` that `op` reads through copies, casts, extensions,
/// zero offsets and phis. It is no text when it is compared with another
/// address, passed, stored or returned as a pointer to an object, or, inside the
/// expression that prints it, read through, indexed or computed with.
fn is_used_as_address(fd: &Funcdata, op: OpId, vn: VarnodeId) -> bool {
    /// The most values followed.
    const LIMIT: usize = 256;
    let mut seen = Vec::new();
    // Each reader, the value it reads, and whether that value prints in place.
    let mut work = vec![(op, vn, true)];
    // A symbol reference is `PTRSUB(spacebase, address)`: its output is the address.
    let reference = fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_PTRSUB && o.get_in(1) == Some(vn));
    if let Some(out) = reference.and_then(|o| o.get_out()) {
        work.clear();
        push_readers(fd, out, true, &mut work);
        seen.push(out);
    }
    while let Some((op, vn, in_place)) = work.pop() {
        let Some(o) = fd.obank().get(op) else { continue };
        let slot = o.get_slot(vn);
        let constant = |slot| o.get_in(slot).and_then(|v| fd.vbank().get(v)).filter(|v| v.is_constant()).map(|v| v.get_offset());
        let follow = match o.code() {
            code if is_comparison(code) => {
                if constant(1 - slot).is_none() {
                    return true;
                }
                false
            }
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER | OpCode::CPUI_RETURN => {
                if slot >= 1 && points_to_object(fd, vn) {
                    return true;
                }
                false
            }
            OpCode::CPUI_STORE if slot == 2 => {
                if points_to_object(fd, vn) {
                    return true;
                }
                false
            }
            OpCode::CPUI_COPY
            | OpCode::CPUI_CAST
            | OpCode::CPUI_MULTIEQUAL
            | OpCode::CPUI_INT_ZEXT
            | OpCode::CPUI_INT_SEXT
            | OpCode::CPUI_SUBPIECE => true,
            OpCode::CPUI_INDIRECT => slot == 0,
            OpCode::CPUI_PTRSUB | OpCode::CPUI_PTRADD | OpCode::CPUI_INT_ADD
                if slot < 2 && constant(1 - slot) == Some(0) =>
            {
                true
            }
            OpCode::CPUI_PIECE => false,
            _ => {
                if in_place {
                    return true;
                }
                false
            }
        };
        if let Some(out) = o.get_out().filter(|out| follow && !seen.contains(out)) {
            if seen.len() == LIMIT {
                return true;
            }
            seen.push(out);
            let implied = fd.vbank().get(out).is_some_and(|v| v.is_implied());
            push_readers(fd, out, in_place && implied, &mut work);
        }
    }
    false
}

/// Add the operations that read `vn`.
fn push_readers(fd: &Funcdata, vn: VarnodeId, in_place: bool, work: &mut Vec<(OpId, VarnodeId, bool)>) {
    if let Some(v) = fd.vbank().get(vn) {
        work.extend(v.descend_iter().map(|op| (op, vn, in_place)));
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
