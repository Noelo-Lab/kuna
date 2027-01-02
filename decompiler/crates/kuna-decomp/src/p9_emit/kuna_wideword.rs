//! (kuna) Five-byte values in C for a compiler with no integer wider than 32
//! bits ([`crate::kuna_wordc`]).
//!
//! `undefined5` is a structure there, so no C operator or cast takes one. An
//! op that reads or writes a five-byte value prints as a call of a helper on
//! that structure, chosen from the op and its operand sizes. The compiler's own
//! 40-bit `_accum` is not usable instead: it is a fixed-point type, whose
//! conversions scale and whose sums saturate by the machine's mode, while the
//! ops here are exact modulo 2^40.
//!
//! The upper word of the structure is always 0 to 0xff. Every helper relies on
//! that and restores it. [`definition`] gives the C of each, complete by
//! itself, and the header defines those the code calls.
//!
//! A `float` read or written as part of such a value keeps its bits: C would
//! convert its number, so `FLOAT_BITS` and `BITS_FLOAT` move them. The compiler
//! has no compound literal, and its `int` is half a `float`, so the same two
//! calls stand for the union that reinterprets a 32-bit value elsewhere.
//!
//! A product of two extended words fits in 32 bits and is computed there.

use kuna_num::opcodes::OpCode;

use super::kuna_widedouble::is_double_word;
use super::printc::{op_key, token_negate, tokens, PrintC};
use super::printlanguage::{modifiers, Atom, SyntaxHighlight, TagType};
use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;

const SIZE: i32 = 5;
const MASK: u64 = 0xff_ffff_ffff;

/// Whether `op` reads or writes a value that is a structure in C.
pub(super) fn involves(fd: &Funcdata, op: OpId) -> bool {
    let structure = |vn| matches!(size(fd, vn), SIZE | 6 | 8);
    fd.obank().get(op).is_some_and(|o| {
        o.get_out().is_some_and(structure) || (0..o.num_input()).filter_map(|i| o.get_in(i)).any(structure)
    })
}

pub(super) fn size(fd: &Funcdata, vn: VarnodeId) -> i32 {
    fd.vbank().get(vn).map_or(0, |v| v.get_size())
}

pub(super) fn constant(fd: &Funcdata, vn: VarnodeId) -> Option<u64> {
    fd.vbank().get(vn).filter(|v| v.is_constant()).map(|v| v.get_offset())
}

/// A shift count is passed as an `unsigned long`.
fn is_count(fd: &Funcdata, vn: VarnodeId) -> bool {
    size(fd, vn) <= 4 || fd.vbank().get(vn).is_some_and(|v| size(fd, vn) == SIZE && v.get_nz_mask() >> 32 == 0)
}

/// The op that computes `vn` where it is printed.
fn implied_def(fd: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    fd.vbank().get(vn).filter(|v| v.is_implied())?.get_def()
}

/// `vn` without the integer casts printed around it, and the op reading that.
pub(super) fn below_casts(fd: &Funcdata, mut vn: VarnodeId, mut reader: OpId) -> (VarnodeId, OpId) {
    while let Some(cast) = implied_def(fd, vn) {
        let input = fd.obank().get(cast).filter(|o| o.code() == OpCode::CPUI_CAST).and_then(|o| o.get_in(0));
        let Some(input) = input.filter(|&input| {
            size(fd, input) == size(fd, vn)
                && fd.vn_type_read_facing(input, cast).get_metatype() != type_metatype::TYPE_FLOAT
        }) else { break };
        (vn, reader) = (input, cast);
    }
    (vn, reader)
}

/// Whether an op of a float type also prints as one. An integer op, or two
/// joined halves, prints as an integer whatever its output's type.
fn computes_float(code: OpCode) -> bool {
    use OpCode::*;
    matches!(code, CPUI_LOAD | CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER | CPUI_COPY | CPUI_CAST | CPUI_SUBPIECE
        | CPUI_FLOAT_ADD | CPUI_FLOAT_SUB | CPUI_FLOAT_MULT | CPUI_FLOAT_DIV | CPUI_FLOAT_NEG | CPUI_FLOAT_ABS
        | CPUI_FLOAT_SQRT | CPUI_FLOAT_CEIL | CPUI_FLOAT_FLOOR | CPUI_FLOAT_ROUND | CPUI_FLOAT_INT2FLOAT
        | CPUI_FLOAT_FLOAT2FLOAT)
}

/// Whether `vn` prints through [`PrintC::push_wide_piece`], in its own type.
fn is_wide_piece(fd: &Funcdata, vn: VarnodeId) -> bool {
    implied_def(fd, vn).and_then(|def| fd.obank().get(def)).is_some_and(|o| {
        o.code() == OpCode::CPUI_SUBPIECE && o.get_in(0).is_some_and(|input| matches!(size(fd, input), SIZE | 6 | 8))
    })
}

