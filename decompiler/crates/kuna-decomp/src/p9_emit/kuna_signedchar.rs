//! (kuna) `signedchar` — a signed byte read through plain `char` on a target
//! whose C compiler makes plain `char` unsigned.
//!
//! The core type `char` is a signed one-byte integer (`TYPE_INT` with the
//! character flag), as upstream's default compiler specs declare it, so a byte
//! loaded with `ldrsb`, widened with `sxtb` or compared signed is typed `char`.
//! The C names it `char`, and plain `char` is unsigned under the C ABI of
//! AArch64 and 32-bit ARM (AAPCS), PowerPC (System V and EABI) and RISC-V. Built
//! for the binary's own platform, `h ^ *p` then zero-extends the byte the binary
//! sign-extends, and `'\0' <= (char)b` holds for every byte, so a hash loop or a
//! high-bit test computes something else.
//!
//! On such a target the printer spells each read whose value depends on the
//! byte's sign as a read of `signed char` ([`plan`]): the input of a sign
//! extension, either operand of a signed comparison, division or remainder, the
//! value an arithmetic right shift shifts, and the input of an integer-to-float
//! conversion. A cast to `char` becomes a cast to `signed char`, a constant with
//! the top bit set prints as the negative value it is, and anything else is
//! wrapped in `(signed char)`, in place of a truncation's own `(char)`. A
//! `switch` over a plain `char` numbers its labels as the unsigned bytes they
//! are there. The type is the core signed byte that is not
//! `char` (`int1`, `signed char` under `ctypes`). Declarations, equality tests
//! and the byte arithmetic C computes alike either way keep plain `char`, so
//! text still reads as text. The IR is not changed.
//!
//! Apple's and Microsoft's ABIs keep plain `char` signed on the same processors
//! (an Apple container, the `AppleSilicon` language, a `windows` or `macosx`
//! compiler id), and so do x86, MIPS, SPARC and the other targets kuna knows;
//! a compiler spec's `<char_type signed="false"/>` (upstream's spelling, used by
//! Hexagon) marks any other target. See [`plain_char_unsigned`].

use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use kuna_num::opcodes::OpCode;

/// How a signed read of a plain `char` value prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spelling {
    /// The value is a cast to `char`, the CAST op here: cast to `signed char`
    /// instead.
    Cast(OpId),
    /// A constant with the top bit set: print it as the negative byte it is.
    Negative,
    /// Anything else: wrap it in `(signed char)`.
    Wrap,
}

/// Does the C compiler of the target treat plain `char` as unsigned? `archid`
/// is the language id with the compiler id appended, `apple` the loader's fact
/// that the image is an Apple container, and `cspec_unsigned` the compiler
/// spec's `<char_type signed="false"/>`.
pub fn plain_char_unsigned(archid: &str, apple: bool, cspec_unsigned: bool) -> bool {
    if cspec_unsigned {
        return true;
    }
    let processor = archid.split(':').next().unwrap_or("");
    let compiler = archid.rsplit(':').next().unwrap_or("");
    if apple
        || archid.contains(":AppleSilicon:")
        || compiler == "macosx"
        || crate::kuna_fastfailnoreturn::archid_is_windows(archid)
    {
        return false;
    }
    matches!(processor, "AARCH64" | "ARM" | "PowerPC" | "RISCV")
}

/// Is `ct` plain `char`: the one-byte signed integer named `char`, seen through
/// typedefs? A character type with another name, such as the `signed char` a
/// DWARF base type declares, already states its sign.
pub(crate) fn is_plain_char(ct: &Datatype) -> bool {
    let mut ct = ct;
    while let Some(base) = ct.get_typedef() {
        ct = base;
    }
    ct.get_metatype() == type_metatype::TYPE_INT
        && ct.get_size() == 1
        && ct.is_ascii()
        && !ct.is_enum_type()
        && ct.get_name() == "char"
}

/// Does `op` read `vn` as a signed value: the input of INT_SEXT or FLOAT_INT2FLOAT,
/// either operand of INT_SLESS, INT_SLESSEQUAL, INT_SDIV or INT_SREM, or the
/// value INT_SRIGHT shifts?
pub(crate) fn reads_signed(fd: &Funcdata, vn: VarnodeId, op: OpId) -> bool {
    let Some(o) = fd.obank().get(op) else { return false };
    match o.code() {
        OpCode::CPUI_INT_SEXT | OpCode::CPUI_FLOAT_INT2FLOAT | OpCode::CPUI_INT_SRIGHT => o.get_in(0) == Some(vn),
        OpCode::CPUI_INT_SLESS | OpCode::CPUI_INT_SLESSEQUAL | OpCode::CPUI_INT_SDIV | OpCode::CPUI_INT_SREM => {
            (0..o.num_input()).any(|slot| o.get_in(slot) == Some(vn))
        }
        _ => false,
    }
}

/// How `op`'s read of `vn` prints, or `None` when the read does not depend on
/// the sign of a plain `char` (or the sign is already explicit).
pub(crate) fn plan(fd: &Funcdata, vn: VarnodeId, op: OpId) -> Option<Spelling> {
    if !reads_signed(fd, vn, op) {
        return None;
    }
    let ct = fd.vn_type_read_facing(vn, op);
    let ct = match ct.get_array_base() {
        Some(elem) if elem.get_size() == ct.get_size() => elem,
        _ => ct,
    };
    if !is_plain_char(&ct) {
        return None;
    }
    let v = fd.vbank().get(vn)?;
    if v.is_constant() {
        return (v.get_offset() & 0x80 != 0).then_some(Spelling::Negative);
    }
    if v.is_implied() {
        if let Some(def) = v.get_def() {
            if fd.obank().get(def).is_some_and(|d| d.code() == OpCode::CPUI_CAST) {
                return Some(Spelling::Cast(def));
            }
        }
    }
    Some(Spelling::Wrap)
}

/// The truncation that computes `vn`, when `vn` prints as its expression at type
/// `char`.
pub(crate) fn char_piece(fd: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    let def = fd.vbank().get(vn).filter(|v| v.is_implied())?.get_def()?;
    let truncates = fd.obank().get(def)?.code() == OpCode::CPUI_SUBPIECE;
    (truncates && is_plain_char(&fd.vn_type_def_facing(vn))).then_some(def)
}

/// The type a signed read prints at: the core one-byte signed integer that is
/// not `char`.
pub(crate) fn signed_byte(arch: &Architecture) -> Option<std::rc::Rc<Datatype>> {
    arch.types().get_base_no_char(1, type_metatype::TYPE_INT).ok().filter(|t| !t.is_char_print())
}

#[cfg(test)]
mod tests;
