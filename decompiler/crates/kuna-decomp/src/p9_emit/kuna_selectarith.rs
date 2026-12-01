//! (kuna `selectarith`) A comparison used as a number prints as the select it
//! computes.
//!
//! An optimizing compiler turns a small `if` or `?:` whose arms are constants
//! into branch-free arithmetic on a comparison's 0/1 result (`setcc` with
//! `neg`, `and`, `lea` or `sbb`), which prints as the arithmetic:
//!
//! ```c
//! return -(unsigned int)(a0 == 0) & 0xfffffff6;
//! v9 = 5 - (unsigned int)(a1->field_0x8 == 0);
//! ```
//!
//! An expression built only from ONE boolean value `b` and constants takes
//! exactly two values. [`select`] proves it: it walks the expression the printer
//! would inline (implied varnodes only) through negation, the bitwise and
//! additive operators, multiplication, shifts, extensions, truncation and casts,
//! down to constants and to the boolean, the 1-byte output of a comparison or a
//! boolean operator (0 or 1 by p-code semantics, whatever reads it). Every read
//! of the boolean must be the same comparison: one varnode, or comparisons with
//! the same operator over the same input varnodes. The two values are then
//! computed by evaluating each operator at its own width with `b = 1` and
//! `b = 0` (the engine's own `OpBehavior` table, so signedness and truncation
//! are the p-code's); no pattern list decides them. A pair `{0, 1}` is the
//! boolean itself and is left alone, as is a constant expression.
//!
//! Under `auto`, in a function the per-function detector does not call
//! unoptimized, such an expression that is a whole statement value prints as
//! the choice: `v = (C) ? A : B;` for an assignment and `if (C) return A;
//! return B;` for a returned select (two statements, so an `if` whose whole
//! body it is keeps its braces). `ternary` prints every one as `?:`
//! (`return (C) ? A : B;`), in every function. A call argument of at most four
//! bytes prints as `f((C) ? A : B)`: the
//! conditional is an `int` or `unsigned int`, whose low bytes are the argument
//! whatever the callee declares. An assignment of the mask 0 or all ones to a
//! variable that is then computed with stays arithmetic: that is the high word
//! of a sign-extended or borrowing wide value, not a choice. `C` is the boolean
//! printed as an `if` condition prints it, evaluated once before either value.
//!
//! A returned select narrower than an `int` keeps its arithmetic under every
//! value. The function's narrow return type is the engine's reading of a value
//! the machine code computes in the whole register, and a caller that reads the
//! whole register still gets it from the arithmetic, which C evaluates at `int`
//! width; a compiler returning a narrow constant may write its low bytes alone.
//!
//! Each value prints as an integer literal of the destination's type: signed
//! when the type is signed or the value is a negative number of magnitude below
//! 0x100 (`-10`, not `0xfffffff6`), unsigned otherwise. [`arm_signs`] checks
//! that the C conditional over the two literals, after the usual arithmetic
//! conversions, converts back to both values at the destination's width
//! (`c ? -1 : 0x80000000` is an `unsigned int`), and prints both unsigned when
//! it would not.

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;

/// Deepest operator chain walked from the root of a select.
const DEPTH: u32 = 8;

/// A negative value above `-SMALL_NEGATIVE` prints signed even where the
/// destination is unsigned.
const SMALL_NEGATIVE: i64 = 0x100;

/// How a select over one boolean prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectArith {
    /// The arithmetic, as the IR computes it.
    Keep,
    /// `(C) ? A : B` for an assignment, a return and a call argument, in every
    /// function.
    Ternary,
    /// `(C) ? A : B` for an assignment and `if (C) return A; return B;` for a
    /// returned select, in functions not called unoptimized.
    Auto,
}

impl SelectArith {
    pub fn parse(p1: &str) -> kuna_base::error::KunaResult<(SelectArith, String)> {
        match p1.trim().to_ascii_lowercase().as_str() {
            "keep" | "off" => Ok((SelectArith::Keep, "Select arithmetic prints as computed".to_string())),
            "ternary" | "on" => Ok((SelectArith::Ternary, "Select arithmetic prints as a ternary".to_string())),
            "auto" => Ok((
                SelectArith::Auto,
                "Select arithmetic prints as a ternary, a returned one as two returns, in optimized functions".to_string(),
            )),
            other => Err(kuna_base::error::KunaError::parse(format!(
                "Unknown selectarith value: {other} (expected keep, ternary or auto)"
            ))),
        }
    }
}