/// The bytes of `vn` from `offset` as bytes of what `vn` is shifted right from:
/// that value, the op reading it and the offset there.
fn unshifted(fd: &Funcdata, vn: VarnodeId, reader: OpId, offset: u64, width: i32) -> (VarnodeId, OpId, u64) {
    let moved = || {
        let def = implied_def(fd, vn)?;
        let o = fd.obank().get(def)?;
        // Bytes past the end are zero, which a signed shift does not give.
        let end = match o.code() {
            OpCode::CPUI_INT_RIGHT => 1,
            OpCode::CPUI_INT_SRIGHT => width as u64,
            _ => return None,
        };
        let (input, count) = (o.get_in(0)?, constant(fd, o.get_in(1)?)?);
        let from = offset.checked_add(count / 8)?;
        let whole = size(fd, vn);
        (size(fd, input) == whole && count % 8 == 0 && from.checked_add(end)? <= whole as u64).then_some((input, def, from))
    };
    moved().unwrap_or((vn, reader, offset))
}

/// What a five-byte value that fits in 17 bits was extended from: a word, or
/// the constant itself.
struct Factor {
    vn: VarnodeId,
    reader: OpId,
    signed: bool,
}

fn factor(fd: &Funcdata, vn: VarnodeId, reader: OpId) -> Option<Factor> {
    if let Some(value) = constant(fd, vn) {
        let value = value & MASK;
        let signed = value > MASK - 0x8000;
        return (signed || value <= 0xffff).then_some(Factor { vn, reader, signed });
    }
    let def = implied_def(fd, vn)?;
    let o = fd.obank().get(def)?;
    let signed = match o.code() {
        OpCode::CPUI_INT_SEXT => true,
        OpCode::CPUI_INT_ZEXT => false,
        _ => return None,
    };
    let vn = o.get_in(0)?;
    (size(fd, vn) == 2).then_some(Factor { vn, reader: def, signed })
}

