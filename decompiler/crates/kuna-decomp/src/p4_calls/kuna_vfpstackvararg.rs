//! (kuna `armfloatargs`) A double an ARM hard-float function hands to a
//! printf-style call on the stack.
//!
//! The base standard a variadic call uses passes a double in an aligned core
//! register pair, or on the stack once the register it would start at is taken:
//! `show(int n, double d) { printf("n=%d v=%lf\n", n, d); }` stores its `d0`
//! with `vstr d0,[sp]` for `__printf_chk(2, fmt, n, d)`. That 8-byte store is the
//! input's only use, so it took the integer type of the store, and a caller that
//! computes the double dropped it. The store alone does not say the register held
//! a double: a NEON vector or a double's bits handed to `%llx` reach the same slot
//! the same way. The call's own format string does. [`double_slots`] reads it as
//! `varargformat` reads an integer format, lays the arguments it consumes out by
//! the soft-float model after the call's named parameters, and gives the stack
//! slots a floating conversion lands on.

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;

use crate::dtype::type_metatype;
use crate::fspec::{FuncCallSpecs, PrototypePieces};
use crate::funcdata::Funcdata;

/// The stack slots of the printf-style call `fc` whose format, by the base
/// standard, places a double there. The call must be one `varargformat` would
/// read: a locked `...` prototype whose last named parameter is a `char *`, not
/// a scanf, its format a constant pointer to bytes that cannot change
/// ([`super::kuna_formatwitness::pointed_readonly_format`]). Its arguments are
/// laid out by the soft-float model after the named parameters.
pub fn double_slots(data: &Funcdata, fc: &FuncCallSpecs) -> Vec<Address> {
    stack_kinds(data, fc)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, kind)| *kind == Arg::Double)
        .map(|(addr, _)| addr)
        .collect()
}

/// The constant pointer `vn` holds: a `PTRSUB` off the global base, which type
/// recovery has made of it by the time this runs, or what
/// [`super::kuna_varargforward::constant_value`] reads.
fn format_pointer(data: &Funcdata, vn: crate::context::VarnodeId) -> Option<(u64, int4)> {
    let v = data.vbank().get(vn)?;
    let def = v.get_def().and_then(|d| data.obank().get(d));
    if let Some(def) = def.filter(|d| d.code() == kuna_num::opcodes::OpCode::CPUI_PTRSUB) {
        let input = |slot| def.get_in(slot).and_then(|i| data.vbank().get(i)).filter(|i| i.is_constant());
        if let (Some(base), Some(offset)) = (input(0), input(1)) {
            let mask = if v.get_size() >= 8 { u64::MAX } else { (1u64 << (8 * v.get_size())) - 1 };
            return Some((base.get_offset().wrapping_add(offset.get_offset()) & mask, v.get_size()));
        }
    }
    super::kuna_varargforward::constant_value(data, vn, 0)
}