/// An expression over one boolean and constants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Const(u64),
    Bool,
    Op { opc: OpCode, size: i32, in_size: i32, args: Vec<Term> },
}

/// A proven select: the boolean, the op that reads it, the width and the two
/// values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Select {
    pub cond: VarnodeId,
    pub reader: OpId,
    pub size: i32,
    pub on_true: u64,
    pub on_false: u64,
}

fn mask(size: i32) -> u64 {
    if size >= 8 { u64::MAX } else { (1u64 << (8 * size.max(0))) - 1 }
}

fn boolean_op(opc: OpCode) -> bool {
    use OpCode::*;
    matches!(
        opc,
        CPUI_INT_EQUAL
            | CPUI_INT_NOTEQUAL
            | CPUI_INT_SLESS
            | CPUI_INT_SLESSEQUAL
            | CPUI_INT_LESS
            | CPUI_INT_LESSEQUAL
            | CPUI_INT_CARRY
            | CPUI_INT_SCARRY
            | CPUI_INT_SBORROW
            | CPUI_FLOAT_EQUAL
            | CPUI_FLOAT_NOTEQUAL
            | CPUI_FLOAT_LESS
            | CPUI_FLOAT_LESSEQUAL
            | CPUI_FLOAT_NAN
            | CPUI_BOOL_NEGATE
            | CPUI_BOOL_AND
            | CPUI_BOOL_OR
            | CPUI_BOOL_XOR
    )
}

fn arithmetic_op(opc: OpCode) -> bool {
    use OpCode::*;
    matches!(
        opc,
        CPUI_INT_ZEXT
            | CPUI_INT_SEXT
            | CPUI_INT_2COMP
            | CPUI_INT_NEGATE
            | CPUI_INT_AND
            | CPUI_INT_OR
            | CPUI_INT_XOR
            | CPUI_INT_ADD
            | CPUI_INT_SUB
            | CPUI_INT_MULT
            | CPUI_INT_LEFT
            | CPUI_INT_RIGHT
            | CPUI_INT_SRIGHT
            | CPUI_SUBPIECE
            | CPUI_CAST
            | CPUI_COPY
    )
}

/// The identity of a comparison: its operator and its inputs (a varnode, or a
/// constant's size and value).
type CondKey = (OpCode, Vec<(Option<VarnodeId>, i32, u64)>);

fn cond_key(fd: &Funcdata, op: OpId) -> Option<CondKey> {
    let o = fd.obank().get(op)?;
    let mut ins = Vec::with_capacity(o.num_input() as usize);
    for i in 0..o.num_input() {
        let vn = o.get_in(i)?;
        let v = fd.vbank().get(vn)?;
        ins.push(if v.is_constant() { (None, v.get_size(), v.get_offset()) } else { (Some(vn), 0, 0) });
    }
    Some((o.code(), ins))
}

struct Walk {
    cond: Option<(VarnodeId, OpId, CondKey)>,
}

impl Walk {
    fn input(&mut self, fd: &Funcdata, vn: VarnodeId, reader: OpId, depth: u32) -> Option<Term> {
        let v = fd.vbank().get(vn)?;
        if v.is_constant() {
            return Some(Term::Const(v.get_offset() & mask(v.get_size())));
        }
        let def = v.get_def()?;
        let code = fd.obank().get(def)?.code();
        if boolean_op(code) && v.get_size() == 1 {
            let key = cond_key(fd, def)?;
            match &self.cond {
                None => self.cond = Some((vn, reader, key)),
                Some((_, _, k)) if *k == key => {}
                Some(_) => return None,
            }
            return Some(Term::Bool);
        }
        if !v.is_implied() {
            return None;
        }
        self.op(fd, def, depth)
    }

    fn op(&mut self, fd: &Funcdata, op: OpId, depth: u32) -> Option<Term> {
        if depth == 0 {
            return None;
        }
        let o = fd.obank().get(op)?;
        let opc = o.code();
        if !arithmetic_op(opc) {
            return None;
        }
        let size = fd.vbank().get(o.get_out()?)?.get_size();
        let in_size = fd.vbank().get(o.get_in(0)?)?.get_size();
        if size > 8 || in_size > 8 {
            return None;
        }
        let mut args = Vec::with_capacity(o.num_input() as usize);
        for i in 0..o.num_input() {
            args.push(self.input(fd, o.get_in(i)?, op, depth - 1)?);
        }
        Some(Term::Op { opc, size, in_size, args })
    }
}