impl PrintC {
    /// Print `op` on five-byte values as helper calls. False, with nothing
    /// printed, for an op that has no such value or that no helper computes.
    pub(super) fn op_wide_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        use OpCode::*;
        let Some(o) = fd.obank().get(op) else { return false };
        let (code, out, Some(a)) = (o.code(), o.get_out(), o.get_in(0)) else { return false };
        let b = o.get_in(1);
        let (out_size, a_size) = (out.map_or(0, |vn| size(fd, vn)), size(fd, a));
        let wide = out_size == SIZE && a_size == SIZE;
        match (code, b) {
            (CPUI_CAST, _) if wide => self.push_vn_ir(fd, arch, a, op),
            (CPUI_INT_2COMP, _) if wide => self.wide_call(fd, arch, op, "NEG5", &[a]),
            (CPUI_INT_NEGATE, _) if wide => self.wide_call(fd, arch, op, "NOT5", &[a]),
            (CPUI_LZCOUNT, _) if a_size == SIZE => self.wide_call(fd, arch, op, "LZCOUNT5", &[a]),
            (CPUI_POPCOUNT, _) if a_size == SIZE => self.wide_call(fd, arch, op, "POPCOUNT5", &[a]),
            (CPUI_INT_MULT, Some(b)) if wide => match (factor(fd, a, op), factor(fd, b, op)) {
                (Some(a), Some(b)) => self.push_word_product(fd, arch, op, a, b),
                _ => self.wide_call(fd, arch, op, "MUL5", &[a, b]),
            },
            // A six-byte pair with a zero low long can fold to an extension and
            // a shift. Only the original low word survives in the high part.
            (CPUI_INT_LEFT, Some(b)) if out_size == 6 && a_size == 6 && constant(fd, b) == Some(32) => {
                let Some(ext) = implied_def(fd, a) else { return false };
                let Some(word) = fd.obank().get(ext).filter(|o| matches!(o.code(), CPUI_INT_ZEXT | CPUI_INT_SEXT | CPUI_CAST))
                    .and_then(|o| o.get_in(0)).filter(|&v| size(fd, v) == 2) else { return false };
                self.wide_open(op, "CONCAT24", 6, 2);
                self.push_word(fd, arch, word, ext, false);
                self.push_literal(op, 0);
            }
            (CPUI_INT_LEFT | CPUI_INT_RIGHT | CPUI_INT_SRIGHT, Some(b)) if wide && is_count(fd, b) => {
                let name = match code {
                    CPUI_INT_LEFT => "SHL5",
                    CPUI_INT_RIGHT => "SHR5",
                    _ => "SAR5",
                };
                self.wide_open(op, name, SIZE, 2);
                self.push_vn_ir(fd, arch, a, op);
                self.push_word(fd, arch, b, op, false);
            }
            (_, Some(b)) if wide && size(fd, b) == SIZE => {
                let name = match code {
                    CPUI_INT_ADD => "ADD5",
                    CPUI_INT_SUB => "MINUS5",
                    CPUI_INT_AND => "AND5",
                    CPUI_INT_OR => "OR5",
                    CPUI_INT_XOR => "XOR5",
                    _ => return false,
                };
                self.wide_call(fd, arch, op, name, &[a, b]);
            }
            (CPUI_INT_ZEXT, _) if out_size == SIZE && a_size < SIZE => {
                self.wide_open(op, "ZEXT45", SIZE, 1);
                self.push_word(fd, arch, a, op, false);
            }
            // Six bytes are a structure, to which C extends nothing by itself.
            (CPUI_INT_ZEXT, _) if out_size == 6 && matches!(a_size, 2 | 4) => {
                self.wide_open(op, "CONCAT24", 6, 2);
                self.push_literal(op, 0);
                self.push_word(fd, arch, a, op, false);
            }
            (CPUI_INT_SEXT, _) if out_size == SIZE && a_size == 1 => self.wide_call(fd, arch, op, "SEXT15", &[a]),
            (CPUI_INT_SEXT, _) if out_size == SIZE && a_size == 3 => self.wide_call(fd, arch, op, "SEXT35", &[a]),
            (CPUI_INT_SEXT, _) if out_size == SIZE && matches!(a_size, 2 | 4) => {
                self.wide_open(op, "SEXT45", SIZE, 1);
                self.push_word(fd, arch, a, op, true);
            }
            (CPUI_PIECE, Some(b)) if out_size == 6 && a_size == 4 && size(fd, b) == 2
                && out.is_some_and(|v| matches!(fd.vn_type_def_facing(v).get_metatype(),
                    type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN)) =>
            {
                self.wide_open(op, "CONCAT42", 6, 2);
                self.push_word(fd, arch, a, op, false);
                self.push_word(fd, arch, b, op, false);
            }
            (CPUI_PIECE, Some(b)) if out_size == SIZE && a_size + size(fd, b) == SIZE => {
                if a_size == 1 {
                    self.wide_open(op, "CONCAT14", SIZE, 2);
                    self.push_vn_ir(fd, arch, a, op);
                    self.push_word(fd, arch, b, op, false);
                } else {
                    self.wide_open(op, "OR5", SIZE, 2);
                    self.wide_open(op, "SHL5", SIZE, 2);
                    self.wide_open(op, "ZEXT45", SIZE, 1);
                    self.push_word(fd, arch, a, op, false);
                    self.push_literal(op, 8 * size(fd, b) as i64);
                    self.wide_open(op, "ZEXT45", SIZE, 1);
                    self.push_word(fd, arch, b, op, false);
                }
            }
            (CPUI_SUBPIECE, Some(b)) if out_size == SIZE && constant(fd, b) == Some(0)
                && is_double_word(&fd.vn_type_read_facing(a, op)) =>
            {
                self.wide_open(op, "LOW40", SIZE, 1);
                self.push_double_word(fd, arch, a, op);
            }
            (CPUI_SUBPIECE, Some(b)) if out_size < SIZE && (matches!(a_size, SIZE | 6) || is_double_word(&fd.vn_type_read_facing(a, op))) => {
                let (Some(out), Some(offset)) = (out, constant(fd, b)) else { return false };
                self.push_wide_piece(fd, arch, op, a, offset, out);
            }
            (CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL, Some(b))
                if a_size == 8 && is_double_word(&fd.vn_type_read_facing(a, op)) && is_double_word(&fd.vn_type_read_facing(b, op)) =>
            {
                return self.push_wide_test(fd, arch, op, code, a, b);
            }
            _ if a_size == 8 || out_size == 8 => return self.op_double_ir(fd, arch, op),
            (CPUI_INT_CARRY | CPUI_INT_SCARRY | CPUI_INT_SBORROW, Some(b)) if a_size == SIZE => {
                let name = match code {
                    CPUI_INT_CARRY => "CARRY5",
                    CPUI_INT_SCARRY => "SCARRY5",
                    _ => "SBORROW5",
                };
                self.wide_call(fd, arch, op, name, &[a, b]);
            }
            (_, Some(b)) if a_size == SIZE && size(fd, b) == SIZE => return self.push_wide_test(fd, arch, op, code, a, b),
            _ => return false,
        }
        true
    }

    /// A comparison, in the direction the condition around it asks for.
    fn push_wide_test(
        &mut self, fd: &Funcdata, arch: &Architecture, op: OpId, code: OpCode, a: VarnodeId, b: VarnodeId,
    ) -> bool {
        use OpCode::*;
        let plain = match code {
            CPUI_INT_EQUAL => &tokens::EQUAL,
            CPUI_INT_NOTEQUAL => &tokens::NOT_EQUAL,
            CPUI_INT_SLESS | CPUI_INT_LESS => &tokens::LESS_THAN,
            CPUI_INT_SLESSEQUAL | CPUI_INT_LESSEQUAL => &tokens::LESS_EQUAL,
            _ => return false,
        };
        let mut token = self.loop_tests.token(op).unwrap_or(plain);
        let negate = self.context.is_set(modifiers::NEGATETOKEN);
        self.context.push_mod();
        self.context.unset_mod(modifiers::NEGATETOKEN | modifiers::CONDITION_CONTEXT | modifiers::CHAIN_OPERAND);
        if negate {
            token = token_negate(token).unwrap_or(token);
        }
        let signed = !matches!(code, CPUI_INT_LESS | CPUI_INT_LESSEQUAL);
        let (less, less_equal) = if signed { ("SLT5", "SLE5") } else { ("LT5", "LE5") };
        let (name, a, b) = match token.print1 {
            "<" => (less, a, b),
            ">" => (less, b, a),
            "<=" => (less_equal, a, b),
            ">=" => (less_equal, b, a),
            _ if size(fd, a) == 8 => ("EQ8", a, b),
            _ => ("EQ5", a, b),
        };
        if token.print1 == "!=" {
            self.push_op(&tokens::BOOLEAN_NOT, Some(op_key(op)));
        }
        self.wide_open(op, name, 1, 2);
        for operand in [a, b] {
            if size(fd, operand) == 8 {
                self.push_double_word(fd, arch, operand, op);
            } else {
                self.push_vn_ir(fd, arch, operand, op);
            }
        }
        self.context.pop_mod();
        true
    }

    /// `out`, the bytes of `vn` from `offset`. C has no type of 1 or 3 bytes:
    /// for those only the low bits of the result are meaningful.
    fn push_wide_piece(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, vn: VarnodeId, offset: u64, out: VarnodeId) {
        let (mut ty, width) = (fd.vn_type_def_facing(out), size(fd, out));
        // The variable is declared by all that it holds, such as a pointer that shares it.
        if fd.get_arch().tasking_c && ty.get_metatype() != type_metatype::TYPE_PTR && fd.vbank().get(out).is_some_and(|v| !v.is_implied()) {
            if let Some(whole) = super::printc::high_pointer_type(fd, out).filter(|t| t.get_metatype() == type_metatype::TYPE_PTR && t.get_size() == width) { ty = whole; }
        }
        let float = width == 4 && self.is_stored_float(fd, arch, op, -1);
        let (vn, reader, offset) = unshifted(fd, vn, op, offset, width);
        let (vn, reader) = if size(fd, vn) == 6 { below_casts(fd, vn, reader) } else { (vn, reader) };
        let cast = match width {
            _ if float => None,
            2 | 4 if matches!(ty.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_PTR) => Some(ty),
            2 => arch.types().get_base(2, type_metatype::TYPE_UINT).ok(),
            _ => None,
        };
        if let Some(ty) = &cast {
            self.push_cast_open(ty, op);
        }
        if float {
            self.push_bits_float_open(op);
        }
        // SUB64 takes the anonymous three-word representation, not a
        // declared record of the same size. Read a whole integer member
        // directly, keeping the result conversion around the extraction.
        let source = fd.vn_type_read_facing(vn, reader);
        let field = || {
            if source.get_metatype() != type_metatype::TYPE_STRUCT { return None; }
            let (i, 0) = source.find_truncation(offset as i64, width, reader, 0).ok()?? else { return None };
            let f = source.get_field(i)?;
            (f.field_type.get_size() == width
                && matches!(f.field_type.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT))
                .then_some(f)
        };
        if let Some(f) = field() {
            self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
            self.push_vn_ir(fd, arch, vn, reader);
            self.push_atom(&Atom::field(f.name.clone(), TagType::FieldToken, SyntaxHighlight::no_color,
                0, f.ident, op_key(op)));
        } else {
            if size(fd, vn) == 8 {
                self.wide_open(op, "SUB84", 4, 2);
                self.push_double_word(fd, arch, vn, reader);
            } else {
                self.wide_open(op, if size(fd, vn) == 6 { "SUB64" } else { "SUB54" }, 4, 2);
                self.push_vn_ir(fd, arch, vn, reader);
            }
            self.push_literal(op, offset as i64);
        }
        if let Some(ty) = &cast {
            self.push_cast_close(ty);
        }
    }

    /// The product of two words, one 32-bit multiplication. A signed factor
    /// leaves the product within `long` whatever the other one is.
    fn push_word_product(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, a: Factor, b: Factor) {
        let signed = a.signed || b.signed;
        self.wide_open(op, if signed { "SEXT45" } else { "ZEXT45" }, SIZE, 1);
        self.push_op(&tokens::MULTIPLY, Some(op_key(op)));
        let meta = if signed { type_metatype::TYPE_INT } else { type_metatype::TYPE_UINT };
        let long = arch.types().get_base(4, meta).ok();
        for Factor { vn, reader, signed } in [a, b] {
            // C converts a literal to the type of the other factor.
            let long = long.as_ref().filter(|_| constant(fd, vn).is_none());
            if let Some(ty) = long {
                self.push_cast_open(ty, op);
            }
            self.push_word(fd, arch, vn, reader, signed);
            if let Some(ty) = long {
                self.push_cast_close(ty);
            }
        }
    }

    /// `vn` as a C value that converts to `long` with its sign, or to
    /// `unsigned long` without one.
    pub(super) fn push_word(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId, signed: bool) {
        let width = size(fd, vn);
        if width == 4 {
            if let Some((float, reader)) = self.float_source(fd, arch, vn, op) {
                self.push_float_bits_open(arch, op, signed);
                self.push_vn_ir(fd, arch, float, reader);
                return;
            }
        }
        if let Some(value) = constant(fd, vn) {
            let unused = 64 - 8 * width as u32;
            let value = value << unused;
            self.push_literal(op, if signed { value as i64 >> unused } else { (value >> unused) as i64 });
            return;
        }
        if width == SIZE {
            self.wide_open(op, "SUB54", 4, 2);
            self.push_vn_ir(fd, arch, vn, op);
            self.push_literal(op, 0);
            return;
        }
        let Some(v) = fd.vbank().get(vn) else { return };
        let printed = self.printed_operand_type(fd, vn, op).get_metatype();
        let narrow = matches!(width, 1 | 3);
        // Neither sign nor C type matters to a value below the sign bit. An
        // unsigned byte is zero-extended in the word that holds it.
        let positive = v.get_nz_mask() >> (8 * width - 1) == 0;
        if positive || narrow && printed != type_metatype::TYPE_INT {
            self.push_vn_ir(fd, arch, vn, op);
            return;
        }
        if narrow {
            self.push_op(&tokens::BITWISE_AND, Some(op_key(op)));
            self.push_vn_ir(fd, arch, vn, op);
            self.push_literal(op, (1 << (8 * width)) - 1);
            return;
        }
        // The C type of an expression need not be that of its op.
        let (inner, reader) = below_casts(fd, vn, op);
        let exact = inner == vn && signed == (printed == type_metatype::TYPE_INT)
            && matches!(printed, type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN)
            && (!v.is_implied() || is_wide_piece(fd, vn));
        let meta = if signed { type_metatype::TYPE_INT } else { type_metatype::TYPE_UINT };
        let cast = (!exact).then(|| arch.types().get_base(width, meta).ok()).flatten();
        if let Some(ty) = &cast {
            self.push_cast_open(ty, op);
        }
        self.push_vn_ir(fd, arch, inner, reader);
        if let Some(ty) = &cast {
            self.push_cast_close(ty);
        }
    }

    /// Open the bits of the `float` pushed next, as a `long` when `signed`. The
    /// cast is a prefix in C, so nothing closes it.
    pub(super) fn push_float_bits_open(&mut self, arch: &Architecture, op: OpId, signed: bool) {
        if let Some(ty) = signed.then(|| arch.types().get_base(4, type_metatype::TYPE_INT).ok()).flatten() {
            self.push_cast_open(&ty, op);
        }
        self.wide_open(op, "FLOAT_BITS", 4, 1);
    }

    /// Open the `float` that the 32 bits pushed next are.
    pub(super) fn push_bits_float_open(&mut self, op: OpId) {
        self.unit_calls.record_float("BITS_FLOAT", 4);
        self.open_call(op, "BITS_FLOAT", 1);
    }

    /// The float whose bits the 32-bit `vn` is, and the op reading it. A
    /// constant's bits are its literal.
    pub(super) fn float_source(&self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId) -> Option<(VarnodeId, OpId)> {
        let (inner, reader) = below_casts(fd, vn, op);
        let transfer = implied_def(fd, inner).and_then(|cast| {
            let printed = |vn, slot| self.partial_piece_type(fd, arch, vn, cast, slot);
            let transfer = crate::kuna_bitcast::storage_transfer(fd, cast, printed)?;
            (!transfer.to_float).then_some((transfer.input, cast))
        });
        if let Some((float, cast)) = transfer {
            return constant(fd, float).is_none().then_some((float, cast));
        }
        let slot = fd.obank().get(reader)?.get_slot(inner);
        (constant(fd, inner).is_none() && self.is_stored_float(fd, arch, reader, slot)).then_some((inner, reader))
    }

    /// Whether what `op` reads from `slot`, or writes for slot -1, is a `float`
    /// in the printed C.
    pub(super) fn is_stored_float(&self, fd: &Funcdata, arch: &Architecture, op: OpId, slot: i32) -> bool {
        let integer = fd.obank().get(op).and_then(|o| o.get_in(slot.max(0))).filter(|_| slot >= 0)
            .and_then(|vn| implied_def(fd, vn))
            .and_then(|def| fd.obank().get(def))
            .is_some_and(|def| !computes_float(def.code()));
        let printed = |vn, slot| self.partial_piece_type(fd, arch, vn, op, slot);
        !integer && crate::kuna_bitcast::storage_type(fd, op, slot, printed)
            .is_some_and(|ty| ty.get_metatype() == type_metatype::TYPE_FLOAT)
    }

    /// Whether a constant of `size` bytes needs [`Self::push_wide_constant`]: a
    /// literal does not convert to the structure.
    pub(super) fn is_structure_constant(&self, size: i32) -> bool {
        size == SIZE && self.rt_ctx.ccarm && self.out_lang == crate::kuna_lang::OutLang::C
    }

    /// A five-byte constant.
    pub(super) fn push_wide_constant(&mut self, op: OpId, value: u64) {
        let value = value & MASK;
        let signed = ((value << 24) as i64) >> 24;
        if value <= u32::MAX.into() {
            self.wide_open(op, "ZEXT45", SIZE, 1);
            self.push_literal(op, value as i64);
        } else if i32::try_from(signed).is_ok() {
            self.wide_open(op, "SEXT45", SIZE, 1);
            self.push_literal(op, signed);
        } else {
            self.wide_open(op, "CONCAT14", SIZE, 2);
            self.push_literal(op, (value >> 32) as i64);
            self.push_literal(op, value as u32 as i64);
        }
    }

    /// A C literal of `value`. One above `int` is a `long`, so that negating it
    /// does not wrap in 16 bits.
    fn push_literal(&mut self, op: OpId, value: i64) {
        self.push_atom(&Atom::with_op(literal(value), TagType::Syntax, SyntaxHighlight::const_color, op_key(op)));
    }

    fn wide_call(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, name: &'static str, args: &[VarnodeId]) {
        let returns = fd.obank().get(op).and_then(|o| o.get_out()).map_or(0, |vn| size(fd, vn));
        self.wide_open(op, name, returns, args.len());
        for &vn in args {
            self.push_vn_ir(fd, arch, vn, op);
        }
    }

    /// Open a call of a helper returning `returns` bytes; its `args` arguments follow.
    pub(super) fn wide_open(&mut self, op: OpId, name: &'static str, returns: i32, args: usize) {
        self.unit_calls.record_sized(name, returns);
        self.open_call(op, name, args);
    }

    pub(super) fn open_call(&mut self, op: OpId, name: &'static str, args: usize) {
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::with_op(name, TagType::OpToken, SyntaxHighlight::no_color, op_key(op)));
        for _ in 1..args {
            self.push_op(&tokens::COMMA, Some(op_key(op)));
        }
    }
}

