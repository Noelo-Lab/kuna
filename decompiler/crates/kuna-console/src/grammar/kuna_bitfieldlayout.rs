//! (kuna) Structs with bitfields laid out as GCC and Clang lay them out.
//!
//! Upstream's `assignContiguousBitfields` gives each run of bitfields
//! ceil(bits / 8) bytes at the first one's type alignment and starts the next
//! member after those bytes: `struct { char a; int b : 3; int c; }` gets `b` at
//! byte 4 and `c` at 8 in 12 bytes, where GCC and Clang put `b` at bit 8 and `c`
//! at byte 4 in 8. On a little-endian target whose compiler is not MSVC, a
//! struct with bitfields is laid out here by the rules GCC and Clang share:
//! - a bitfield takes the next free bit, unless from there it would span more
//!   units of its type's alignment than its type has; then it starts at the
//!   next such unit;
//! - a zero-width bitfield (`int : 0`) moves the next member to its type's
//!   alignment;
//! - a named bitfield raises the record's alignment to its type's, and on ARM's
//!   AAPCS an unnamed one does too;
//! - any other member starts at the next byte at its alignment.
//!
//! A run of named bitfields with no bits between them shares one container
//! over their bytes (at most 8), as upstream's run does, so a struct upstream
//! already laid out right keeps the same bitfields. The record is installed
//! verbatim ([`TypeFactory::set_fields_struct_raw`]).
//!
//! A big-endian, MSVC or 32-bit ARM APCS target (an `:apcs` compiler id, or
//! an Apple armv7 image) keeps upstream's layout, and an unnamed or zero-width
//! bitfield is refused there. Apple's arm64 follows the System V rules. On every target a bitfield must have
//! an integer, bool or enum type, a width no wider than that type (and at most
//! 64), and a nonzero width when it is named, as C requires.

use std::rc::Rc;

use kuna_base::error::KunaResult;
use kuna_base::types::{int4, uint4};
use kuna_decomp::dtype::{flags, type_metatype, BitfieldConvention, Datatype, TypeBitField, TypeField};

use super::{CParse, TypeDeclarator};

/// The width the grammar records for a zero-width bitfield (`int : 0`), since
/// a width of 0 means the member is not a bitfield.
pub(super) const ZERO_WIDTH: int4 = -1;

/// Where a member landed: a field at a byte offset, a named bitfield at a bit
/// offset, or neither (an unnamed bitfield or the flexible array member).
enum Placed {
    Field(i64),
    Bits(i64),
    Neither,
}

fn round_up(value: i64, align: i64) -> i64 {
    (value + align - 1) / align * align
}

