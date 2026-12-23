//! (kuna `stringcalls`) Print a string or memory routine a compiler expanded
//! inline as the library call it stands for.
//!
//! The option has three parts. [`kuna_strloop`](crate::kuna_strloop) recovers the
//! calls MSVC expands to byte loops (`strlen`, `wcslen`, `strcmp`, `strcpy`).
//! [`kuna_strmerge`](crate::kuna_strmerge) joins the word and byte halves of a
//! copy and names one of a whole string `strcpy` or `strcat`. This file names the
//! copies, fills and compares the passes recovered as builtins:
//!
//! * `builtin_memcpy`, `builtin_memset`, `builtin_memcmp`, `builtin_strncpy` and
//!   `builtin_wcsncpy` print without the prefix, under the library's own name;
//! * a copy of a literal through its terminator is `strcpy(dst, "text")`, with
//!   no length: the bytes copied are read-only, and their only zero is the last;
//! * a compare with a literal through its terminator is `strcmp(p, "text")`.
//!   `memcmp(p, "text", 5)` stops at the first byte that differs, and no byte
//!   before the last of `"text"` is zero, so `p` ends before the fifth byte only
//!   where the two differ: both calls stop at the same place, and the sign of
//!   the result is the same.
//!
//! The element-wide fills (`builtin_memset16`/`32`/`64`) are no library call and
//! keep their names.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_num::opcodes::OpCode::*;

use crate::context::{OpId, VarnodeId};
use crate::dtype::Datatype;
use crate::funcdata::Funcdata;
use crate::userop::{
    BUILTIN_MEMCMP, BUILTIN_MEMCPY, BUILTIN_MEMSET, BUILTIN_STRCPY, BUILTIN_STRNCPY, BUILTIN_WCSCPY, BUILTIN_WCSNCPY,
};

/// The longest literal looked at, terminator included.
const MAX_LITERAL: u64 = 0x1000;

/// When an inlined string or memory routine prints as the library call:
/// `stringcalls off|auto|on`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StringCalls {
    /// Print the loop, and the recovered copies, fills and compares as builtins.
    #[default]
    Off,
    /// On an image of one of the Windows compiler models.
    Auto,
    /// On every image.
    On,
}

impl StringCalls {
    /// Does the option apply to an image whose compiler model is, or is not, one
    /// of the Windows ones?
    pub fn fires(self, windows: bool) -> bool {
        self == StringCalls::On || (self == StringCalls::Auto && windows)
    }

    /// The option's token for the value.
    pub fn name(self) -> &'static str {
        match self {
            StringCalls::Off => "off",
            StringCalls::Auto => "auto",
            StringCalls::On => "on",
        }
    }
}

/// Parse `option stringcalls off|auto|on` and produce the confirmation message.
pub fn parse_string_calls(p1: &str) -> KunaResult<(StringCalls, String)> {
    let mode = match p1.trim().to_ascii_lowercase().as_str() {
        "off" => StringCalls::Off,
        "auto" => StringCalls::Auto,
        "" | "on" => StringCalls::On,
        other => return Err(KunaError::parse(format!("Unknown stringcalls value: {other} (expected off|auto|on)"))),
    };
    Ok((mode, format!("Inlined string and memory routines as library calls set to {}", mode.name())))
}

/// The library name a CALLOTHER of builtin `id` prints under, and how many of
/// its inputs (the builtin's id among them) the call shows.
pub(crate) fn library_call(data: &Funcdata, op_id: OpId, id: u64) -> Option<(&'static str, i32)> {
    if !data.get_arch().string_calls {
        return None;
    }
    let inputs = data.obank().get(op_id)?.num_input();
    let literal = literal_operand(data, op_id).is_some();
    let call = match u32::try_from(id).ok()? {
        BUILTIN_MEMCPY if literal => ("strcpy", 3),
        BUILTIN_MEMCPY => ("memcpy", inputs),
        BUILTIN_MEMCMP if literal => ("strcmp", 3),
        BUILTIN_MEMCMP => ("memcmp", inputs),
        BUILTIN_MEMSET => ("memset", inputs),
        BUILTIN_STRNCPY => ("strncpy", inputs),
        BUILTIN_WCSNCPY => ("wcsncpy", inputs),
        // A copy of constant stores carries the count its store run had.
        BUILTIN_STRCPY => ("strcpy", 3),
        BUILTIN_WCSCPY => ("wcscpy", 3),
        _ => return None,
    };
    (!is_routine(data, call.0)).then_some(call)
}

/// Is the function the library routine `name` itself? A call to it there would
/// be one that never returns.
pub(crate) fn is_routine(data: &Funcdata, name: &str) -> bool {
    data.get_name().trim_start_matches('_') == name
}