fn literal(value: i64) -> String {
    let sign = if value < 0 { "-" } else { "" };
    let size = value.unsigned_abs();
    let suffix = if size > 0x7fff { "L" } else { "" };
    if size < 10 { format!("{sign}{size}") } else { format!("{sign}0x{size:x}{suffix}") }
}

/// The C definition of the helper `name`, for the compiler whose `undefined5`
/// is a structure. It calls no other helper.
pub fn definition(name: &str) -> Option<String> {
    let (_, signature, body) = HELPERS.iter().find(|(helper, ..)| *helper == name)?;
    let (returns, parameters) = signature.split_once('(')?;
    Some(format!("static {returns} {name}({parameters}\n{{\n{body}}}\n"))
}

/// Name, result and parameters, and body. `int` has 16 bits and `long` 32, and
/// the upper word is only ever reduced after it is computed.
const HELPERS: &[(&str, &str, &str)] = &[
    ("ZEXT45", "undefined5(unsigned long x)", "\
    undefined5 r;
    r.lo = x;
    r.hi = 0;
    return r;
"),
    ("SEXT45", "undefined5(long x)", "\
    undefined5 r;
    r.lo = (unsigned long)x;
    r.hi = x < 0 ? 0xff : 0;
    return r;
"),
    ("SEXT15", "undefined5(unsigned int x)", "\
    undefined5 r;
    r.lo = x & 0xff;
    r.hi = 0;
    if (x & 0x80) {
        r.lo |= 0xffffff00UL;
        r.hi = 0xff;
    }
    return r;
"),
    ("SEXT35", "undefined5(unsigned long x)", "\
    undefined5 r;
    r.lo = x & 0xffffffUL;
    r.hi = 0;
    if (r.lo & 0x800000UL) {
        r.lo |= 0xff000000UL;
        r.hi = 0xff;
    }
    return r;
"),
    ("CONCAT14", "undefined5(unsigned int hi, unsigned long lo)", "\
    undefined5 r;
    r.lo = lo;
    r.hi = hi & 0xff;
    return r;
"),
    ("SUB64", "unsigned long(undefined6 a, unsigned int byte)", "\
    unsigned long lo = a.w[0] | (unsigned long)a.w[1] << 16;
    unsigned int n = byte * 8;
    if (n == 0) return lo;
    if (n >= 32) return a.w[2] >> (n - 32);
    return lo >> n | (unsigned long)a.w[2] << (32 - n);
"),
    ("SUB54", "unsigned long(undefined5 a, unsigned int byte)", "\
    unsigned int n = byte * 8;
    if (n == 0) return a.lo;
    if (n >= 32) return a.hi;
    return a.lo >> n | (unsigned long)a.hi << (32 - n);
"),
    ("FLOAT_BITS", "unsigned long(float x)", "\
    union { float number; unsigned long bits; } u;
    u.number = x;
    return u.bits;
"),
    ("BITS_FLOAT", "float(unsigned long x)", "\
    union { float number; unsigned long bits; } u;
    u.bits = x;
    return u.number;
"),
    ("CONCAT24", "undefined6(unsigned int high, unsigned long low)", "\
    undefined6 r;
    r.w[0] = (unsigned int)low;
    r.w[1] = (unsigned int)(low >> 16);
    r.w[2] = high;
    return r;
"),
    ("CONCAT26", "undefined8(unsigned int high, undefined6 low)", "\
    undefined8 r;
    r.w[0] = low.w[0];
    r.w[1] = low.w[1];
    r.w[2] = low.w[2];
    r.w[3] = high;
    return r;
"),
    ("CONCAT44", "undefined8(unsigned long high, unsigned long low)", "\
    undefined8 r;
    r.w[0] = (unsigned int)low;
    r.w[1] = (unsigned int)(low >> 16);
    r.w[2] = (unsigned int)high;
    r.w[3] = (unsigned int)(high >> 16);
    return r;
"),
    ("CONCAT42", "undefined6(unsigned long high, unsigned int low)", "\
    undefined6 r;
    r.w[0] = low;
    r.w[1] = (unsigned int)high;
    r.w[2] = (unsigned int)(high >> 16);
    return r;
"),
    ("ZEXT68", "undefined8(undefined6 a)", "\
    undefined8 r;
    r.w[0] = a.w[0];
    r.w[1] = a.w[1];
    r.w[2] = a.w[2];
    r.w[3] = 0;
    return r;
"),
    ("ZEXT58", "undefined8(undefined5 a)", "\
    undefined8 r;
    r.w[0] = (unsigned int)a.lo;
    r.w[1] = (unsigned int)(a.lo >> 16);
    r.w[2] = a.hi & 0xff;
    r.w[3] = 0;
    return r;
"),
    ("SUB8", "undefined8(undefined8 a, undefined8 b)", "\
    unsigned long borrow = 0;
    int i;
    for (i = 0; i < 4; i++) {
        unsigned long d = (unsigned long)a.w[i] - b.w[i] - borrow;
        a.w[i] = (unsigned int)d;
        borrow = d >> 31;
    }
    return a;
"),
    ("SAR8", "undefined8(undefined8 a, unsigned long n)", "\
    undefined8 r;
    int i, j;
    unsigned int fill = (a.w[3] & 0x8000) ? 0xffff : 0;
    unsigned int bits = (unsigned int)n & 15;
    for (i = 0; i < 4; i++) {
        j = n >= 64 ? 4 : i + (int)(n >> 4);
        r.w[i] = j >= 4 ? fill : a.w[j] >> bits;
        if (bits && j < 4) r.w[i] |= (j == 3 ? fill : a.w[j+1]) << (16 - bits);
    }
    return r;
"),
    ("LOW40", "undefined5(undefined8 a)", "\
    undefined5 r;
    r.lo = a.w[0] | (unsigned long)a.w[1] << 16;
    r.hi = a.w[2] & 0xff;
    return r;
"),
    ("SEXT58", "undefined8(undefined5 a)", "\
    undefined8 r;
    unsigned int sign = (a.hi & 0x80) ? 0xffff : 0;
    r.w[0] = (unsigned int)a.lo;
    r.w[1] = (unsigned int)(a.lo >> 16);
    r.w[2] = a.hi | (sign & 0xff00);
    r.w[3] = sign;
    return r;
"),
    ("ADD8", "undefined8(undefined8 a, undefined8 b)", "\
    unsigned long carry = 0;
    int i;
    for (i = 0; i < 4; i++) {
        carry += (unsigned long)a.w[i] + b.w[i];
        a.w[i] = (unsigned int)carry;
        carry >>= 16;
    }
    return a;
"),
    ("NEG8", "undefined8(undefined8 a)", "\
    unsigned long carry = 1;
    int i;
    for (i = 0; i < 4; i++) {
        carry += a.w[i] ^ 0xffff;
        a.w[i] = (unsigned int)carry;
        carry >>= 16;
    }
    return a;
"),
    ("SHL8", "undefined8(undefined8 a, unsigned long n)", "\
    undefined8 r;
    int i, j;
    unsigned int bits = (unsigned int)n & 15;
    for (i = 0; i < 4; i++) {
        j = n >= 64 ? -1 : i - (int)(n >> 4);
        r.w[i] = j < 0 ? 0 : a.w[j] << bits;
        if (bits && j > 0) r.w[i] |= a.w[j-1] >> (16 - bits);
    }
    return r;
"),
    ("SHR8", "undefined8(undefined8 a, unsigned long n)", "\
    undefined8 r;
    int i, j;
    unsigned int bits = (unsigned int)n & 15;
    for (i = 0; i < 4; i++) {
        j = n >= 64 ? 4 : i + (int)(n >> 4);
        r.w[i] = j >= 4 ? 0 : a.w[j] >> bits;
        if (bits && j < 3) r.w[i] |= a.w[j+1] << (16 - bits);
    }
    return r;
"),
    ("SUB84", "unsigned long(undefined8 a, unsigned int byte)", "\
    unsigned long low = a.w[0] | (unsigned long)a.w[1] << 16;
    unsigned long high = a.w[2] | (unsigned long)a.w[3] << 16;
    if (byte == 0) return low;
    if (byte >= 4) return high >> (byte - 4) * 8;
    return low >> byte * 8 | high << (32 - byte * 8);
"),
    ("EQ8", "int(undefined8 a, undefined8 b)", "\
    return a.w[0] == b.w[0] && a.w[1] == b.w[1] && a.w[2] == b.w[2] && a.w[3] == b.w[3];
"),
    ("AND8", "undefined8(undefined8 a, undefined8 b)", "\
    int i;
    for (i = 0; i < 4; i++) a.w[i] &= b.w[i];
    return a;
"),
    ("OR8", "undefined8(undefined8 a, undefined8 b)", "\
    int i;
    for (i = 0; i < 4; i++) a.w[i] |= b.w[i];
    return a;
"),
    ("XOR8", "undefined8(undefined8 a, undefined8 b)", "\
    int i;
    for (i = 0; i < 4; i++) a.w[i] ^= b.w[i];
    return a;
"),
    ("DOUBLE_BITS", "undefined8(double x)", "\
    union { double number; undefined8 bits; } u;
    u.number = x;
    return u.bits;
"),
    ("BITS_DOUBLE", "double(undefined8 x)", "\
    union { double number; undefined8 bits; } u;
    u.bits = x;
    return u.number;
"),
    ("NEGATE_DOUBLE", "double(double x)", "\
    union { double number; unsigned long bits[2]; } u;
    u.number = x;
    u.bits[1] ^= 0x80000000UL;
    return u.number;
"),
    ("ABS_DOUBLE", "double(double x)", "\
    union { double number; unsigned long bits[2]; } u;
    u.number = x;
    u.bits[1] &= 0x7fffffffUL;
    return u.number;
"),
    ("ADD5", "undefined5(undefined5 a, undefined5 b)", "\
    undefined5 r;
    r.lo = a.lo + b.lo;
    r.hi = (a.hi + b.hi + (r.lo < a.lo)) & 0xff;
    return r;
"),
    ("MINUS5", "undefined5(undefined5 a, undefined5 b)", "\
    undefined5 r;
    r.lo = a.lo - b.lo;
    r.hi = (a.hi - b.hi - (a.lo < b.lo)) & 0xff;
    return r;
"),
    ("NEG5", "undefined5(undefined5 a)", "\
    undefined5 r;
    r.lo = 0UL - a.lo;
    r.hi = (0U - a.hi - (a.lo != 0)) & 0xff;
    return r;
"),
    ("NOT5", "undefined5(undefined5 a)", "\
    a.lo = ~a.lo;
    a.hi ^= 0xff;
    return a;
"),
    ("AND5", "undefined5(undefined5 a, undefined5 b)", "\
    a.lo &= b.lo;
    a.hi &= b.hi;
    return a;
"),
    ("OR5", "undefined5(undefined5 a, undefined5 b)", "\
    a.lo |= b.lo;
    a.hi |= b.hi;
    return a;
"),
    ("XOR5", "undefined5(undefined5 a, undefined5 b)", "\
    a.lo ^= b.lo;
    a.hi ^= b.hi;
    return a;
"),
    ("MUL5", "undefined5(undefined5 a, undefined5 b)", "\
    undefined5 r;
    unsigned long al = a.lo & 0xffff, ah = a.lo >> 16;
    unsigned long bl = b.lo & 0xffff, bh = b.lo >> 16;
    unsigned long m = al * bh, n = ah * bl;
    unsigned long carry = (al * bl >> 16) + (m & 0xffff) + (n & 0xffff);
    r.lo = a.lo * b.lo;
    r.hi = (unsigned int)(ah * bh + (m >> 16) + (n >> 16) + (carry >> 16) + a.hi * bl + al * b.hi) & 0xff;
    return r;
"),
    ("SHL5", "undefined5(undefined5 a, unsigned long n)", "\
    if (n >= 40) {
        a.lo = 0;
        a.hi = 0;
    } else if (n >= 32) {
        a.hi = (unsigned int)(a.lo << (n - 32)) & 0xff;
        a.lo = 0;
    } else if (n) {
        a.hi = (unsigned int)((unsigned long)a.hi << n | a.lo >> (32 - n)) & 0xff;
        a.lo <<= n;
    }
    return a;
"),
    ("SHR5", "undefined5(undefined5 a, unsigned long n)", "\
    if (n >= 40) {
        a.lo = 0;
        a.hi = 0;
    } else if (n >= 32) {
        a.lo = a.hi >> (n - 32);
        a.hi = 0;
    } else if (n) {
        a.lo = a.lo >> n | (unsigned long)a.hi << (32 - n);
        a.hi = n < 8 ? a.hi >> n : 0;
    }
    return a;
"),
    ("SAR5", "undefined5(undefined5 a, unsigned long n)", "\
    int negative = (a.hi & 0x80) != 0;
    if (negative) {
        a.lo = ~a.lo;
        a.hi ^= 0xff;
    }
    if (n >= 40) {
        a.lo = 0;
        a.hi = 0;
    } else if (n >= 32) {
        a.lo = a.hi >> (n - 32);
        a.hi = 0;
    } else if (n) {
        a.lo = a.lo >> n | (unsigned long)a.hi << (32 - n);
        a.hi = n < 8 ? a.hi >> n : 0;
    }
    if (negative) {
        a.lo = ~a.lo;
        a.hi ^= 0xff;
    }
    return a;
"),
    ("EQ5", "int(undefined5 a, undefined5 b)", "\
    return a.lo == b.lo && a.hi == b.hi;
"),
    ("LT5", "int(undefined5 a, undefined5 b)", "\
    return a.hi < b.hi || a.hi == b.hi && a.lo < b.lo;
"),
    ("LE5", "int(undefined5 a, undefined5 b)", "\
    return a.hi < b.hi || a.hi == b.hi && a.lo <= b.lo;
"),
    ("SLT5", "int(undefined5 a, undefined5 b)", "\
    return (a.hi ^ 0x80) < (b.hi ^ 0x80) || a.hi == b.hi && a.lo < b.lo;
"),
    ("SLE5", "int(undefined5 a, undefined5 b)", "\
    return (a.hi ^ 0x80) < (b.hi ^ 0x80) || a.hi == b.hi && a.lo <= b.lo;
"),
    ("CARRY5", "int(undefined5 a, undefined5 b)", "\
    unsigned long lo = a.lo + b.lo;
    return a.hi + b.hi + (lo < a.lo) > 0xff;
"),
    ("SCARRY5", "int(undefined5 a, undefined5 b)", "\
    unsigned long lo = a.lo + b.lo;
    unsigned int hi = a.hi + b.hi + (lo < a.lo);
    return ((a.hi ^ hi) & (b.hi ^ hi) & 0x80) != 0;
"),
    ("SBORROW5", "int(undefined5 a, undefined5 b)", "\
    unsigned int hi = a.hi - b.hi - (a.lo < b.lo);
    return ((a.hi ^ b.hi) & (a.hi ^ hi) & 0x80) != 0;
"),
    ("LZCOUNT5", "int(undefined5 a)", "\
    int n = 0;
    while (n < 8 && !(a.hi & 0x80)) {
        a.hi <<= 1;
        n++;
    }
    if (n == 8)
        while (n < 40 && !(a.lo & 0x80000000UL)) {
            a.lo <<= 1;
            n++;
        }
    return n;
"),
    ("POPCOUNT5", "int(undefined5 a)", "\
    int n = 0;
    for (; a.hi; a.hi &= a.hi - 1) n++;
    for (; a.lo; a.lo &= a.lo - 1) n++;
    return n;
"),
];

#[cfg(test)]
#[path = "kuna_wideword/tests.rs"]
mod tests;