fn stack_kinds(data: &Funcdata, fc: &FuncCallSpecs) -> Option<Vec<(Address, Arg)>> {
    if !fc.is_dotdotdot() || !fc.proto().is_input_locked() || !fc.proto().has_model() || fc.get_name().contains("scanf")
    {
        return None;
    }
    let fixed = fc.proto().num_params();
    let format = fc.proto().get_param(fixed.checked_sub(1)?)?;
    if !format.get_type()?.get_ptr_to().is_some_and(|t| t.get_size() == 1 && t.is_char_print()) {
        return None;
    }
    let active = fc.active_input();
    let index = active.which_trial(&format.get_address(), format.get_size());
    if index < 0 {
        return None;
    }
    let call = data.obank().get(fc.get_op())?;
    let vn = call.get_in(active.get_trial(index).get_slot())?;
    let (value, width) = format_pointer(data, vn)?;
    let bytes = super::kuna_formatwitness::pointed_readonly_format(data, value, width, call.get_addr())?;
    let args = conversions(&bytes)?;
    let arch = data.get_arch();
    let types = arch.types()?;
    let model = arch.arm_helper_model.clone().or_else(|| arch.arm_base_model.clone())?;
    let mut pieces = PrototypePieces::default();
    fc.proto().get_pieces(&mut pieces);
    if pieces.first_var_arg_slot != pieces.intypes.len() as int4 {
        return None;
    }
    for arg in &args {
        let ty = match arg {
            Arg::Word => types.get_base(types.get_size_of_int(), type_metatype::TYPE_INT),
            Arg::Long => types.get_base(8, type_metatype::TYPE_INT),
            Arg::Double => types.get_base(8, type_metatype::TYPE_FLOAT),
        };
        pieces.intypes.push(ty.ok()?);
        pieces.innames.push(String::new());
    }
    let mut storage = Vec::new();
    model.assign_parameter_storage(&pieces, &mut storage, true, types, arch.manage()).ok()?;
    if storage.len() != pieces.intypes.len() + 1 {
        return None;
    }
    let on_stack = |a: &Address| a.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE);
    Some(
        storage
            .into_iter()
            .skip(fixed as usize + 1)
            .zip(args)
            .filter(|(p, _)| on_stack(&p.addr))
            .map(|(p, arg)| (p.addr, arg))
            .collect(),
    )
}

/// What one argument a format consumes is, for its placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arg {
    Word,
    Long,
    Double,
}

/// The arguments a printf format consumes, in order, on a 32-bit target, or
/// `None` for a format this reading does not cover (positional `%N$`, an unknown
/// conversion). msvcrt's `I64` size prefix reads a 64-bit integer, and its
/// `I32` and bare `I` a word.
pub(crate) fn conversions(fmt: &[u8]) -> Option<Vec<Arg>> {
    // An msvcrt size prefix at `i`, and whether it is 64-bit.
    let msvc = |i: usize| match fmt.get(i..i + 3) {
        Some(b"I64") => Some(true),
        Some(b"I32") => Some(false),
        _ => None,
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < fmt.len() {
        if fmt[i] != b'%' {
            i += 1;
            continue;
        }
        i += 1;
        if fmt.get(i) == Some(&b'%') {
            i += 1;
            continue;
        }
        let mut long = false;
        while fmt.get(i).is_some_and(|c| b"-+ #0'I".contains(c)) {
            match msvc(i) {
                Some(wide) => {
                    long |= wide;
                    i += 3;
                }
                None => i += 1,
            }
        }
        for field in 0..2 {
            if field == 1 {
                if fmt.get(i) != Some(&b'.') {
                    break;
                }
                i += 1;
            }
            if fmt.get(i) == Some(&b'*') {
                out.push(Arg::Word);
                i += 1;
            }
            while fmt.get(i).is_some_and(|c| c.is_ascii_digit()) {
                i += 1;
            }
            if fmt.get(i) == Some(&b'$') {
                return None;
            }
        }
        while let Some(&c) = fmt.get(i).filter(|c| b"hlLqjztI".contains(c)) {
            if let Some(wide) = msvc(i) {
                long |= wide;
                i += 3;
                continue;
            }
            long |= matches!(c, b'q' | b'j' | b'L') || (c == b'l' && fmt.get(i + 1) == Some(&b'l'));
            i += if c == b'l' && fmt.get(i + 1) == Some(&b'l') { 2 } else { 1 };
        }
        match *fmt.get(i)? {
            b'd' | b'i' | b'u' | b'o' | b'x' | b'X' => out.push(if long { Arg::Long } else { Arg::Word }),
            b'c' | b's' | b'p' | b'n' | b'C' | b'S' => out.push(Arg::Word),
            b'f' | b'F' | b'e' | b'E' | b'g' | b'G' | b'a' | b'A' => out.push(Arg::Double),
            b'm' => {}
            _ => return None,
        }
        i += 1;
    }
    Some(out)
}

#[cfg(test)]
#[path = "kuna_vfpstackvararg/tests.rs"]
mod tests;