/// The engine's emulation of an op-code.
pub type Behavior<'a> = &'a dyn Fn(OpCode) -> Option<std::rc::Rc<dyn kuna_num::opbehavior::OpBehavior>>;

/// The value of `t` with the boolean at `b`, or `None` when an operator cannot
/// be evaluated.
pub fn eval(behavior: Behavior, t: &Term, b: u64) -> Option<u64> {
    match t {
        Term::Const(c) => Some(*c),
        Term::Bool => Some(b),
        Term::Op { opc, size, in_size, args } => {
            let vals = args.iter().map(|a| eval(behavior, a, b)).collect::<Option<Vec<_>>>()?;
            let r = match opc {
                OpCode::CPUI_CAST | OpCode::CPUI_COPY => vals[0],
                _ => {
                    let behave = behavior(*opc)?;
                    if behave.is_special() {
                        return None;
                    }
                    if behave.is_unary() {
                        behave.evaluate_unary(*size, *in_size, vals[0]).ok()?
                    } else {
                        behave.evaluate_binary(*size, *in_size, vals[0], *vals.get(1)?).ok()?
                    }
                }
            };
            Some(r & mask(*size))
        }
    }
}

fn has_op(t: &Term) -> bool {
    matches!(t, Term::Op { opc, args, .. }
        if !matches!(opc, OpCode::CPUI_CAST | OpCode::CPUI_COPY) || args.iter().any(has_op))
}

/// The select the op `root` computes, if its value is a function of one boolean
/// and constants taking two values other than 0 and 1.
pub fn select(fd: &Funcdata, root: OpId) -> Option<Select> {
    let mut walk = Walk { cond: None };
    let term = walk.op(fd, root, DEPTH)?;
    let (cond, reader, _) = walk.cond?;
    if !has_op(&term) {
        return None;
    }
    let size = match &term {
        Term::Op { size, .. } => *size,
        _ => return None,
    };
    let arch = fd.get_arch();
    let behavior = |opc| arch.op_behavior(opc).cloned();
    let [on_true, on_false] = values(&behavior, &term)?;
    Some(Select { cond, reader, size, on_true, on_false })
}

/// The values of `t` with the boolean true and false, when they are two values
/// other than 0 and 1.
pub fn values(behavior: Behavior, t: &Term) -> Option<[u64; 2]> {
    let on_true = eval(behavior, t, 1)?;
    let on_false = eval(behavior, t, 0)?;
    (on_true != on_false && (on_true | on_false) != 1).then_some([on_true, on_false])
}

/// The C type of an integer literal: its rank (`int` 0, `long` 1) and whether it
/// is unsigned (C11 6.4.4.1, LP64).
fn literal_type(magnitude: u64, hex: bool) -> (u8, bool) {
    if magnitude <= 0x7fff_ffff {
        (0, false)
    } else if hex && magnitude <= 0xffff_ffff {
        (0, true)
    } else if magnitude <= 0x7fff_ffff_ffff_ffff {
        (1, false)
    } else {
        (1, true)
    }
}

/// The C value and type of the literal `value` printed at `size` bytes, as
/// `-magnitude` when `signed` and negative, in hexadecimal or decimal.
fn literal(value: u64, size: i32, signed: bool, hex: bool) -> (i128, (u8, bool)) {
    let v = value & mask(size);
    let s = sign_extend(v, size);
    if !(signed && s < 0) {
        return (v as i128, literal_type(v, hex));
    }
    let magnitude = s.unsigned_abs();
    let ty = literal_type(magnitude, hex);
    let bits = if ty.0 == 0 { 32 } else { 64 };
    let x = if ty.1 { (-(magnitude as i128)).rem_euclid(1i128 << bits) } else { -(magnitude as i128) };
    (x, ty)
}

