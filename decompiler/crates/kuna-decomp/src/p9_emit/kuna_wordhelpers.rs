//! (kuna) The p-code helpers on values of up to four bytes, for a compiler
//! whose smallest object is a 16-bit word ([`crate::kuna_wordc`]).
//!
//! The printer calls an op C has no operator for by name (`CONCAT22(hi,lo)`).
//! [`definition`] gives the C of each such name, and the header defines those
//! the code calls. They are `_inline`: the compiler emits nothing for one that
//! a unit does not call, and several units can include the header.
//!
//! A one- or three-byte value lives in a word or a `long` there, and no C cast
//! drops the bits above it. The printed C keeps them a copy of the sign for a
//! signed value and zero otherwise. [`excess`] finds the ops that could leave
//! other bits, and the printer restores them with `SEXT12`, `SEXT34` or a mask.
//! A three-byte CODE pointer is a pointer there, whose top byte is always zero.
//! The helpers ignore them in their arguments. A caller passes whole registers,
//! so a parameter of those sizes is extended once, on entry
//! ([`PrintC::emit_word_parameters`]). Memory has whole words too, and a value
//! that covers part of a wider variable prints as that variable, so those are
//! extended at each read ([`PrintC::word_read_excess`]).
//!
//! Four-byte arithmetic that can overflow is unsigned in C, `(unsigned long)a + b`,
//! whatever reads it ([`PrintC::wrapping_type`]): the machine wraps, and the
//! overflow of a `long` is undefined. A signed result that prints inside a larger
//! expression is converted back ([`PrintC::restored_type`]), so that `>>`, `<` and
//! `/` stay signed.
//!
//! An `int` that can overflow is computed in `unsigned int` the same way. Only the
//! type matters there: the compiler drops what a word does not hold. `i + 1` after a
//! comparison `i < n` cannot overflow and stays as it is ([`steps_inside`]). A left
//! shift that moves a bit into or past the sign, or shifts a number that can be
//! negative, is computed the same way.
//!
//! The machine shifts by up to 63, and C defines no shift by the width of its
//! operand or more. A count whose known bits allow that prints through `SHL4`,
//! `SHR4` or `SAR4`, or the forms for a word ([`overlong_shift`]).
//!
//! That is not enough where a register is read. It has 40 bits, and the compiler
//! keeps all of a sum, through a cast and a mask too: with 0x7fffffff + 1,
//! `(long)((unsigned long)gm + gn) >> 1` is 0x40000000. [`wrapping`] finds each
//! sum whose sign or upper bits are read, and `SEXT44` or `ZEXT44` puts the `long`
//! together from its two words.

use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_num::opcodes::OpCode;

use super::printc::{op_key, tokens, PrintC};
use super::printlanguage::{Atom, SyntaxHighlight, TagType};
use crate::architecture::Architecture;
use crate::condconst::last_op_of;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::op::PcodeOp;
use crate::prettyprint::{self, Emit, MarkupRef};

/// The C word or `long` that holds `size` bytes: its bits and unsigned type.
fn container(size: u32) -> (u32, &'static str) {
    if size <= 2 { (16, "unsigned int") } else { (32, "unsigned long") }
}

/// `text` without the bits above `size` bytes, in a container of that size.
fn masked(text: &str, size: u32) -> String {
    match size {
        1 => format!("{text} & 0xffU"),
        3 => format!("{text} & 0xffffffUL"),
        _ => text.to_owned(),
    }
}

/// The C definition of the helper the printer calls `name`, or None for a name
/// that is no helper or has an operand or result wider than four bytes.
pub fn definition(name: &str) -> Option<String> {
    let at = name.find(|c: char| c.is_ascii_digit())?;
    let (op, sizes) = name.split_at(at);
    let sizes: Vec<u32> = sizes.chars().map(|c| c.to_digit(10).filter(|n| (1..=4).contains(n))).collect::<Option<_>>()?;
    match (op, sizes.as_slice()) {
        ("CONCAT", &[high, low]) if high + low <= 4 => {
            let (_, out) = container(high + low);
            let text = masked(&format!("({out})hi << {}", low * 8), high + low);
            let text = if (high + low) % 2 == 1 { format!("({text})") } else { text };
            let body = format!("  return {text} | {};\n", masked("lo", low));
            Some(function(out, name, &[(container(high).1, "hi"), (container(low).1, "lo")], &body))
        }
        ("SUB", &[from, to]) if to <= from => {
            let body = format!("  return {};\n", masked("x >> 8 * byte", to));
            Some(function(container(to).1, name, &[(container(from).1, "x"), ("unsigned int", "byte")], &body))
        }
        ("SEXT" | "ZEXT", &[4, 4]) => {
            let returns = if op == "SEXT" { "long" } else { "unsigned long" };
            let body = format!("  return ({returns})((unsigned long)(unsigned int)(x >> 16) << 16 | (unsigned int)x);\n");
            Some(function(returns, name, &[("unsigned long", "x")], &body))
        }
        ("ZEXT", &[from, to]) if from < to => {
            let body = format!("  return {};\n", masked("x", from));
            Some(function(container(to).1, name, &[(container(from).1, "x")], &body))
        }
        ("SEXT", &[from, to]) if from < to => {
            let (bits, ty) = container(from);
            let signed = ty.trim_start_matches("unsigned ");
            let body = match bits - from * 8 {
                0 => format!("  return ({signed})x;\n"),
                above => format!("  return ({signed})(x << {above}) >> {above};\n"),
            };
            Some(function(container(to).1.trim_start_matches("unsigned "), name, &[(ty, "x")], &body))
        }
        ("CARRY" | "SCARRY" | "SBORROW", &[size]) => {
            let (bits, ty) = container(size);
            // The operands' top bits go to the container's.
            let above = bits - size * 8;
            let align = if above > 0 { format!("  x <<= {above};\n  y <<= {above};\n") } else { String::new() };
            let test = match op {
                "CARRY" => format!("({ty})(x + y) < x"),
                "SCARRY" => format!("({ty})(~(x ^ y) & (x ^ x + y)) >> {}", bits - 1),
                _ => format!("({ty})((x ^ y) & (x ^ x - y)) >> {}", bits - 1),
            };
            Some(function("bool", name, &[(ty, "x"), (ty, "y")], &format!("{align}  return {test};\n")))
        }
        ("SHL" | "SHR" | "SAR", &[size @ (2 | 4)]) => {
            let (bits, unsigned) = container(size);
            let (ty, body) = match op {
                "SHL" => (unsigned, format!("  return n < {bits} ? x << n : 0;\n")),
                "SHR" => (unsigned, format!("  return n < {bits} ? x >> n : 0;\n")),
                _ => (unsigned.trim_start_matches("unsigned "), format!("  return x >> (n < {bits} ? n : {});\n", bits - 1)),
            };
            Some(function(ty, name, &[(ty, "x"), ("unsigned long", "n")], &body))
        }
        ("ALIGN", &[2]) => {
            let body = "  m |= m >> 1;\n  m |= m >> 2;\n  m |= m >> 4;\n  m |= m >> 8;\n  return x & ~m;\n";
            Some(function("unsigned int", name, &[("unsigned int", "x"), ("unsigned int", "m")], body))
        }
        ("LZCOUNT", &[size]) => Some(leading_zeros(name, size)),
        _ => None,
    }
}