impl CParse<'_> {
    /// Refuse a bitfield C does not allow: a type other than an integer, bool
    /// or enum, a width wider than the type (or than 64), or a named one of
    /// zero width.
    pub(super) fn check_bitfield(&mut self, decl: &TypeDeclarator, ty: &Datatype) -> KunaResult<()> {
        let bits = decl.get_num_bits();
        let width = match ty.get_metatype() {
            type_metatype::TYPE_BOOL => 1,
            type_metatype::TYPE_INT
            | type_metatype::TYPE_UINT
            | type_metatype::TYPE_ENUM_INT
            | type_metatype::TYPE_ENUM_UINT
            | type_metatype::TYPE_UNKNOWN => 8 * ty.get_size(),
            _ => return self.layout_error("A bitfield must have an integer, bool or enum type"),
        };
        if bits == ZERO_WIDTH && !decl.get_identifier().is_empty() {
            return self.layout_error("A named bitfield must have a nonzero width");
        }
        if bits > width {
            return self.layout_error("A bitfield is wider than its type");
        }
        if bits > 64 {
            return self.layout_error("A bitfield wider than 64 bits is not supported");
        }
        Ok(())
    }

    /// Check a union's bitfield. A union holds it as a member of its full type,
    /// so one whose bytes, rounded to its type's alignment, are fewer than its
    /// type's is refused, as GCC and Clang give the union that smaller size
    /// (`union { long long b : 3; }` is 4 bytes on i386). A target that keeps
    /// upstream's layout keeps the whole type, as MSVC does.
    pub(super) fn check_union_bitfield(&mut self, decl: &TypeDeclarator, ty: &Datatype) -> KunaResult<()> {
        self.check_bitfield(decl, ty)?;
        if decl.get_identifier().is_empty() {
            return self.layout_error("An unnamed bitfield in a union is not supported");
        }
        let bits = decl.get_num_bits();
        let align = ty.get_alignment().max(1);
        let storage = ((bits + 7) / 8 + align - 1) / align * align;
        if !self.keeps_upstream_layout() && storage < ty.get_size() {
            return self.layout_error("A union bitfield that GCC and Clang store in fewer bytes than its type is not supported");
        }
        Ok(())
    }

    /// Does this target keep upstream's bitfield layout: big-endian, MSVC, or
    /// 32-bit ARM's APCS, none of whose rules are modeled here?
    fn keeps_upstream_layout(&self) -> bool {
        matches!(self.factory.bitfield_convention(), BitfieldConvention::Msvc | BitfieldConvention::Apcs)
            || self.factory.is_big_endian()
    }

    /// Check the bitfields in `declist`, then lay the struct out as GCC and
    /// Clang do and complete `res`. `None` leaves a big-endian, MSVC or APCS
    /// target's struct to upstream's layout.
    pub(super) fn complete_bitfield_struct(
        &mut self,
        res: &Rc<Datatype>,
        declist: &[TypeDeclarator],
    ) -> KunaResult<Option<Rc<Datatype>>> {
        let flexible_tail = declist.last().is_some_and(TypeDeclarator::is_flexible_array);
        let mut types = Vec::with_capacity(declist.len());
        for (i, decl) in declist.iter().enumerate() {
            let is_flex = flexible_tail && i + 1 == declist.len();
            let valid = if is_flex { decl.is_valid_flexible()? } else { decl.is_valid()? };
            if !valid {
                return self.layout_error("Invalid structure declarator");
            }
            let ty = decl.build_type(self.factory, &self.org)?;
            let mut base = Rc::clone(&ty);
            while let Some(element) = base.get_array_base() {
                base = element;
            }
            if base.is_incomplete() || base.get_metatype() == type_metatype::TYPE_VOID {
                return self.layout_error("Record field has incomplete by-value type");
            }
            if decl.get_num_bits() != 0 {
                self.check_bitfield(decl, &ty)?;
            }
            types.push(ty);
        }
        let convention = self.factory.bitfield_convention();
        if self.keeps_upstream_layout() {
            let unnamed = declist
                .iter()
                .any(|decl| decl.get_num_bits() != 0 && (decl.get_num_bits() == ZERO_WIDTH || decl.get_identifier().is_empty()));
            if unnamed {
                return self.layout_error(
                    "An unnamed or zero-width bitfield is not supported on a big-endian, MSVC or ARM APCS target",
                );
            }
            return Ok(None);
        }
        let (mut pos, mut align) = (0i64, 1i64);
        let mut placed = Vec::with_capacity(declist.len());
        for (i, (decl, ty)) in declist.iter().zip(&types).enumerate() {
            let bits = decl.get_num_bits();
            let type_align = i64::from(ty.get_alignment().max(1));
            if flexible_tail && i + 1 == declist.len() {
                placed.push(Placed::Neither);
            } else if bits == 0 {
                let offset = round_up((pos + 7) / 8, type_align);
                pos = 8 * (offset + i64::from(ty.get_align_size()));
                align = align.max(type_align);
                placed.push(Placed::Field(offset));
            } else {
                let named = !decl.get_identifier().is_empty();
                if named || convention == BitfieldConvention::Aapcs {
                    align = align.max(type_align);
                }
                let unit = 8 * type_align;
                if bits == ZERO_WIDTH {
                    pos = round_up(pos, unit);
                    placed.push(Placed::Neither);
                    continue;
                }
                let width = i64::from(bits);
                if (pos % unit + width + unit - 1) / unit > 8 * i64::from(ty.get_size()) / unit {
                    pos = round_up(pos, unit);
                }
                placed.push(if named { Placed::Bits(pos) } else { Placed::Neither });
                pos += width;
            }
        }
        let mut end = (pos + 7) / 8;
        let mut flex_offset = None;
        if flexible_tail {
            let flex_align = i64::from(types[types.len() - 1].get_alignment().max(1));
            end = round_up(end, flex_align);
            align = align.max(flex_align);
            flex_offset = Some(end);
        }
        let size = round_up(end, align);
        let (Ok(size), Ok(align)) = (int4::try_from(size), int4::try_from(align)) else {
            return self.layout_error("A record larger than 2 GiB is not supported");
        };
        let mut fields = Vec::new();
        let mut runs: Vec<Vec<(usize, i64)>> = Vec::new();
        let mut joins = false;
        for (i, at) in placed.iter().enumerate() {
            match *at {
                Placed::Bits(bit) => {
                    let width = i64::from(declist[i].get_num_bits());
                    let fits = runs.last().is_some_and(|run| {
                        let start = run[0].1;
                        let (last, prev) = run[run.len() - 1];
                        prev + i64::from(declist[last].get_num_bits()) == bit && (bit + width + 7) / 8 - start / 8 <= 8
                    });
                    match runs.last_mut() {
                        Some(run) if joins && fits => run.push((i, bit)),
                        _ => runs.push(vec![(i, bit)]),
                    }
                    joins = true;
                }
                Placed::Field(offset) => {
                    let offset = offset as int4;
                    fields.push(TypeField::new(offset, offset, declist[i].get_identifier(), Rc::clone(&types[i])));
                    joins = false;
                }
                Placed::Neither => joins = false,
            }
        }
        if let Some(offset) = flex_offset {
            let i = declist.len() - 1;
            let offset = offset as int4;
            fields.push(TypeField::new(offset, offset, declist[i].get_identifier(), Rc::clone(&types[i])));
        }
        let mut bitlist = Vec::new();
        for run in &runs {
            let (last, last_bit) = run[run.len() - 1];
            let byte_offset = run[0].1 / 8;
            let byte_size = (last_bit + i64::from(declist[last].get_num_bits()) + 7) / 8 - byte_offset;
            for &(i, bit) in run {
                let decl = &declist[i];
                let mut field = TypeBitField::new(bitlist.len() as int4, decl.get_num_bits(), false, decl.get_identifier(), Rc::clone(&types[i]));
                field.byte_offset = byte_offset as int4;
                field.byte_size = byte_size as int4;
                field.least_sig_bit = (bit - 8 * byte_offset) as int4;
                bitlist.push(field);
            }
        }
        if fields.is_empty() && bitlist.is_empty() {
            return self.layout_error("A struct with no named members is not supported");
        }
        let mut extra: uint4 = if flexible_tail { flags::variable_length } else { 0 };
        if !bitlist.is_empty() || fields.iter().any(|f| f.field_type.has_bitfields()) {
            extra |= flags::has_bitfields;
        }
        match self.factory.set_fields_struct_raw(res, fields, bitlist, size, align, extra) {
            Ok(done) => Ok(Some(done)),
            Err(err) => self.layout_error(err.explain()),
        }
    }
}

#[cfg(test)]
mod tests;