/// Whether the conditional over the two printed literals `(value, signed)`,
/// converted to `size` bytes, gives back each value, whichever base the
/// printer writes them in (C11 6.5.15p5, 6.3.1.8).
fn converted(arms: [(u64, bool); 2], size: i32) -> bool {
    let m = mask(size);
    [[false, false], [false, true], [true, false], [true, true]].into_iter().all(|hex| {
        let (a, ta) = literal(arms[0].0, size, arms[0].1, hex[0]);
        let (b, tb) = literal(arms[1].0, size, arms[1].1, hex[1]);
        let rank = ta.0.max(tb.0);
        let unsigned = (ta.0 == rank && ta.1) || (tb.0 == rank && tb.1);
        let bits = if rank == 0 { 32 } else { 64 };
        [(a, arms[0].0), (b, arms[1].0)].into_iter().all(|(x, v)| {
            let x = if unsigned { x.rem_euclid(1i128 << bits) } else { x };
            (x.rem_euclid(1i128 << 64) as u64) & m == v & m
        })
    })
}

fn sign_extend(v: u64, size: i32) -> i64 {
    if size >= 8 {
        return v as i64;
    }
    let shift = 64 - 8 * size as u32;
    ((v << shift) as i64) >> shift
}

/// Whether each of the two values prints signed (`-10`) or unsigned
/// (`0xfffffff6`) at `size` bytes into a destination that is `signed`: signed
/// when the destination is, or when the value is a small negative number,
/// provided the conditional over the two literals still converts to both values.
pub fn arm_signs(values: [u64; 2], size: i32, signed: bool) -> [bool; 2] {
    let want = values.map(|v| {
        let s = sign_extend(v & mask(size), size);
        s < 0 && (signed || s > -SMALL_NEGATIVE)
    });
    if converted([(values[0], want[0]), (values[1], want[1])], size) {
        want
    } else {
        [false, false]
    }
}

/// Whether a type is an integer the select's values can be written to: not a
/// pointer, float, bool or structure.
pub fn integer_destination(ty: &crate::dtype::Datatype) -> bool {
    matches!(ty.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN)
}

/// How the statement `stmt` prints a select: the varnode it assigns (`None` for
/// a returned value) and the select.
pub fn site(fd: &Funcdata, stmt: OpId) -> Option<(Option<VarnodeId>, Select)> {
    let o = fd.obank().get(stmt)?;
    if o.code() == OpCode::CPUI_RETURN {
        if o.num_input() != 2 || o.get_halt_type() != 0 {
            return None;
        }
        let vn = o.get_in(1)?;
        let v = fd.vbank().get(vn)?;
        if !v.is_implied() {
            return None;
        }
        let sel = select(fd, v.get_def()?)?;
        let ty = fd.get_func_proto().get_output_type()?;
        if !integer_destination(ty) || ty.get_size() != sel.size {
            return None;
        }
        return Some((None, sel));
    }
    let out = o.get_out()?;
    let v = fd.vbank().get(out)?;
    if v.is_implied() {
        return None;
    }
    let sel = select(fd, stmt)?;
    if mask_in_arithmetic(fd, out, &sel) {
        return None;
    }
    Some((Some(out), sel))
}

/// Whether the select assigned to `out` is the mask 0 or all ones and `out` is
/// computed with: the high word of a sign-extended or borrowing wide value
/// (`hi = -(unsigned int)(lo < x); ... a * hi`), which is arithmetic, not a
/// choice between two numbers.
fn mask_in_arithmetic(fd: &Funcdata, out: VarnodeId, sel: &Select) -> bool {
    let m = mask(sel.size);
    if !matches!([sel.on_true, sel.on_false], [0, x] | [x, 0] if x == m) {
        return false;
    }
    let Some(v) = fd.vbank().get(out) else { return false };
    v.descend_iter().any(|op| {
        fd.obank().get(op).is_some_and(|o| {
            use OpCode::*;
            matches!(
                o.code(),
                CPUI_INT_ADD
                    | CPUI_INT_SUB
                    | CPUI_INT_MULT
                    | CPUI_INT_AND
                    | CPUI_INT_OR
                    | CPUI_INT_XOR
                    | CPUI_INT_LEFT
                    | CPUI_INT_RIGHT
                    | CPUI_INT_SRIGHT
                    | CPUI_INT_CARRY
                    | CPUI_INT_SCARRY
                    | CPUI_INT_SBORROW
                    | CPUI_PIECE
            )
        })
    })
}

#[cfg(test)]
#[path = "kuna_selectarith/tests.rs"]
mod tests;