fn function(returns: &str, name: &str, params: &[(&str, &str)], body: &str) -> String {
    let params: Vec<_> = params.iter().map(|(ty, name)| format!("{ty} {name}")).collect();
    format!("_inline {returns} {name}({})\n{{\n{body}}}\n", params.join(", "))
}

/// The leading zeros of `size` bytes, all of them for a zero.
fn leading_zeros(name: &str, size: u32) -> String {
    let (bits, ty) = container(size);
    let suffix = if bits == 16 { "U" } else { "UL" };
    let mut body = String::from("  int n = 0;\n");
    if bits > size * 8 {
        body += &format!("  x <<= {};\n", bits - size * 8);
    }
    body += &format!("  if (!x) return {};\n", size * 8);
    let mut step = bits / 2;
    while step > 0 {
        let top = ((1u64 << step) - 1) << (bits - step);
        let shift = if step > 1 { format!(" x <<= {step};") } else { String::new() };
        body += &format!("  if (!(x & 0x{top:x}{suffix})) {{ n += {step};{shift} }}\n");
        step /= 2;
    }
    function("int", name, &[(ty, "x")], &(body + "  return n;\n"))
}

/// A one- or three-byte value whose C container may hold other bits above it, or
/// a four-byte one whose register may.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Excess {
    size: i32,
    signed: bool,
}

/// The largest magnitude `vn` can have as a signed number.
fn magnitude_of(fd: &Funcdata, vn: VarnodeId, depth: u32) -> u64 {
    const ANY: u64 = 1 << 31;
    let Some(v) = fd.vbank().get(vn) else { return ANY };
    let bits = v.get_size().clamp(1, 4) * 8;
    if v.is_constant() {
        return (((v.get_offset() << (64 - bits)) as i64) >> (64 - bits)).unsigned_abs();
    }
    let limit = 1 << (bits - 1);
    let known = if v.get_nz_mask() < limit { v.get_nz_mask() } else { limit };
    let Some(o) = v.get_def().and_then(|op| fd.obank().get(op)).filter(|_| depth < 8) else { return known };
    let input = |slot: i32| o.get_in(slot);
    let below = |slot: i32| input(slot).map_or(ANY, |vn| magnitude_of(fd, vn, depth + 1));
    known.min(match o.code() {
        OpCode::CPUI_INT_SEXT => input(0).and_then(|vn| fd.vbank().get(vn)).map_or(ANY, |v| 1 << (v.get_size().clamp(1, 4) * 8 - 1)),
        OpCode::CPUI_COPY | OpCode::CPUI_CAST if input(0).and_then(|vn| fd.vbank().get(vn)).is_some_and(|i| i.get_size() == v.get_size()) => below(0),
        OpCode::CPUI_INT_MULT => below(0).saturating_mul(below(1)),
        // Rounding down can add one below zero, never above the input's magnitude.
        OpCode::CPUI_INT_SRIGHT => match input(1).and_then(|vn| fd.vbank().get(vn)).filter(|v| v.is_constant()) {
            Some(count) => (below(0) + (1 << count.get_offset().min(31)) - 1) >> count.get_offset().min(31),
            None => below(0),
        },
        OpCode::CPUI_INT_SREM => below(1),
        OpCode::CPUI_INT_LEFT => below(0).saturating_mul(1 << largest_count(fd, input(1)).min(32)),
        _ => ANY,
    })
}

/// The largest value that the known bits of a shift count allow.
fn largest_count(fd: &Funcdata, count: Option<VarnodeId>) -> u64 {
    count.map_or(u64::MAX, |vn| crate::kuna_boolbyte::value_mask(fd, vn))
}

/// The helper for the shift `op` where its count can reach the width of the C type.
fn overlong_shift(fd: &Funcdata, op: OpId) -> Option<&'static str> {
    let o = fd.obank().get(op)?;
    let names = match o.code() {
        OpCode::CPUI_INT_LEFT => ["SHL2", "SHL4"],
        OpCode::CPUI_INT_RIGHT => ["SHR2", "SHR4"],
        OpCode::CPUI_INT_SRIGHT => ["SAR2", "SAR4"],
        _ => return None,
    };
    let size = fd.vbank().get(o.get_out()?).map(|v| v.get_size()).filter(|size| (1..=4).contains(size))?;
    (largest_count(fd, o.get_in(1)) >= u64::from(container(size as u32).0)).then(|| names[usize::from(size > 2)])
}

/// `x` and `m` where the word `op` computes `x & ~(0xffff >> LZCOUNT(m))`: the start of
/// the circular buffer that holds `x`, whose size less one is `m`. Only of an
/// expression that prints whole, so that nothing computed elsewhere is left over.
fn buffer_start(fd: &Funcdata, op: OpId) -> Option<(VarnodeId, VarnodeId)> {
    let size = |vn: VarnodeId| fd.vbank().get(vn).map(|v| v.get_size());
    let printed = |vn: VarnodeId| fd.obank().get(fd.vbank().get(vn).filter(|v| v.is_implied())?.get_def()?);
    // The count is at most 16, so no width changes it.
    let inner = |mut vn: VarnodeId, any_width: bool| {
        while let Some(o) = printed(vn) {
            let same = match o.code() {
                OpCode::CPUI_CAST | OpCode::CPUI_COPY => true,
                OpCode::CPUI_INT_ZEXT => any_width,
                OpCode::CPUI_SUBPIECE => any_width && largest_count(fd, o.get_in(1)) == 0,
                _ => false,
            };
            let Some(from) = o.get_in(0).filter(|_| same) else { break };
            vn = from;
        }
        vn
    };
    let mask = |vn: VarnodeId| {
        let not = printed(inner(vn, false)).filter(|o| o.code() == OpCode::CPUI_INT_NEGATE)?;
        let shift = printed(inner(not.get_in(0)?, false)).filter(|o| o.code() == OpCode::CPUI_INT_RIGHT)?;
        let ones = fd.vbank().get(shift.get_in(0)?)?;
        let count = printed(inner(shift.get_in(1)?, true)).filter(|o| o.code() == OpCode::CPUI_LZCOUNT)?;
        count.get_in(0).filter(|&m| ones.is_constant() && ones.get_offset() == 0xffff && size(m) == Some(2))
    };
    let o = fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_INT_AND)?;
    let (a, b) = (o.get_in(0)?, o.get_in(1)?);
    if size(o.get_out()?) != Some(2) {
        return None;
    }
    mask(b).map(|m| (a, m)).or_else(|| mask(a).map(|m| (b, m)))
}