/// The builtin a character-by-character copy of `bytes` is, `copy` being the one
/// that takes a count: without one when the only zero character is the last.
pub(crate) fn literal_copy(enabled: bool, copy: u32, bytes: &[u8]) -> u32 {
    let (whole, width) = match copy {
        BUILTIN_STRNCPY => (BUILTIN_STRCPY, 1),
        BUILTIN_WCSNCPY => (BUILTIN_WCSCPY, 2),
        _ => return copy,
    };
    if enabled && bytes.len() % width == 0 && ends_at_zero(bytes.chunks_exact(width).map(|c| c.iter().any(|&b| b != 0))) {
        whole
    } else {
        copy
    }
}

/// Of characters given as whether each is not zero, is the last the only zero?
fn ends_at_zero(characters: impl DoubleEndedIterator<Item = bool>) -> bool {
    let mut back = characters.rev();
    back.next() == Some(false) && back.next() == Some(true) && back.all(|set| set)
}

/// The slot of the literal a byte copy or compare runs through the terminator
/// of: the source of a copy, or either operand of a compare.
fn literal_operand(data: &Funcdata, op_id: OpId) -> Option<i32> {
    let o = data.obank().get(op_id).filter(|o| o.code() == CPUI_CALLOTHER && o.num_input() == 4)?;
    let constant = |slot: i32| data.vbank().get(o.get_in(slot)?).filter(|v| v.is_constant()).map(|v| v.get_offset());
    let slots: &[i32] = match constant(0)? as u32 {
        BUILTIN_MEMCPY => &[2],
        BUILTIN_MEMCMP => &[2, 1],
        _ => return None,
    };
    let length = constant(3).filter(|n| (2..=MAX_LITERAL).contains(n))?;
    slots.iter().copied().find(|&slot| {
        let text = || {
            let at = image_address(data, o.get_in(slot)?)?;
            let end = &at + (length as i64 - 1);
            let fixed = |a: &Address| data.get_arch().query_global_properties(a, 1, &Address::new_invalid()) & read_only() != 0;
            if !fixed(&at) || !fixed(&end) {
                return None;
            }
            let mut bytes = vec![0u8; length as usize];
            data.get_arch().loader_fill(&mut bytes, &at).ok()?;
            let readable = |b: &u8| matches!(b, b'\t' | b'\n' | b'\r' | 0x1b | 0x20..=0x7e);
            (ends_at_zero(bytes.iter().map(|&b| b != 0)) && bytes[..bytes.len() - 1].iter().all(readable)).then_some(())
        };
        text().is_some()
    })
}

/// Is this `memcmp` of a whole number of words, neither of them a literal? Its
/// operands are then `void *`: the length is no evidence of characters.
pub(crate) fn compares_elements(data: &Funcdata, op_id: OpId) -> bool {
    data.get_arch().string_calls
        && data
            .obank()
            .get(op_id)
            .and_then(|o| data.vbank().get(o.get_in(3)?))
            .is_some_and(|n| n.is_constant() && n.get_offset() % 4 == 0)
        && literal_operand(data, op_id).is_none()
}

fn read_only() -> u32 {
    crate::varnode::varnode_flags::readonly
}

/// The image address `v` is, when it is a constant: a plain one, or an offset
/// into the global scope.
fn image_address(data: &Funcdata, mut v: VarnodeId) -> Option<Address> {
    let space = data.get_arch().manage().get_default_data_space()?.clone();
    let mut offset = 0u64;
    for _ in 0..6 {
        let n = data.vbank().get(v)?;
        if n.is_constant() {
            return Some(Address::new(space, offset.wrapping_add(n.get_offset())));
        }
        let d = data.obank().get(n.get_def()?)?;
        let fixed = |slot: i32| data.vbank().get(d.get_in(slot)?).filter(|k| k.is_constant()).map(|k| k.get_offset());
        match d.code() {
            CPUI_COPY | CPUI_CAST => {}
            CPUI_PTRSUB | CPUI_INT_ADD => offset = offset.wrapping_add(fixed(1)?),
            CPUI_PTRADD => offset = offset.wrapping_add(fixed(1)?.wrapping_mul(fixed(2)?)),
            _ => return None,
        }
        v = d.get_in(0)?;
    }
    None
}

/// The type of an operand of a copy that prints as `strcpy`: `char *`. (A
/// compare's operands already have it.)
pub(crate) fn input_type(data: &Funcdata, op_id: OpId, slot: i32) -> Option<Rc<Datatype>> {
    if !data.get_arch().string_calls || !matches!(slot, 1 | 2) {
        return None;
    }
    let o = data.obank().get(op_id)?;
    let id = data.vbank().get(o.get_in(0)?)?.get_offset();
    if id != BUILTIN_MEMCPY as u64 || literal_operand(data, op_id).is_none() {
        return None;
    }
    let arch = data.get_arch();
    let types = arch.types()?;
    let word = arch.manage().get_default_data_space().map(|s| s.get_word_size()).unwrap_or(1);
    let pointer = data.vbank().get(o.get_in(slot)?)?.get_size();
    types.get_type_pointer(pointer, types.get_type_char(1).ok()?, word).ok()
}

#[cfg(test)]
#[path = "kuna_stringcalls/tests.rs"]
mod tests;
