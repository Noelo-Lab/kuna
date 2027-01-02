//! (kuna) Floating values whose bits the C of Carmel's compiler would not keep
//! ([`crate::kuna_wordc`]).
//!
//! The processor has no floating point. The compiler calls its library for
//! every operator on a `float` or `double`, unary minus included, and the
//! library returns a zero without a sign and a denormalized operand with the
//! sign it had, so `-x` is not a change of the sign bit. A sign operation in
//! the IR only ever comes from integer code that changes that bit
//! (`floatsign`, `floatsigncleanup`), since the library's own work stays a
//! call. It prints as that bit operation ([`PrintC::push_float_sign`]).
//!
//! The compiler has no literal for some values either. It packs a denormalized
//! number as if it were a normal one, drops the sign of a zero, and has no
//! spelling of an infinity or a NaN. Those print by their bits
//! ([`PrintC::push_float_literal_bits`]).

use kuna_num::float::floatclass;
use kuna_num::opcodes::OpCode;

use super::printc::{op_key, tokens, PrintC};
use super::printlanguage::{Atom, SyntaxHighlight, TagType};
use crate::architecture::Architecture;
use crate::context::OpId;
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;

impl PrintC {
    /// Print a `FLOAT_NEG` or `FLOAT_ABS` of a `float` as `x ^ 0x80000000` or
    /// `x & 0x7fffffff` on its bits, and one of a `double` as a helper that does
    /// that. False, with nothing printed, for another op.
    pub(super) fn push_float_sign(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        let Some(o) = fd.obank().get(op).filter(|_| self.prints_words()) else { return false };
        let (token, mask, helper) = match o.code() {
            OpCode::CPUI_FLOAT_NEG => (&tokens::BITWISE_XOR, "0x80000000", "NEGATE_DOUBLE"),
            OpCode::CPUI_FLOAT_ABS => (&tokens::BITWISE_AND, "0x7fffffff", "ABS_DOUBLE"),
            _ => return false,
        };
        let Some((input, size)) = o.get_in(0).and_then(|vn| Some((vn, fd.vbank().get(vn)?.get_size()))) else { return false };
        let stored = crate::kuna_bitcast::word_result(fd, op);
        match (size, &stored) {
            (4, _) => {}
            (8, _) => {
                if stored.is_some() {
                    self.push_double_bits_open(op);
                }
                self.unit_calls.record_float(helper, 8);
                self.open_call(op, helper, 1);
                self.push_vn_ir(fd, arch, input, op);
                return true;
            }
            _ => return false,
        }
        match stored {
            // An integer variable takes the bits as they are.
            Some(ty) if ty.get_metatype() == type_metatype::TYPE_INT => self.push_cast_open(&ty, op),
            Some(_) => {}
            None => self.push_bits_float_open(op),
        }
        self.push_op(token, Some(op_key(op)));
        // Bits that only now became a `float` need no trip through one.
        let bits = fd.vbank().get(input).filter(|v| v.is_implied()).and_then(|v| v.get_def()).and_then(|cast| {
            let printed = |vn, slot| self.partial_piece_type(fd, arch, vn, cast, slot);
            let transfer = crate::kuna_bitcast::storage_transfer(fd, cast, printed)?;
            (transfer.to_float && !transfer.source_pointer).then_some((transfer.input, cast))
        });
        match bits {
            Some((bits, cast)) => self.push_vn_ir(fd, arch, bits, cast),
            None => {
                self.push_float_bits_open(arch, op, false);
                self.push_vn_ir(fd, arch, input, op);
            }
        }
        self.push_atom(&Atom::with_op(mask, TagType::Syntax, SyntaxHighlight::const_color, op_key(op)));
        true
    }

    /// Print the floating constant `value` by its bits where the compiler has no
    /// literal for it. False, with nothing printed, where it has.
    pub(super) fn push_float_literal_bits(&mut self, arch: &Architecture, value: u64, size: i32, op: OpId) -> bool {
        if !self.prints_words() || !matches!(size, 4 | 8) {
            return false;
        }
        let Some(format) = arch.translate().get_float_format(size) else { return false };
        let literal = match format.get_host_float(value).1 {
            floatclass::normalized => true,
            floatclass::zero => value == 0,
            _ => false,
        };
        if !literal && size == 4 {
            self.push_bits_float_open(op);
            self.push_constant_ir(value, 4, op);
        } else if !literal {
            self.push_bits_double_open(op);
            self.push_double_constant(value, op);
        }
        !literal
    }
}