/// Whether `vn` cannot be the largest signed number of its size (`up`), or the
/// smallest, at the start of `block`: a comparison on the only way in says so, or
/// each value a loop variable takes is such a number.
fn inside(fd: &Funcdata, vn: VarnodeId, block: BlockId, up: bool, depth: u32) -> bool {
    let vn = source(fd, vn);
    let Some(v) = fd.vbank().get(vn) else { return false };
    let limit = 1u64 << (v.get_size().clamp(1, 4) * 8 - 1);
    if v.is_constant() {
        return v.get_offset() != if up { limit - 1 } else { limit };
    }
    let blocks = fd.bblocks_ref();
    let mut to = block;
    for _ in 0..8 {
        if blocks.block(to).size_in() != 1 {
            break;
        }
        let from = blocks.block(to).get_in(0);
        if compared_inside(fd, vn, from, to, up) {
            return true;
        }
        to = from;
    }
    let Some(o) = v.get_def().and_then(|op| fd.obank().get(op)).filter(|o| o.code() == OpCode::CPUI_MULTIEQUAL && depth < 4) else {
        return false;
    };
    let Some(merge) = o.get_parent() else { return false };
    (0..o.num_input()).all(|i| {
        o.get_in(i).is_some_and(|input| {
            let from = blocks.block(merge).get_in(i);
            source(fd, input) == vn || compared_inside(fd, input, from, merge, up) || inside(fd, input, from, up, depth + 1)
        })
    })
}

/// The comparison at the end of `from`, and whether it holds on the way to `to`.
fn tested(fd: &Funcdata, from: BlockId, to: BlockId) -> Option<(&PcodeOp, bool)> {
    let block = fd.bblocks_ref().block(from);
    let branch = fd.obank().get(last_op_of(fd, from)?).filter(|o| o.code() == OpCode::CPUI_CBRANCH)?;
    if block.get_true_out() == block.get_false_out() {
        return None;
    }
    let mut holds = (to == block.get_true_out()) != branch.is_boolean_flip();
    let mut test = fd.obank().get(fd.vbank().get(branch.get_in(1)?)?.get_def()?)?;
    while test.code() == OpCode::CPUI_BOOL_NEGATE {
        holds = !holds;
        test = fd.obank().get(fd.vbank().get(test.get_in(0)?)?.get_def()?)?;
    }
    Some((test, holds))
}

/// Whether the step `op`, `x - 1`, only counts a loop variable down to zero: it starts
/// at a constant that is not negative, takes no other step, and zero ends the loop.
fn counts_down(fd: &Funcdata, op: OpId) -> bool {
    let not_zero = |vn: VarnodeId, from: BlockId, to: BlockId| {
        tested(fd, from, to).is_some_and(|(test, holds)| {
            let zero = test.get_in(1).and_then(|vn| fd.vbank().get(vn)).is_some_and(|v| v.is_constant() && v.get_offset() == 0);
            let unequal = match test.code() {
                OpCode::CPUI_INT_NOTEQUAL => holds,
                OpCode::CPUI_INT_EQUAL => !holds,
                _ => false,
            };
            unequal && zero && test.get_in(0).is_some_and(|tested| source(fd, tested) == source(fd, vn))
        })
    };
    let counts = || {
        let o = fd.obank().get(op)?;
        let (x, out) = (source(fd, o.get_in(0)?), o.get_out()?);
        let merge = fd.obank().get(fd.vbank().get(x)?.get_def()?).filter(|m| m.code() == OpCode::CPUI_MULTIEQUAL)?;
        let (blocks, head) = (fd.bblocks_ref(), merge.get_parent()?);
        let mut to = o.get_parent()?;
        let mut ahead = false;
        for _ in 0..8 {
            if ahead || to == head || blocks.block(to).size_in() != 1 {
                break;
            }
            let from = blocks.block(to).get_in(0);
            ahead = not_zero(x, from, to);
            to = from;
        }
        let sign = 1u64 << (fd.vbank().get(out)?.get_size().clamp(1, 4) * 8 - 1);
        Some((0..merge.num_input()).all(|i| {
            merge.get_in(i).map(|input| source(fd, input)).is_some_and(|input| match fd.vbank().get(input).filter(|v| v.is_constant()) {
                Some(start) => start.get_offset() < sign && (ahead || start.get_offset() != 0),
                None => input == out && (ahead || not_zero(out, blocks.block(head).get_in(i), head)),
            })
        }))
    };
    counts() == Some(true)
}

/// Whether the branch from `from` to `to` compares `vn` as signed with a number
/// that keeps it below the largest (`up`), or above the smallest.
fn compared_inside(fd: &Funcdata, vn: VarnodeId, from: BlockId, to: BlockId, up: bool) -> bool {
    let compared = || {
        let (test, holds) = tested(fd, from, to)?;
        let strict = match test.code() {
            OpCode::CPUI_INT_SLESS => holds,
            OpCode::CPUI_INT_SLESSEQUAL => !holds,
            _ => return None,
        };
        // `a < b`, or the opposite of `a <= b` with the sides exchanged.
        let (less, more) = if holds { (test.get_in(0)?, test.get_in(1)?) } else { (test.get_in(1)?, test.get_in(0)?) };
        let (value, other) = if up { (less, more) } else { (more, less) };
        let bound = fd.vbank().get(other)?;
        let limit = 1u64 << (bound.get_size().clamp(1, 4) * 8 - 1);
        let short = bound.is_constant() && bound.get_offset() != if up { limit - 1 } else { limit };
        Some(source(fd, value) == source(fd, vn) && (strict || short))
    };
    compared() == Some(true)
}

/// The value that copies and casts of `vn` hold.
fn source(fd: &Funcdata, mut vn: VarnodeId) -> VarnodeId {
    for _ in 0..8 {
        let input = || {
            let v = fd.vbank().get(vn)?;
            let o = fd.obank().get(v.get_def()?).filter(|o| matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST))?;
            o.get_in(0).filter(|&input| fd.vbank().get(input).is_some_and(|i| i.get_size() == v.get_size()))
        };
        let Some(input) = input() else { break };
        vn = input;
    }
    vn
}

/// Whether the step `x + 1` or `x - 1` stays in range because of a comparison.
fn steps_inside(fd: &Funcdata, op: OpId) -> bool {
    let step = || {
        let o = fd.obank().get(op).filter(|o| matches!(o.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB))?;
        let by = fd.vbank().get(o.get_in(1)?).filter(|v| v.is_constant())?;
        let ones = u64::MAX >> (64 - by.get_size().clamp(1, 4) * 8);
        let up = match by.get_offset() {
            1 => o.code() == OpCode::CPUI_INT_ADD,
            by if by == ones => o.code() == OpCode::CPUI_INT_SUB,
            _ => return None,
        };
        Some(inside(fd, o.get_in(0)?, o.get_parent()?, up, 0) || !up && counts_down(fd, op))
    };
    step() == Some(true)
}

