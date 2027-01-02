//! The eight bytes of a `double` in C for ccarm, which has no integer of that size.
//!
//! The processor moves a `double` as two 32-bit words, in two accumulators or in
//! four words of memory, so its bits meet integer code wherever a function takes,
//! returns or copies one. Other compilers get a union with `unsigned long long`.
//! Here the header's `undefined8` is a structure: `DOUBLE_BITS` and `BITS_DOUBLE`
//! move the bits, `CONCAT44` joins two words, `SUB84` takes bytes out, and `AND8`,
//! `OR8` and `XOR8` combine two values. These bit transfers preserve signed zero,
//! NaN payloads and denormals. Integer arithmetic uses the same two words
//! without converting the bit pattern to a floating-point number.
//!
//! An accumulator has a byte more than the word of a `double` in it. A function
//! that reads that byte of an argument takes it from state that its caller sets
//! ([`super::kuna_entryguard`]).

use kuna_num::opcodes::OpCode;

use super::kuna_wideword::{below_casts, constant, size};
use super::printc::PrintC;
use crate::architecture::Architecture;
use crate::context::{HighVariableId, OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;

/// The low 32 bits of an accumulator are the argument, the byte above is not.
pub(super) const ACCUMULATOR: i32 = 5;
const MINUS_ONE: u64 = 0xff_ffff_ffff;

/// Whether a value of type `ty` is a `double` or an integer of its size, not a
/// structure with members of its own.
pub(super) fn is_double_word(ty: &Datatype) -> bool {
    use type_metatype::*;
    ty.get_size() == 8 && matches!(ty.get_metatype(), TYPE_FLOAT | TYPE_INT | TYPE_UINT | TYPE_UNKNOWN)
}

/// Whether `high` is an argument accumulator that is only read for the byte
/// above the argument.
pub(super) fn is_guard_input(fd: &Funcdata, high: HighVariableId) -> bool {
    let Some(h) = fd.high_bank().get(high).filter(|h| h.num_instances() == 1) else { return false };
    let vn = h.get_instance(0);
    fd.vbank().get(vn).is_some_and(|v| v.is_input() && v.get_size() == ACCUMULATOR) && reads_guard(fd, vn)
}

/// Whether no reader of `vn` depends on its low 32 bits.
fn reads_guard(fd: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = fd.vbank().get(vn) else { return false };
    v.descend_iter().all(|reader| {
        let Some(o) = fd.obank().get(reader) else { return false };
        let value = |slot: i32| o.get_in(slot).and_then(|input| constant(fd, input));
        match o.code() {
            OpCode::CPUI_CAST => o.get_out().is_some_and(|out| reads_guard(fd, out)),
            OpCode::CPUI_SUBPIECE => value(1) == Some(4),
            OpCode::CPUI_INT_RIGHT | OpCode::CPUI_INT_SRIGHT => value(1).is_some_and(|count| count >= 32),
            // Tests of the sign: v < 0, -1 < v, v <= -1 and 0 <= v.
            OpCode::CPUI_INT_SLESS => value(1) == Some(0) || value(0) == Some(MINUS_ONE),
            OpCode::CPUI_INT_SLESSEQUAL => value(1) == Some(MINUS_ONE) || value(0) == Some(0),
            _ => false,
        }
    })
}

impl PrintC {
    /// Print supported bit transfers and integer operations with an eight-byte
    /// operand or result. Return false without printing for other operations.
    pub(super) fn op_double_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        let Some(o) = fd.obank().get(op) else { return false };
        let (Some(out), Some(a)) = (o.get_out(), o.get_in(0)) else { return false };
        if !is_double_word(&fd.vn_type_def_facing(out)) {
            return false;
        }
        match (o.code(), o.get_in(1)) {
            (OpCode::CPUI_PIECE, Some(b)) if size(fd, a) == 4 && size(fd, b) == 4 => {
                self.wide_open(op, "CONCAT44", 8, 2);
                self.push_word(fd, arch, a, op, false);
                self.push_word(fd, arch, b, op, false);
            }
            // A join with one half zero simplifies to a zero extension or
            // a shift. Neither C's cast nor its shift accepts a structure.
            (OpCode::CPUI_INT_ZEXT, _) if size(fd, a) <= 4 => {
                self.wide_open(op, "CONCAT44", 8, 2);
                self.push_constant_ir(0, 4, op);
                self.push_word(fd, arch, a, op, false);
            }
            (OpCode::CPUI_INT_LEFT | OpCode::CPUI_INT_RIGHT, Some(b))
                if constant(fd, b) == Some(32) && is_double_word(&fd.vn_type_read_facing(a, op)) =>
            {
                let left = o.code() == OpCode::CPUI_INT_LEFT;
                self.wide_open(op, "CONCAT44", 8, 2);
                if !left {
                    self.push_constant_ir(0, 4, op);
                }
                self.push_pair_half(fd, arch, a, op, left);
                if left {
                    self.push_constant_ir(0, 4, op);
                }
            }
            (OpCode::CPUI_INT_ZEXT, _) if matches!(size(fd, a), ACCUMULATOR | 6)
                && matches!(fd.vn_type_read_facing(a, op).get_metatype(),
                    type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN) =>
            {
                self.wide_open(op, if size(fd, a) == 6 { "ZEXT68" } else { "ZEXT58" }, 8, 1);
                self.push_vn_ir(fd, arch, a, op);
            }
            (OpCode::CPUI_INT_SEXT, _) if size(fd, a) == ACCUMULATOR => {
                self.wide_open(op, "SEXT58", 8, 1);
                self.push_vn_ir(fd, arch, a, op);
            }
            (OpCode::CPUI_INT_LEFT | OpCode::CPUI_INT_RIGHT | OpCode::CPUI_INT_SRIGHT, Some(b))
                if size(fd, b) <= 4 && is_double_word(&fd.vn_type_read_facing(a, op)) =>
            {
                let name = match o.code() {
                    OpCode::CPUI_INT_LEFT => "SHL8",
                    OpCode::CPUI_INT_SRIGHT => "SAR8",
                    _ => "SHR8",
                };
                self.wide_open(op, name, 8, 2);
                self.push_double_word(fd, arch, a, op);
                self.push_word(fd, arch, b, op, false);
            }
            (OpCode::CPUI_INT_2COMP, _) if is_double_word(&fd.vn_type_read_facing(a, op)) => {
                self.wide_open(op, "NEG8", 8, 1);
                self.push_double_word(fd, arch, a, op);
            }
            (OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB, Some(b)) if is_double_word(&fd.vn_type_read_facing(a, op))
                && is_double_word(&fd.vn_type_read_facing(b, op)) =>
            {
                self.wide_open(op, if o.code() == OpCode::CPUI_INT_ADD { "ADD8" } else { "SUB8" }, 8, 2);
                self.push_double_word(fd, arch, a, op);
                self.push_double_word(fd, arch, b, op);
            }
            (OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR, Some(b)) => {
                let name = match o.code() {
                    OpCode::CPUI_INT_AND => "AND8",
                    OpCode::CPUI_INT_OR => "OR8",
                    _ => "XOR8",
                };
                self.wide_open(op, name, 8, 2);
                self.push_double_word(fd, arch, a, op);
                self.push_double_word(fd, arch, b, op);
            }
            (OpCode::CPUI_CAST, _) if is_double_word(&fd.vn_type_read_facing(a, op)) => {
                let printed = |vn, slot| self.partial_piece_type(fd, arch, vn, op, slot);
                if crate::kuna_bitcast::storage_transfer(fd, op, printed).is_some() {
                    return false;
                }
                let float = |ty: &Datatype| ty.get_metatype() == type_metatype::TYPE_FLOAT;
                if float(&fd.vn_type_def_facing(out)) || float(&fd.vn_type_read_facing(a, op)) {
                    return false;
                }
                self.push_double_word(fd, arch, a, op);
            }
            _ => return false,
        }
        true
    }

    /// The long left after a logical shift by one long. If the source was
    /// just widened, take the low half directly instead of building a pair.
    fn push_pair_half(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId, low: bool) {
        if low {
            let (inner, _) = below_casts(fd, vn, op);
            let from = fd.vbank().get(inner).filter(|v| v.is_implied()).and_then(|v| v.get_def());
            if let Some(extend) = from {
                let input = fd.obank().get(extend).filter(|o| o.code() == OpCode::CPUI_INT_ZEXT).and_then(|o| o.get_in(0));
                if let Some(input) = input.filter(|&input| size(fd, input) <= 4) {
                    self.push_word(fd, arch, input, extend, false);
                    return;
                }
            }
        }
        self.wide_open(op, "SUB84", 4, 2);
        self.push_double_word(fd, arch, vn, op);
        self.push_constant_ir(if low { 0 } else { 4 }, 4, op);
    }

    /// Print a transfer between a `double` and an integer of its size.
    pub(super) fn push_double_transfer(
        &mut self, fd: &Funcdata, arch: &Architecture, op: OpId, input: VarnodeId, to_float: bool,
    ) {
        if to_float {
            self.push_bits_double_open(op);
            self.push_integer_word(fd, arch, input, op);
        } else if let Some(value) = constant(fd, input) {
            self.push_double_constant(value, op);
        } else {
            self.push_double_bits_open(op);
            self.push_vn_ir_body(fd, arch, input, op);
        }
    }

    /// The eight bytes of `vn`, a `double` or an integer, as an `undefined8`.
    pub(super) fn push_double_word(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId) {
        if let Some((double, reader)) = self.float_source(fd, arch, vn, op) {
            self.push_double_bits_open(op);
            self.push_vn_ir_body(fd, arch, double, reader);
        } else {
            self.push_integer_word(fd, arch, vn, op);
        }
    }

    /// An eight-byte integer. C has no cast to a structure, and needs none.
    fn push_integer_word(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId) {
        let (vn, reader) = below_casts(fd, vn, op);
        match constant(fd, vn) {
            Some(value) => self.push_double_constant(value, op),
            None => self.push_vn_ir_body(fd, arch, vn, reader),
        }
    }

    pub(super) fn push_double_constant(&mut self, value: u64, op: OpId) {
        self.wide_open(op, "CONCAT44", 8, 2);
        self.push_constant_ir(value >> 32, 4, op);
        self.push_constant_ir(value & 0xffff_ffff, 4, op);
    }

    /// Open the bits of the `double` pushed next.
    pub(super) fn push_double_bits_open(&mut self, op: OpId) {
        self.wide_open(op, "DOUBLE_BITS", 8, 1);
    }

    /// Open the `double` that the eight bytes pushed next are.
    pub(super) fn push_bits_double_open(&mut self, op: OpId) {
        self.unit_calls.record_float("BITS_DOUBLE", 8);
        self.open_call(op, "BITS_DOUBLE", 1);
    }
}
