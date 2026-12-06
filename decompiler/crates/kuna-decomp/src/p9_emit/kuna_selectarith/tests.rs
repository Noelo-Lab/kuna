//! Unit tests for `kuna_selectarith.rs`.

use std::rc::Rc;

use kuna_num::float::FloatFormat;
use kuna_num::opbehavior::{register_instructions, FloatFormatProvider, OpBehavior};
use kuna_num::opcodes::OpCode;

use super::{arm_signs, values, SelectArith, Term};

struct NoFloats;
impl FloatFormatProvider for NoFloats {
    fn get_float_format(&self, _size: i32) -> Option<&FloatFormat> {
        None
    }
}

fn table() -> Vec<Option<Rc<dyn OpBehavior>>> {
    let provider: Rc<dyn FloatFormatProvider> = Rc::new(NoFloats);
    let mut v = Vec::new();
    register_instructions(&mut v, &provider);
    v
}

fn op(opc: OpCode, size: i32, in_size: i32, args: Vec<Term>) -> Term {
    Term::Op { opc, size, in_size, args }
}

fn zext(size: i32) -> Term {
    op(OpCode::CPUI_INT_ZEXT, size, 1, vec![Term::Bool])
}

fn two(t: &Term) -> Option<[u64; 2]> {
    let table = table();
    let behavior = |opc: OpCode| table.get(opc as usize).cloned().flatten();
    values(&behavior, t)
}

#[test]
fn negated_and_mask() {
    let t = op(
        OpCode::CPUI_INT_AND,
        4,
        4,
        vec![op(OpCode::CPUI_INT_2COMP, 4, 4, vec![zext(4)]), Term::Const(0xffff_fff6)],
    );
    assert_eq!(two(&t), Some([0xffff_fff6, 0]));
}

#[test]
fn constant_minus_boolean() {
    let t = op(OpCode::CPUI_INT_SUB, 4, 4, vec![Term::Const(5), zext(4)]);
    assert_eq!(two(&t), Some([4, 5]));
}

#[test]
fn boolean_read_twice() {
    let t = op(
        OpCode::CPUI_INT_ADD,
        4,
        4,
        vec![op(OpCode::CPUI_INT_ADD, 4, 4, vec![zext(4), Term::Const(0xffff_ffff)]), zext(4)],
    );
    assert_eq!(two(&t), Some([1, 0xffff_ffff]));
}

#[test]
fn borrow_mask_at_eight_bytes() {
    let t = op(
        OpCode::CPUI_INT_ADD,
        8,
        8,
        vec![
            op(OpCode::CPUI_INT_AND, 8, 8, vec![op(OpCode::CPUI_INT_2COMP, 8, 8, vec![zext(8)]), Term::Const(0xffff_ffff_ffff_fff8)]),
            Term::Const(0x18),
        ],
    );
    assert_eq!(two(&t), Some([0x10, 0x18]));
}

#[test]
fn truncation_and_arithmetic_shift_use_their_widths() {
    let t = op(
        OpCode::CPUI_INT_SRIGHT,
        2,
        2,
        vec![op(OpCode::CPUI_SUBPIECE, 2, 4, vec![op(OpCode::CPUI_INT_2COMP, 4, 4, vec![zext(4)]), Term::Const(0)]), Term::Const(4)],
    );
    assert_eq!(two(&t), Some([0xffff, 0]));
}

#[test]
fn zero_one_pair_is_the_boolean_itself() {
    let t = op(OpCode::CPUI_INT_XOR, 4, 4, vec![zext(4), Term::Const(1)]);
    assert_eq!(two(&t), None);
    let t = op(OpCode::CPUI_INT_AND, 4, 4, vec![zext(4), Term::Const(1)]);
    assert_eq!(two(&t), None);
}

#[test]
fn constant_result_is_not_a_select() {
    let t = op(OpCode::CPUI_INT_AND, 4, 4, vec![zext(4), Term::Const(2)]);
    assert_eq!(two(&t), None);
}

#[test]
fn signed_destination_prints_negative_values() {
    assert_eq!(arm_signs([0xffff_fff6, 0], 4, true), [true, false]);
    // `-0x80000000` is an `unsigned int` 0x80000000; at 4 bytes that is the value.
    assert_eq!(arm_signs([0x8000_0000, 1], 4, true), [true, false]);
    // At 8 bytes it is not.
    assert_eq!(arm_signs([0xffff_ffff_8000_0000, 1], 8, true), [false, false]);
}

#[test]
fn unsigned_destination_prints_only_small_negatives_signed() {
    assert_eq!(arm_signs([0xffff_fff6, 0], 4, false), [true, false]);
    assert_eq!(arm_signs([0xffff_0000, 0], 4, false), [false, false]);
    assert_eq!(arm_signs([0xffff_ff01, 0], 4, false), [true, false]);
    assert_eq!(arm_signs([0xffff_ff00, 0], 4, false), [false, false]);
    assert_eq!(arm_signs([0xffff_ffff_ffff_fff8, 0x18], 8, false), [true, false]);
}

#[test]
fn eight_byte_negative_beside_an_unsigned_int_literal_prints_unsigned() {
    // `c ? -1 : 0x80000000` is an `unsigned int`: -1 would come back as 0xffffffff.
    assert_eq!(arm_signs([u64::MAX, 0x8000_0000], 8, true), [false, false]);
    // A 4-byte destination keeps the low 32 bits either way.
    assert_eq!(arm_signs([0xffff_ffff, 0x7fff_0000], 4, true), [true, false]);
}

#[test]
fn eight_byte_negative_beyond_int_prints_long() {
    assert_eq!(arm_signs([0xffff_ffff_0000_0000, 0], 8, true), [true, false]);
}

#[test]
fn parse_values() {
    assert_eq!(SelectArith::parse("keep").unwrap().0, SelectArith::Keep);
    assert_eq!(SelectArith::parse("ternary").unwrap().0, SelectArith::Ternary);
    assert_eq!(SelectArith::parse("auto").unwrap().0, SelectArith::Auto);
    assert!(SelectArith::parse("sometimes").is_err());
}