/// Whether the integer sum, difference, negation, product or left shift `op` can
/// leave the range of an `int` or a `long`, or shifts a negative number. None
/// for another op, or one on an address.
fn overflows(fd: &Funcdata, op: OpId) -> Option<bool> {
    use OpCode::*;
    let o = fd.obank().get(op).filter(|o| matches!(o.code(), CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_2COMP | CPUI_INT_MULT | CPUI_INT_LEFT))?;
    let out = o.get_out()?;
    let bits = fd.vbank().get(out).map(|v| v.get_size() * 8).filter(|bits| matches!(bits, 16 | 32))?;
    let address = |ty: Rc<Datatype>| matches!(ty.get_metatype(), type_metatype::TYPE_PTR | type_metatype::TYPE_PTRREL);
    let inputs = || (0..o.num_input()).filter_map(|i| o.get_in(i));
    if address(fd.vn_type_def_facing(out)) || inputs().any(|vn| address(fd.vn_type_read_facing(vn, op))) {
        return None;
    }
    if o.code() == CPUI_INT_LEFT {
        let value = o.get_in(0)?;
        let negative = fd.vbank().get(value).is_none_or(|v| {
            (if v.is_constant() { v.get_offset() } else { v.get_nz_mask() }) >> (bits - 1) & 1 == 1
        });
        let count = largest_count(fd, o.get_in(1)).min(32);
        return Some(negative || magnitude_of(fd, value, 0) << count >= 1 << (bits - 1));
    }
    let most = inputs().map(|vn| magnitude_of(fd, vn, 0));
    let most = if o.code() == CPUI_INT_MULT { most.fold(1, u64::saturating_mul) } else { most.sum() };
    Some(most >= 1 << (bits - 1) && !steps_inside(fd, op))
}

/// How many operands of `o`, from the first, give its C type. A shift has the type of
/// what it shifts.
fn typing_operands(o: &PcodeOp) -> i32 {
    if o.code() == OpCode::CPUI_INT_LEFT { 1 } else { o.num_input() }
}

/// What the C of an operation has to do where its machine result wraps.
#[derive(Clone, Copy, Debug)]
pub(super) struct Wrap {
    /// The result can leave the range of the signed type.
    overflows: bool,
    /// The register bits to drop.
    excess: Option<Excess>,
}

/// The operations of `fd` that can wrap.
fn wrapping(fd: &Funcdata) -> BTreeMap<OpId, Wrap> {
    let (mut work, mut seen) = (Vec::new(), Vec::new());
    let wraps = fd.obank().iter_alive().filter_map(|op| {
        let overflows = overflows(fd, op)?;
        let out = fd.obank().get(op)?.get_out()?;
        let signed = is_signed(&fd.vn_type_def_facing(out));
        // A word has no register bits above it that C can read.
        let excess = fd.vbank().get(out)?.get_size() == 4 && reads_above(fd, op, overflows, signed, &mut work, &mut seen);
        let excess = excess.then_some(Excess { size: 4, signed });
        (overflows || excess.is_some()).then_some((op, Wrap { overflows, excess }))
    });
    wraps.collect()
}

/// Whether something reads the sign of the sum `op` or the register bits above it,
/// where they can differ from those of its value.
fn reads_above(
    fd: &Funcdata, op: OpId, overflows: bool, signed: bool, work: &mut Vec<VarnodeId>, seen: &mut Vec<VarnodeId>,
) -> bool {
    use OpCode::*;
    let Some(o) = fd.obank().get(op) else { return false };
    let negative = |vn: VarnodeId| fd.vbank().get(vn).is_some_and(|v| v.is_constant() && v.get_offset() >> 31 & 1 == 1);
    let difference = match o.code() {
        CPUI_INT_ADD => (0..2).filter_map(|i| o.get_in(i)).any(negative),
        CPUI_INT_SUB | CPUI_INT_2COMP => true,
        // A product comes back from the compiler as a clean `long`.
        _ => return false,
    };
    if !overflows && (signed || !difference) {
        return false;
    }
    // The compiler clears the upper bits of an unsigned sum itself where C reads it
    // unsigned, but not those of a difference below zero.
    let unsigned_reads = signed || difference;
    seen.clear();
    work.clear();
    work.extend(o.get_out());
    while let Some(vn) = work.pop() {
        if seen.contains(&vn) {
            continue;
        }
        if seen.len() == 64 {
            return true;
        }
        seen.push(vn);
        for reader in fd.vbank().get(vn).into_iter().flat_map(|v| v.descend_iter()) {
            let Some(r) = fd.obank().get(reader) else { continue };
            match r.code() {
                CPUI_INT_SRIGHT if r.get_in(0) == Some(vn) => return true,
                CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL | CPUI_INT_SEXT | CPUI_INT_SDIV | CPUI_INT_SREM | CPUI_FLOAT_INT2FLOAT
                | CPUI_INT_SCARRY | CPUI_INT_SBORROW => return true,
                // The other side of a call may read the sign, and the compiler clears nothing on the way.
                CPUI_CALL | CPUI_CALLIND | CPUI_RETURN => return true,
                CPUI_INT_RIGHT if unsigned_reads && r.get_in(0) == Some(vn) => return true,
                CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_LESS | CPUI_INT_LESSEQUAL | CPUI_INT_ZEXT | CPUI_INT_DIV | CPUI_INT_REM
                | CPUI_INT_CARRY | CPUI_LZCOUNT
                    if unsigned_reads => return true,
                CPUI_COPY | CPUI_CAST | CPUI_MULTIEQUAL | CPUI_INDIRECT | CPUI_INT_AND | CPUI_INT_OR | CPUI_INT_XOR | CPUI_INT_NEGATE => {
                    work.extend(r.get_out().filter(|&out| fd.vbank().get(out).is_some_and(|v| v.get_size() == 4)));
                }
                _ => {}
            }
        }
    }
    false
}

fn is_signed(ty: &Datatype) -> bool {
    ty.get_metatype() == type_metatype::TYPE_INT
}

/// Whether the C expression of `op` can leave bits above its one- or
/// three-byte result that do not extend it, given operands that have none.
pub(super) fn excess(fd: &Funcdata, op: OpId) -> Option<Excess> {
    use OpCode::*;
    let o = fd.obank().get(op)?;
    let out = o.get_out()?;
    let size = fd.vbank().get(out)?.get_size();
    if !matches!(size, 1 | 3) {
        return None;
    }
    let ty = fd.vn_type_def_facing(out);
    if ty.get_metatype() == type_metatype::TYPE_PTR {
        return None;
    }
    let signed = is_signed(&ty);
    let input = |slot: i32| o.get_in(slot).and_then(|vn| fd.vbank().get(vn).map(|v| (vn, v)));
    let reads_signed = |slot: i32| input(slot).is_some_and(|(vn, _)| is_signed(&fd.vn_type_read_facing(vn, op)));
    let mask = (1u64 << (size * 8)) - 1;
    // The bits that are zero in the value of either sign.
    let clear = if signed { !(mask >> 1) } else { !mask };
    let possible = match o.code() {
        CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_MULT | CPUI_INT_LEFT | CPUI_INT_2COMP | CPUI_INT_SDIV => true,
        CPUI_LOAD => signed || !crate::kuna_codespace::reads_word(fd, op),
        CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER => ty.get_metatype() != type_metatype::TYPE_BOOL,
        CPUI_INT_NEGATE => !signed || !reads_signed(0),
        CPUI_INT_AND if !signed => reads_signed(0) && reads_signed(1),
        CPUI_INT_AND | CPUI_INT_OR | CPUI_INT_XOR => reads_signed(0) != signed || reads_signed(1) != signed,
        CPUI_CAST | CPUI_COPY => input(0).is_some_and(|(_, v)| {
            v.get_size() == size && reads_signed(0) != signed && v.get_nz_mask() & !(mask >> 1) != 0
        }),
        CPUI_SUBPIECE => input(0).is_some_and(|(_, v)| {
            let shift = input(1).map_or(0, |(_, byte)| byte.get_offset()) * 8;
            v.get_size() > 8 || v.get_nz_mask().checked_shr(shift as u32).unwrap_or(0) & clear != 0
        }),
        CPUI_INT_SEXT | CPUI_INT_SRIGHT | CPUI_INT_SREM => !signed,
        CPUI_INT_RIGHT | CPUI_INT_DIV | CPUI_INT_REM => {
            signed && fd.vbank().get(out).is_some_and(|v| v.get_nz_mask() & !(mask >> 1) != 0)
        }
        CPUI_PIECE => signed,
        _ => false,
    };
    possible.then_some(Excess { size, signed })
}

/// An integer that no pointer converts to without a cast.
pub(super) fn is_word(ty: &Datatype) -> bool {
    matches!(ty.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN)
}

/// The first member of `union` that has a pointer of `size` bytes at `at`, itself or inside.
pub(super) fn pointer_member(union: &Datatype, at: i64, size: i32) -> Option<i32> {
    fn holds(ty: &Datatype, at: i64, size: i32, depth: u32) -> bool {
        if at < 0 || at + i64::from(size) > i64::from(ty.get_size()) || depth == 8 { return false; }
        match ty.get_metatype() {
            type_metatype::TYPE_PTR => at == 0 && ty.get_size() == size,
            type_metatype::TYPE_STRUCT | type_metatype::TYPE_UNION => fields(ty).any(|f| holds(&f.field_type, at - i64::from(f.offset), size, depth + 1)),
            type_metatype::TYPE_ARRAY => ty.get_array_base().is_some_and(|one| holds(&one, at % i64::from(one.get_align_size().max(1)), size, depth + 1)),
            _ => false,
        }
    }
    fn fields(ty: &Datatype) -> impl Iterator<Item = &crate::dtype::TypeField> { (0..).map_while(|i| ty.get_field(i)) }
    fields(union).position(|f| holds(&f.field_type, at - i64::from(f.offset), size, 0)).map(|i| i as i32)
}

/// Whether `vn` is the value a parameter of its own size has on entry.
fn is_parameter(fd: &Funcdata, vn: VarnodeId) -> bool {
    let proto = fd.get_func_proto();
    fd.vbank().get(vn).filter(|v| v.is_input() && proto.has_store()).is_some_and(|v| {
        (0..proto.num_params())
            .filter_map(|i| proto.get_param(i))
            .any(|param| param.get_address() == *v.get_addr() && param.get_size() == v.get_size())
    })
}

/// A negative constant whose magnitude the compiler takes for an unsigned word
/// or `long`, where the minus sign leaves it positive: the literal that has the
/// value, or None where the usual one does. `text` is the usual one.
pub(super) fn negative_literal(text: &str, magnitude: u64, size: i32) -> Option<String> {
    match (size, magnitude) {
        (2, 0x8000) => Some("(int)0x8000".to_owned()),
        (4, 0x8000_0000) => Some("(long)0x80000000".to_owned()),
        (3 | 4, 0x8000..=0xffff) if !text.ends_with('L') => Some(format!("{text}L")),
        _ => None,
    }
}

/// The arm of `c ? a : b` that has to be a `long` for a result wider than `int`
/// to keep both values. A hexadecimal literal from 0x8000 to 0xffff is an
/// `unsigned int`, and beside one the compiler converts a negative `int` to it:
/// `c ? -1 : 0x8000` is 0xffff. Every other pair keeps its values; the spelling
/// `(int)0x8000` would not, but no wider result is printed with it.
pub(super) fn long_arm(arms: [&str; 2], size: i32) -> Option<usize> {
    let negative = |text: &str| {
        text.strip_prefix('-').and_then(magnitude).is_some_and(|value| value <= 0x7fff)
    };
    let word = |text: &str| {
        text.starts_with("0x") && magnitude(text.trim_end_matches('U')).is_some_and(|value| (0x8000..=0xffff).contains(&value))
    };
    (size > 2).then(|| (0..2).find(|&arm| word(arms[arm]) && negative(arms[1 - arm]))).flatten()
}

/// The value of a literal without a sign or suffix.
fn magnitude(text: &str) -> Option<u64> {
    match text.strip_prefix("0x") {
        Some(digits) => u64::from_str_radix(digits, 16).ok(),
        None => text.parse().ok(),
    }
}

#[test]
fn only_an_unsigned_word_beside_a_negative_int_needs_a_long() {
    for negative in ["-1", "-10", "-0x7fff"] {
        for word in ["0x8000", "0xffff", "0x8000U"] {
            assert_eq!(long_arm([negative, word], 4), Some(1));
            assert_eq!(long_arm([word, negative], 4), Some(0));
            assert_eq!(long_arm([word, negative], 3), Some(0));
            assert_eq!(long_arm([word, negative], 2), None);
        }
        for other in ["0", "0x7fff", "0x8000L", "40000", "0x10000", "0x80000000", "'a'", "-0x8000L"] {
            assert_eq!(long_arm([negative, other], 4), None, "{negative} {other}");
        }
    }
    for other in ["0", "1", "0xffff", "-0x8000L", "-0x10000", "(long)0x80000000"] {
        assert_eq!(long_arm([other, "0x8000"], 4), None, "{other}");
    }
}

/// The width that a line of [`DeclarationLines`] does not go beyond by more than a name.
const LINE: usize = 90;

/// Locals of one base type share a line in the TASKING dialect, `int v1,*v2;`, in the
/// order of the first one of each type. There is no comment with the register.
#[derive(Default)]
pub(super) struct DeclarationLines(Vec<(String, Vec<(String, String, MarkupRef)>)>);

impl DeclarationLines {
    pub(super) fn add(&mut self, declared: &str, name: &str, markup: MarkupRef) {
        let base = declared.trim_end_matches(['*', ' ']);
        let stars = declared[base.len()..].trim().to_owned();
        let at = self.0.iter().position(|(ty, _)| ty == base).unwrap_or_else(|| {
            self.0.push((base.to_owned(), Vec::new()));
            self.0.len() - 1
        });
        self.0[at].1.push((stars, name.to_owned(), markup));
    }
}

impl PrintC {
    pub(super) fn emit_declaration_lines(&mut self, lines: &DeclarationLines) {
        let plain = prettyprint::SyntaxHighlight::NoColor;
        for (base, locals) in &lines.0 {
            // The columns used in the open line, if there is one.
            let mut open: Option<usize> = None;
            for (stars, name, markup) in locals {
                if open.is_some_and(|used| used >= LINE) {
                    self.emit.print(";", plain);
                    open = None;
                }
                if open.is_some() {
                    self.emit.print(",", plain);
                } else {
                    self.emit.tag_line();
                    self.emit.tag_type(base, prettyprint::SyntaxHighlight::TypeColor, markup);
                    self.emit.print(" ", plain);
                }
                let id = self.emit.begin_var_decl(markup);
                self.emit.print(stars, plain);
                self.emit.tag_variable(name, prettyprint::SyntaxHighlight::VarColor, markup);
                self.emit.end_var_decl(id);
                open = Some(open.unwrap_or(base.len()) + stars.len() + name.len() + 1);
            }
            self.emit.print(";", plain);
        }
    }

    /// [`long_arm`] for the conditional that the assignments `arms` print as.
    pub(super) fn long_assignment(&self, fd: &Funcdata, arch: &Architecture, arms: [OpId; 2]) -> Option<OpId> {
        if !self.prints_words() {
            return None;
        }
        let text = |op| {
            let o = fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_COPY)?;
            self.integer_constant_token(fd, arch, o.get_in(0)?, op)
        };
        let size = fd.obank().get(arms[0])?.get_out().and_then(|vn| fd.vbank().get(vn))?.get_size();
        long_arm([&text(arms[0])?, &text(arms[1])?], size).map(|arm| arms[arm])
    }

    pub(super) fn prints_words(&self) -> bool {
        self.rt_ctx.ccarm && self.out_lang == crate::kuna_lang::OutLang::C
    }

    /// Find the operations of a function that can wrap, before any of it prints.
    pub(super) fn plan_wrapping(&mut self, fd: &Funcdata) {
        self.wrapping = if self.prints_words() { wrapping(fd) } else { BTreeMap::new() };
    }

    fn overflows(&self, op: OpId) -> bool {
        self.wrapping.get(&op).is_some_and(|wrap| wrap.overflows)
    }

    /// The type of the pointer of `size` bytes that the copy `op` puts in `vn`. A parameter in a
    /// pointer register is declared as one even if the body never uses it so.
    pub(super) fn assigned_pointer(&self, fd: &Funcdata, vn: VarnodeId, op: OpId, size: i32) -> Option<Rc<Datatype>> {
        let copy = fd.obank().get(op).filter(|o| self.prints_words() && o.code() == OpCode::CPUI_COPY && o.get_out() == Some(vn))?;
        let value = copy.get_in(0)?;
        let v = fd.vbank().get(value).filter(|v| !v.is_constant() && v.get_size() == size)?;
        let proto = fd.get_func_proto();
        let declared = || (0..proto.num_params()).filter_map(|i| proto.get_param(i))
            .find(|param| param.get_address() == *v.get_addr() && param.get_size() == size).and_then(|param| param.get_type().cloned());
        let ty = if v.is_input() && proto.has_store() { declared() } else { None }.unwrap_or_else(|| fd.vn_type_read_facing(value, op));
        (ty.get_metatype() == type_metatype::TYPE_PTR).then_some(ty)
    }

    /// The bits to drop from `op`'s printed result ([`excess`], [`wrapping`]).
    pub(super) fn word_excess(&self, fd: &Funcdata, op: OpId) -> Option<Excess> {
        if !self.prints_words() {
            return None;
        }
        self.wrapping.get(&op).and_then(|wrap| wrap.excess).or_else(|| excess(fd, op))
    }

    /// The bits to drop where the C reads the variable `vn` prints as: one in
    /// memory, one that `vn` covers only part of, or a parameter that
    /// [`Self::emit_word_parameters`] did not extend.
    pub(super) fn word_read_excess(&self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId) -> Option<Excess> {
        let v = fd.vbank().get(vn).filter(|_| self.prints_words())?;
        let size = v.get_size();
        if !matches!(size, 1 | 3) || v.is_constant() || v.is_annotation() {
            return None;
        }
        let ty = fd.vn_type_def_facing(vn);
        if ty.get_metatype() == type_metatype::TYPE_PTR {
            return None;
        }
        let high = v.get_high();
        let partial = || {
            high.and_then(|high| self.emitted_high_symbol(fd, high))
                .and_then(|(_, _, whole)| whole)
                .is_some_and(|whole| whole.get_size() > size)
        };
        let memory = || {
            v.is_persist() && arch.translate().get_register_name(v.get_space(), v.get_offset(), size).is_empty()
        };
        let parameter = || is_parameter(fd, vn) && !high.is_some_and(|high| self.word_parameters.contains(&high));
        (partial() || memory() || parameter()).then(|| Excess { size, signed: is_signed(&ty) })
    }

    /// Extend each one- or three-byte parameter the body reads, as statements
    /// ahead of it: `n &= 0xff;`. Every later read, a loop's and an in-place
    /// operator's too, then sees the parameter's own value.
    pub(super) fn emit_word_parameters(&mut self, fd: &Funcdata) {
        let proto = fd.get_func_proto();
        if !self.prints_words() || !proto.has_store() {
            return;
        }
        for i in 0..proto.num_params() {
            let Some(param) = proto.get_param(i) else { continue };
            let size = param.get_size();
            if !matches!(size, 1 | 3) {
                continue;
            }
            let Some(vn) = fd.find_varnode_input(size, &param.get_address()) else { continue };
            let Some(v) = fd.vbank().get(vn) else { continue };
            let read = v.descend_iter().next().is_some();
            let ty = fd.vn_type_def_facing(vn);
            let (true, Some(high)) = (read && ty.get_metatype() != type_metatype::TYPE_PTR, v.get_high()) else { continue };
            // A body that reads the storage under another name is not helped.
            let Some(name) = self.emitted_high_name(fd, high).filter(|name| self.signature_param_names.get(&i) == Some(name))
            else {
                continue;
            };
            if !self.word_parameters.insert(high) {
                continue;
            }
            let mut markup = MarkupRef::none();
            markup.symref = fd.kuna_high_symbol_wire_id(high);
            self.emit.tag_line();
            self.emit.tag_variable(&name, prettyprint::SyntaxHighlight::VarColor, &markup);
            let plain = prettyprint::SyntaxHighlight::NoColor;
            if is_signed(&ty) {
                let (helper, result) = if size == 1 { ("SEXT12", 2) } else { ("SEXT34", 4) };
                self.unit_calls.record_sized(helper, result);
                self.emit.print(&format!(" = {helper}("), plain);
                self.emit.tag_variable(&name, prettyprint::SyntaxHighlight::VarColor, &markup);
                self.emit.print(");", plain);
            } else {
                self.emit.print(if size == 1 { " &= 0xff;" } else { " &= 0xffffff;" }, plain);
            }
        }
    }

    /// Whether `op` is an operator that prints as a call ([`overlong_shift`],
    /// [`buffer_start`]).
    pub(super) fn calls_helper(&self, fd: &Funcdata, op: OpId) -> bool {
        self.prints_words() && (overlong_shift(fd, op).is_some() || fd.get_arch().tasking_c && buffer_start(fd, op).is_some())
    }

    /// Print `op` as `ALIGN2(x,m)` in the TASKING dialect if it is [`buffer_start`].
    pub(super) fn op_buffer_start_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        let Some((x, m)) = (self.prints_words() && arch.tasking_c).then(|| buffer_start(fd, op)).flatten() else { return false };
        self.wide_open(op, "ALIGN2", 2, 2);
        for vn in [x, m] {
            if !self.push_word_operand(fd, arch, vn, op, "ALIGN2") {
                self.push_vn_ir(fd, arch, vn, op);
            }
        }
        true
    }

    /// Print `op` as a call where its count can reach the width of its C type.
    /// False, with nothing printed, for any other op.
    pub(super) fn op_shift_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        let Some(name) = self.prints_words().then(|| overlong_shift(fd, op)).flatten() else { return false };
        let Some((code, Some(value), Some(count))) = fd.obank().get(op).map(|o| (o.code(), o.get_in(0), o.get_in(1))) else { return false };
        self.wide_open(op, name, if name.ends_with('2') { 2 } else { 4 }, 2);
        if !self.push_word_operand(fd, arch, value, op, name) {
            self.push_word_argument(fd, arch, value, op, code == OpCode::CPUI_INT_SRIGHT);
        }
        // A negative count converts to one far above the width, as in the machine.
        self.push_word_argument(fd, arch, count, op, false);
        true
    }

    /// Push an argument that its parameter converts. Only a one- or three-byte value
    /// has to be extended here.
    fn push_word_argument(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId, signed: bool) {
        if fd.vbank().get(vn).is_some_and(|v| matches!(v.get_size(), 1 | 3)) {
            self.push_word(fd, arch, vn, op, signed);
        } else {
            self.push_vn_ir(fd, arch, vn, op);
        }
    }

    /// The type to convert the first operand of `op` to, where the machine wraps
    /// and C would compute in a signed type.
    pub(super) fn wrapping_type(&self, fd: &Funcdata, arch: &Architecture, op: OpId) -> Option<Rc<Datatype>> {
        if !self.needs_unsigned(fd, arch, op, 0) || self.calls_helper(fd, op) {
            return None;
        }
        let size = fd.vbank().get(fd.obank().get(op)?.get_out()?)?.get_size();
        arch.types().get_base(size, type_metatype::TYPE_UINT).ok()
    }

    /// Whether `op` can wrap and the first two terms that C combines are signed.
    fn needs_unsigned(&self, fd: &Funcdata, arch: &Architecture, op: OpId, depth: u32) -> bool {
        let Some(o) = fd.obank().get(op).filter(|_| self.overflows(op)) else { return false };
        let flat = matches!(o.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_MULT);
        let unsigned = |slot: i32| {
            o.get_in(slot).is_some_and(|vn| {
                if slot == 1 && flat { self.starts_unsigned(fd, arch, vn, op, depth) } else { self.prints_unsigned(fd, arch, vn, op, 0) }
            })
        };
        !(0..typing_operands(o)).any(unsigned) && !self.joins_unsigned(fd, arch, op, 0)
    }

    /// Whether the right operand `vn` of the sum or product `op` starts with an
    /// unsigned term. `a + (b + c)` prints without the parentheses, so that C adds
    /// `a + b` first, whatever type `c` has.
    fn starts_unsigned(&self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId, depth: u32) -> bool {
        let inner = || {
            let def = fd.vbank().get(vn).filter(|v| v.is_implied())?.get_def()?;
            let same = fd.obank().get(def)?.code() == fd.obank().get(op)?.code();
            (same && !self.wrapping.get(&def).is_some_and(|wrap| wrap.excess.is_some())).then_some(def)
        };
        match inner() {
            Some(_) if depth == 8 => false,
            Some(def) => {
                self.needs_unsigned(fd, arch, def, depth + 1)
                    || fd.obank().get(def).and_then(|o| o.get_in(0)).is_some_and(|first| self.starts_unsigned(fd, arch, first, def, depth + 1))
            }
            None => self.prints_unsigned(fd, arch, vn, op, 0),
        }
    }

    /// The signed type to convert the result of `op` back to. C computes an
    /// operation that can wrap unsigned, and what it prints in would read that type.
    pub(super) fn restored_type(&self, fd: &Funcdata, arch: &Architecture, op: OpId) -> Option<Rc<Datatype>> {
        self.restores(fd, op).then(|| {
            let size = fd.vbank().get(fd.obank().get(op)?.get_out()?)?.get_size();
            arch.types().get_base(size, type_metatype::TYPE_INT).ok()
        })?
    }

    fn restores(&self, fd: &Funcdata, op: OpId) -> bool {
        if !self.wrapping.get(&op).is_some_and(|wrap| wrap.overflows && wrap.excess.is_none()) {
            return false;
        }
        let Some(out) = fd.obank().get(op).and_then(|o| o.get_out()) else { return false };
        let signed = matches!(fd.vn_type_def_facing(out).get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_ENUM_INT);
        signed && self.type_is_read(fd, out, 0)
    }

    /// Whether the type of `vn` matters where it prints. An assignment, a conversion
    /// and an operation that is unsigned itself take the bits as they are.
    fn type_is_read(&self, fd: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
        use OpCode::*;
        let beside = |reader: OpId| fd.obank().get(reader).and_then(|r| r.get_in(1)).and_then(|c| fd.vbank().get(c)).filter(|c| c.is_constant());
        fd.vbank().get(vn).filter(|v| v.is_implied()).is_some_and(|v| {
            v.descend_iter().any(|reader| match fd.obank().get(reader).map(|r| (r.code(), r.get_out())) {
                Some((CPUI_CAST | CPUI_STORE | CPUI_RETURN | CPUI_SUBPIECE, _)) => false,
                // `x & 0x100U` is unsigned either way, and `x == 5` compares the bits.
                Some((CPUI_INT_AND, _)) if beside(reader).is_some_and(|c| c.is_unsigned_print()) => false,
                Some((CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL, _))
                    if beside(reader).is_some_and(|c| c.get_offset() >> (c.get_size().clamp(1, 4) * 8 - 1) == 0) => false,
                Some((CPUI_COPY | CPUI_INT_AND | CPUI_INT_OR | CPUI_INT_XOR | CPUI_INT_NEGATE, Some(copy))) =>
                    depth == 8 || self.type_is_read(fd, copy, depth + 1),
                _ => !self.overflows(reader),
            })
        })
    }

    /// Push the first operand of `op` as `unsigned`. That conversion extends a word and
    /// takes an address by itself, so the operand's own conversion is left out.
    pub(super) fn push_wrapping_operand(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId, unsigned: &Rc<Datatype>) {
        let word = || {
            let def = fd.vbank().get(vn).filter(|v| v.is_implied())?.get_def()?;
            let o = fd.obank().get(def)?;
            let input = o.get_in(0)?;
            let ty = fd.vn_type_read_facing(input, def).get_metatype();
            let word = fd.vbank().get(input)?.get_size() == 2;
            let plain = match o.code() {
                OpCode::CPUI_INT_ZEXT => ty == type_metatype::TYPE_BOOL || word && ty == type_metatype::TYPE_UINT,
                OpCode::CPUI_INT_SEXT => word && ty == type_metatype::TYPE_INT,
                OpCode::CPUI_CAST => {
                    word && unsigned.get_size() == 2
                        && matches!(ty, type_metatype::TYPE_PTR | type_metatype::TYPE_INT | type_metatype::TYPE_UINT)
                }
                _ => false,
            };
            plain.then_some((input, def))
        };
        let (vn, reader) = word().unwrap_or((vn, op));
        // An address in a named object is computed, not only converted.
        if self.push_ptr_machine_int_cast(fd, arch, reader, vn, unsigned) {
            return;
        }
        self.push_cast_open(unsigned, op);
        self.push_vn_ir(fd, arch, vn, reader);
        self.push_cast_close(unsigned);
    }

    /// Whether an operand of `op` prints in the unsigned type of its size, which makes
    /// C compute in it. An `unsigned int` does not beside a `long`, which holds its
    /// values.
    fn computes_unsigned(&self, fd: &Funcdata, arch: &Architecture, op: OpId, depth: u32) -> bool {
        let Some(o) = fd.obank().get(op).filter(|_| depth < 8) else { return false };
        (0..typing_operands(o)).filter_map(|i| o.get_in(i)).any(|vn| self.prints_unsigned(fd, arch, vn, op, depth))
    }

    fn prints_unsigned(&self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId, depth: u32) -> bool {
        use OpCode::*;
        let size = fd.obank().get(op).and_then(|o| o.get_out()).and_then(|out| fd.vbank().get(out)).map(|out| out.get_size());
        let Some(v) = fd.vbank().get(vn).filter(|v| Some(v.get_size()) == size) else { return false };
        if v.is_constant() {
            // `1U` is an `unsigned int`; `1UL` and `0x10000U` are `unsigned long`.
            return v.is_unsigned_print() && (size == Some(2) || v.is_long_print() || v.get_offset() > 0xffff);
        }
        let typed = || {
            matches!(self.printed_operand_type(fd, vn, op).get_metatype(), type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN)
        };
        let Some(def) = v.get_def().filter(|_| v.is_implied()) else { return typed() };
        match fd.obank().get(def).map(|d| d.code()) {
            Some(CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_MULT | CPUI_INT_2COMP | CPUI_INT_LEFT) => match self.wrapping.get(&def) {
                Some(Wrap { excess: Some(excess), .. }) => !excess.signed,
                Some(_) => !self.restores(fd, def),
                None => self.computes_unsigned(fd, arch, def, depth + 1),
            },
            Some(CPUI_INT_AND | CPUI_INT_OR | CPUI_INT_XOR | CPUI_INT_NEGATE) => self.computes_unsigned(fd, arch, def, depth + 1),
            Some(CPUI_CAST | CPUI_LOAD) => typed(),
            Some(CPUI_INT_ZEXT) => self.zext_prints_cast(fd, arch, def, op),
            // A cast too many does no harm.
            _ => false,
        }
    }

    /// Whether the sum `op` prints without parentheses to the right of an unsigned
    /// term: C adds `a + b + c + d` from the left, however the machine paired them.
    fn joins_unsigned(&self, fd: &Funcdata, arch: &Architecture, op: OpId, depth: u32) -> bool {
        let plain_sum = |op: OpId| {
            let o = fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_INT_ADD)?;
            let constant = o.get_in(1).and_then(|vn| fd.vbank().get(vn)).is_some_and(|v| v.is_constant());
            (!constant && !self.wrapping.get(&op).is_some_and(|wrap| wrap.excess.is_some())).then_some(o)
        };
        let reader = || {
            let out = plain_sum(op).filter(|_| depth < 8)?.get_out()?;
            let v = fd.vbank().get(out).filter(|v| v.is_implied())?;
            let mut readers = v.descend_iter();
            let reader = readers.next().filter(|_| readers.next().is_none())?;
            Some((out, reader, fd.obank().get(reader).filter(|r| r.code() == OpCode::CPUI_INT_ADD)?.get_in(0)?))
        };
        reader().is_some_and(|(out, reader, first)| {
            if first == out { self.joins_unsigned(fd, arch, reader, depth + 1) } else { self.prints_unsigned(fd, arch, first, reader, 0) }
        })
    }

    /// Open the expression that extends the value pushed next from its size.
    pub(super) fn push_excess_open(&mut self, excess: Excess, op: OpId) {
        if excess.size == 4 {
            self.wide_open(op, if excess.signed { "SEXT44" } else { "ZEXT44" }, 4, 1);
            return;
        }
        if !excess.signed {
            self.push_op(&tokens::BITWISE_AND, Some(op_key(op)));
            return;
        }
        let (name, size) = if excess.size == 1 { ("SEXT12", 2) } else { ("SEXT34", 4) };
        self.unit_calls.record_sized(name, size);
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::with_op(name, TagType::OpToken, SyntaxHighlight::no_color, op_key(op)));
    }

    pub(super) fn push_excess_close(&mut self, excess: Excess, op: OpId) {
        if !excess.signed && excess.size != 4 {
            self.push_constant_ir((1 << (excess.size * 8)) - 1, if excess.size == 1 { 2 } else { 4 }, op);
        }
    }

    /// The type a helper's unsigned result is read as inside an expression.
    /// Its C operators would otherwise take it for unsigned.
    pub(super) fn word_result_cast(&self, fd: &Funcdata, op: OpId) -> Option<Rc<Datatype>> {
        if !self.prints_words() {
            return None;
        }
        let o = fd.obank().get(op).filter(|o| matches!(o.code(), OpCode::CPUI_PIECE | OpCode::CPUI_SUBPIECE))?;
        let out = o.get_out()?;
        fd.vbank().get(out).filter(|v| v.is_implied() && matches!(v.get_size(), 2 | 4))?;
        Some(fd.vn_type_def_facing(out)).filter(|ty| is_signed(ty))
    }

    /// Push an operand of the helper `name` as the integer its prototype takes.
    /// False, with nothing pushed, where the operand prints as usual.
    pub(super) fn push_word_operand(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId, name: &str) -> bool {
        if !self.prints_words() || (name != "CONCAT24" && definition(name).is_none()) {
            return false;
        }
        let ty = fd.vn_type_read_facing(vn, op);
        let Some(v) = fd.vbank().get(vn) else { return false };
        if v.get_size() == 4 {
            if let Some((float, reader)) = self.float_source(fd, arch, vn, op) {
                self.push_float_bits_open(arch, op, false);
                self.push_vn_ir(fd, arch, float, reader);
                return true;
            }
        }
        let Ok(word) = arch.types().get_base(v.get_size(), type_metatype::TYPE_UINT) else { return false };
        match ty.get_metatype() {
            type_metatype::TYPE_PTR => {
                self.push_cast_open(&word, op);
                self.push_vn_ir(fd, arch, vn, op);
                self.push_cast_close(&word);
            }
            type_metatype::TYPE_FLOAT if v.is_constant() => self.push_constant_ir(v.get_offset(), v.get_size(), op),
            _ => return false,
        }
        true
    }
}
