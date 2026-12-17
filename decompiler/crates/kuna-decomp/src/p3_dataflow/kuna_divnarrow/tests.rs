use super::*;
use crate::{context::ArchContext, context::TypeOp, dtype::type_metatype as Meta, dtype::Datatype};
use kuna_base::{
    address::Address,
    space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace},
};
use std::rc::Rc;

const UNSIGNED: [OpCode; 2] = [CPUI_INT_DIV, CPUI_INT_REM];
const SIGNED: [OpCode; 2] = [CPUI_INT_SDIV, CPUI_INT_SREM];
const VALUES: [u64; 9] = [
    0,
    1,
    7,
    0x7fff_ffff,
    0x8000_0000,
    0xffff_ffff,
    0x7fff_ffff_ffff_ffff,
    0x8000_0000_0000_0000,
    u64::MAX,
];

/// An x86-64 function, whose 16-byte `idiv` faults on an overflowing quotient.
fn fixture() -> (Funcdata, OpId) {
    function(|arch| arch.x64_float_lane = true)
}

fn function(configure: fn(&mut ArchContext)) -> (Funcdata, OpId) {
    let mut manager = AddrSpaceManager::new();
    manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let ram = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "ram",
        false,
        8,
        1,
        2,
        addrspace_flags::hasphysical,
        1,
        1,
    ));
    manager.insert_space(ram.clone()).unwrap();
    let mut arch = ArchContext::new(manager);
    configure(&mut arch);
    let mut fd = Funcdata::new(
        "div_narrow",
        "div_narrow",
        Rc::new(arch),
        Address::new(ram.clone(), 0x1000),
        0x10000000,
        0x40,
    )
    .unwrap();
    let root = fd.bblocks_ref().root.unwrap();
    let block = fd.bblocks_mut().new_block_basic(root);
    let anchor = fd.new_op(1, Address::new(ram, 0x1000));
    fd.op_set_opcode(anchor, TypeOp::new(CPUI_RETURN, 0, "RETURN"));
    fd.op_insert(anchor, block, None);
    (fd, anchor)
}

fn free(fd: &mut Funcdata, width: i32, offset: u64) -> VarnodeId {
    let ram = fd.get_arch().manage().get_space_by_name("ram").unwrap().clone();
    let ct = Rc::new(Datatype::new(width, Meta::TYPE_UNKNOWN));
    fd.vbank_mut().create(width, Address::new(ram, offset), ct)
}

fn input(fd: &mut Funcdata, width: i32, offset: u64) -> VarnodeId {
    let vn = free(fd, width, offset);
    fd.vbank_mut().set_input(vn, &mut |_, _, _| Ok(())).unwrap()
}

fn mask(width: i32) -> u128 {
    u128::MAX >> ((16 - width) * 8)
}

fn signed(value: u128, width: i32) -> i128 {
    let unused = (16 - width) * 8;
    ((value << unused) as i128) >> unused
}

/// Evaluate `vn` as a bitvector; `values` holds the inputs.
fn evaluate(fd: &Funcdata, vn: VarnodeId, values: &[(VarnodeId, u64)]) -> u128 {
    let node = fd.vbank().get(vn).unwrap();
    let value = if node.is_constant() {
        node.get_offset() as u128
    } else if let Some((_, value)) = values.iter().find(|(id, _)| *id == vn) {
        *value as u128
    } else {
        let op = fd.obank().get(node.get_def().unwrap()).unwrap();
        let first = op.get_in(0).unwrap();
        let width = size(fd, first);
        let a = evaluate(fd, first, values);
        let b = op.get_in(1).map_or(0, |v| evaluate(fd, v, values));
        match op.code() {
            CPUI_COPY | CPUI_INT_ZEXT => a,
            CPUI_INT_SEXT => signed(a, width) as u128,
            CPUI_PIECE => (a << (8 * size(fd, op.get_in(1).unwrap()))) | b,
            CPUI_SUBPIECE => a >> (b * 8),
            CPUI_INT_LEFT => a << b,
            CPUI_INT_SRIGHT => (signed(a, width) >> b) as u128,
            CPUI_INT_OR => a | b,
            CPUI_INT_DIV => a / b,
            CPUI_INT_REM => a % b,
            CPUI_INT_SDIV => signed(a, width).wrapping_div(signed(b, width)) as u128,
            CPUI_INT_SREM => signed(a, width).wrapping_rem(signed(b, width)) as u128,
            code => panic!("unexpected {code:?}"),
        }
    };
    value & mask(node.get_size())
}

/// Build one operand of `2 * half` bytes; the input it reads, if any, comes with it.
type Shape = fn(&mut Funcdata, OpId, i32, u64) -> (VarnodeId, Option<VarnodeId>);

fn zext(fd: &mut Funcdata, at: OpId, half: i32, offset: u64) -> (VarnodeId, Option<VarnodeId>) {
    let x = input(fd, half, offset);
    (insert_before(fd, at, CPUI_INT_ZEXT, half * 2, &[x]), Some(x))
}

fn zext_narrow(fd: &mut Funcdata, at: OpId, half: i32, offset: u64) -> (VarnodeId, Option<VarnodeId>) {
    let x = input(fd, half / 2, offset);
    (insert_before(fd, at, CPUI_INT_ZEXT, half * 2, &[x]), Some(x))
}

/// `(0 << half) | value`, which constant folding leaves assembled.
fn cleared_high(fd: &mut Funcdata, at: OpId, half: i32, _: u64) -> (VarnodeId, Option<VarnodeId>) {
    let zero = fd.new_constant(half, 0);
    let zero = insert_before(fd, at, CPUI_INT_ZEXT, half * 2, &[zero]);
    let amount = fd.new_constant(4, (half * 8) as u64);
    let high = insert_before(fd, at, CPUI_INT_LEFT, half * 2, &[zero, amount]);
    let ones = fd.new_constant(half, calc_mask(half));
    let low = insert_before(fd, at, CPUI_INT_ZEXT, half * 2, &[ones]);
    (insert_before(fd, at, CPUI_INT_OR, half * 2, &[high, low]), None)
}

/// `mov eax,100; cqo`: RDX is the high half of the extension of RAX.
fn cqo_constant(fd: &mut Funcdata, at: OpId, half: i32, _: u64) -> (VarnodeId, Option<VarnodeId>) {
    let low = fd.new_constant(half, calc_mask(half) - 99);
    let wide = insert_before(fd, at, CPUI_INT_SEXT, half * 2, &[low]);
    let offset = fd.new_constant(4, half as u64);
    let high = insert_before(fd, at, CPUI_SUBPIECE, half, &[wide, offset]);
    let high = insert_before(fd, at, CPUI_INT_ZEXT, half * 2, &[high]);
    let amount = fd.new_constant(4, half as u64 * 8);
    let high = insert_before(fd, at, CPUI_INT_LEFT, half * 2, &[high, amount]);
    let low = insert_before(fd, at, CPUI_INT_ZEXT, half * 2, &[low]);
    (insert_before(fd, at, CPUI_INT_OR, half * 2, &[high, low]), None)
}

fn zero_piece(fd: &mut Funcdata, at: OpId, half: i32, _: u64) -> (VarnodeId, Option<VarnodeId>) {
    let low = fd.new_constant(half, 1 << (half * 8 - 1));
    let zero = fd.new_constant(half, 0);
    (insert_before(fd, at, CPUI_PIECE, half * 2, &[zero, low]), None)
}

fn extended_constant(fd: &mut Funcdata, at: OpId, half: i32, _: u64) -> (VarnodeId, Option<VarnodeId>) {
    let ones = fd.new_constant(half, calc_mask(half));
    (insert_before(fd, at, CPUI_INT_ZEXT, half * 2, &[ones]), None)
}

fn small_constant(fd: &mut Funcdata, _: OpId, half: i32, _: u64) -> (VarnodeId, Option<VarnodeId>) {
    (fd.new_constant(half * 2, 10), None)
}

fn sext(fd: &mut Funcdata, at: OpId, half: i32, offset: u64) -> (VarnodeId, Option<VarnodeId>) {
    let x = input(fd, half, offset);
    (insert_before(fd, at, CPUI_INT_SEXT, half * 2, &[x]), Some(x))
}

fn sext_narrow(fd: &mut Funcdata, at: OpId, half: i32, offset: u64) -> (VarnodeId, Option<VarnodeId>) {
    let x = input(fd, half / 2, offset);
    (insert_before(fd, at, CPUI_INT_SEXT, half * 2, &[x]), Some(x))
}

fn negative_constant(fd: &mut Funcdata, at: OpId, half: i32, _: u64) -> (VarnodeId, Option<VarnodeId>) {
    let value = fd.new_constant(half, calc_mask(half) - 2);
    (insert_before(fd, at, CPUI_INT_SEXT, half * 2, &[value]), None)
}

/// Build `a code b` at `2 * half` bytes, read whole or through its low half,
/// and check every value pair across the rule. Returns whether it fired.
fn divide(code: OpCode, half: i32, a: Shape, b: Shape, whole: bool) -> bool {
    let (mut fd, anchor) = fixture();
    let (a, a_in) = a(&mut fd, anchor, half, 0x200);
    let (b, b_in) = b(&mut fd, anchor, half, 0x300);
    let wide = insert_before(&mut fd, anchor, code, half * 2, &[a, b]);
    let results = if whole {
        vec![insert_before(&mut fd, anchor, CPUI_COPY, half * 2, &[wide])]
    } else {
        // Two reads, so the truncation cannot move through the division.
        let mut read = |width| {
            let zero = fd.new_constant(4, 0);
            insert_before(&mut fd, anchor, CPUI_SUBPIECE, width, &[wide, zero])
        };
        vec![read(half), read(half / 2)]
    };
    let mut cases = Vec::new();
    for x in VALUES {
        for y in VALUES {
            let mut values = Vec::new();
            values.extend(a_in.map(|vn| (vn, x & calc_mask(size(&fd, vn)))));
            values.extend(b_in.map(|vn| (vn, y & calc_mask(size(&fd, vn)))));
            if evaluate(&fd, b, &values) != 0 {
                let expected: Vec<u128> = results.iter().map(|&r| evaluate(&fd, r, &values)).collect();
                cases.push((values, expected));
            }
        }
    }
    let op = fd.vbank().get(wide).unwrap().get_def().unwrap();
    let fired = RuleDivNarrow::new("analysis").apply_op(op, &mut fd) == 1;
    for (values, expected) in cases {
        for (&result, expected) in results.iter().zip(expected) {
            assert_eq!(evaluate(&fd, result, &values), expected, "{code:?} half={half} {values:x?}");
        }
    }
    if fired {
        let extension = fd.obank().get(op).unwrap();
        assert!(matches!(extension.code(), CPUI_INT_ZEXT | CPUI_INT_SEXT));
        assert_eq!(size(&fd, extension.get_in(0).unwrap()), half);
    }
    fired
}

#[test]
fn zero_extended_operands_divide_at_half_the_width() {
    let shapes: [Shape; 6] = [zext, zext_narrow, cleared_high, zero_piece, extended_constant, small_constant];
    for code in UNSIGNED {
        for half in [4, 8] {
            for (i, a) in shapes.into_iter().enumerate() {
                for (j, b) in shapes.into_iter().enumerate() {
                    // Constant folding has a division of two 8-byte constants.
                    let expected = half == 8 || i < 2 || j < 2;
                    assert_eq!(divide(code, half, a, b, true), expected, "{code:?} {half} {i} {j}");
                    assert_eq!(divide(code, half, a, b, false), expected, "{code:?} {half} {i} {j}");
                }
            }
        }
    }
}

#[test]
fn sign_extended_operands_divide_at_half_the_width_when_the_low_half_is_read() {
    let shapes: [Shape; 6] = [sext, sext_narrow, zext_narrow, negative_constant, small_constant, cqo_constant];
    for code in SIGNED {
        for half in [4, 8] {
            for (i, a) in shapes.into_iter().enumerate() {
                for (j, b) in shapes.into_iter().enumerate() {
                    // An 8-byte division of x86-64 did not fault on INT_MIN / -1,
                    // and constant folding has two constants.
                    let overflows = i == 0 && j < 2;
                    let expected = half == 8 || ((i < 3 || j < 3) && !overflows);
                    assert_eq!(divide(code, half, a, b, false), expected, "{code:?} {half} {i} {j}");
                }
            }
        }
    }
}

/// The most negative value divided by -1 fits the wide division only.
#[test]
fn a_signed_quotient_read_whole_keeps_its_width_unless_it_cannot_overflow() {
    for code in SIGNED {
        for half in [4, 8] {
            assert!(!divide(code, half, sext, sext, true));
            assert!(!divide(code, half, sext, sext_narrow, true));
            assert!(divide(code, half, sext, small_constant, true));
            assert!(divide(code, half, sext, negative_constant, true));
            assert!(divide(code, half, sext, zext_narrow, true));
            assert!(divide(code, half, small_constant, sext, true));
            assert!(divide(code, half, sext_narrow, sext, true));
        }
    }
}

/// Only x86's double width `idiv` says that INT_MIN / -1 does not happen. A
/// 64-bit MIPS or PowerPC with 32-bit addresses divides 8 bytes in one register.
#[test]
fn a_division_that_does_not_fault_keeps_the_overflowing_quotient() {
    let targets: [(fn(&mut ArchContext), [bool; 2]); 3] = [
        (|_| {}, [false, false]),
        (|arch| arch.x86_32_slots = true, [true, false]),
        (|arch| arch.x64_float_lane = true, [false, true]),
    ];
    for (configure, narrows) in targets {
        for code in SIGNED {
            for (half, narrows) in [4, 8].into_iter().zip(narrows) {
                let (mut fd, anchor) = function(configure);
                let (a, _) = sext(&mut fd, anchor, half, 0x200);
                let (b, _) = sext(&mut fd, anchor, half, 0x300);
                let wide = insert_before(&mut fd, anchor, code, half * 2, &[a, b]);
                low_reads(&mut fd, anchor, wide, half);
                let op = fd.vbank().get(wide).unwrap().get_def().unwrap();
                let fired = RuleDivNarrow::new("analysis").apply_op(op, &mut fd) == 1;
                assert_eq!(fired, narrows, "{code:?} half={half}");
            }
        }
    }
}

/// Apply the rule to `a code b` with the given readers and check it declines.
fn refused(code: OpCode, half: i32, a: Shape, b: Shape, read: fn(&mut Funcdata, OpId, VarnodeId, i32)) {
    let (mut fd, anchor) = fixture();
    let (a, _) = a(&mut fd, anchor, half, 0x200);
    let (b, _) = b(&mut fd, anchor, half, 0x300);
    let wide = insert_before(&mut fd, anchor, code, half * 2, &[a, b]);
    read(&mut fd, anchor, wide, half);
    let op = fd.vbank().get(wide).unwrap().get_def().unwrap();
    assert_eq!(RuleDivNarrow::new("analysis").apply_op(op, &mut fd), 0, "{code:?} half={half}");
    assert_eq!(fd.obank().get(op).unwrap().get_in(0), Some(a));
}

fn low_reads(fd: &mut Funcdata, at: OpId, wide: VarnodeId, half: i32) {
    for width in [half, half / 2] {
        let zero = fd.new_constant(4, 0);
        insert_before(fd, at, CPUI_SUBPIECE, width, &[wide, zero]);
    }
}

#[test]
fn operands_that_need_the_full_width_keep_it() {
    let real_high: Shape = |fd, at, half, offset| {
        let high = input(fd, half, offset + 0x40);
        let low = input(fd, half, offset);
        (insert_before(fd, at, CPUI_PIECE, half * 2, &[high, low]), None)
    };
    let unheritaged: Shape = |fd, at, half, offset| {
        let x = free(fd, half, offset);
        (insert_before(fd, at, CPUI_INT_ZEXT, half * 2, &[x]), None)
    };
    for half in [4, 8] {
        for code in UNSIGNED {
            refused(code, half, real_high, zext, low_reads);
            refused(code, half, zext, real_high, low_reads);
            refused(code, half, sext, zext, low_reads);
            refused(code, half, zext, negative_constant, low_reads);
            refused(code, half, unheritaged, zext, low_reads);
        }
        for code in SIGNED {
            refused(code, half, real_high, sext, low_reads);
            refused(code, half, zext, sext, low_reads);
            refused(code, half, sext, extended_constant, low_reads);
        }
    }
    // `INT_MIN / d`: C reads the literal of `INT_MIN` as unsigned.
    let lowest: Shape = |fd, at, half, _| {
        let value = fd.new_constant(half, 1 << (half * 8 - 1));
        (insert_before(fd, at, CPUI_INT_SEXT, half * 2, &[value]), None)
    };
    for half in [4, 8] {
        for code in SIGNED {
            refused(code, half, lowest, sext, low_reads);
            refused(code, half, lowest, zext_narrow, low_reads);
            refused(code, half, sext, lowest, low_reads);
        }
    }
    // `-0xfffffffd / d`: C negates an `unsigned int`, which gives 3.
    fn negative<const MAGNITUDE: i64>(fd: &mut Funcdata, at: OpId, half: i32, _: u64) -> (VarnodeId, Option<VarnodeId>) {
        let value = fd.new_constant(half, -MAGNITUDE as u64);
        (insert_before(fd, at, CPUI_INT_SEXT, half * 2, &[value]), None)
    }
    for code in SIGNED {
        for shape in [negative::<0x8000_0000>, negative::<0xffff_fffd>, negative::<0xffff_ffff>] {
            refused(code, 8, shape, sext, low_reads);
            refused(code, 8, sext, shape, low_reads);
        }
        for shape in [negative::<0x7fff_ffff>, negative::<0x1_0000_0000>] {
            assert!(divide(code, 8, shape, sext, false));
            assert!(divide(code, 8, sext, shape, false));
        }
    }
    // A 16-byte constant with bit 63 set does not state its high half.
    let ambiguous: Shape = |fd, _, half, _| (fd.new_constant(half * 2, u64::MAX), None);
    refused(CPUI_INT_DIV, 8, ambiguous, zext, low_reads);
    refused(CPUI_INT_SDIV, 8, sext, ambiguous, low_reads);
}

/// One truncation of a division of two extensions belongs to `RuleSubCommute`.
#[test]
fn shapes_other_rules_fold_are_left_to_them() {
    fn low_read(fd: &mut Funcdata, at: OpId, wide: VarnodeId, half: i32) {
        let zero = fd.new_constant(4, 0);
        insert_before(fd, at, CPUI_SUBPIECE, half, &[wide, zero]);
    }
    for half in [4, 8] {
        for code in UNSIGNED {
            refused(code, half, zext, zext, low_read);
            refused(code, half, zext_narrow, zext, low_read);
            refused(code, half, zext, small_constant, low_read);
            refused(code, half, zext, extended_constant, low_read);
        }
        for code in SIGNED {
            refused(code, half, sext, sext, low_read);
            refused(code, half, sext, small_constant, low_read);
        }
    }
}

/// Arithmetic on the whole result may still fold with the division: `x / 7 * 7`
/// before and after its product is recognized, and a long division step.
#[test]
fn a_result_that_continues_at_the_full_width_keeps_it() {
    fn by<const CODE: i32, const VALUE: u64>(fd: &mut Funcdata, at: OpId, wide: VarnodeId, half: i32) {
        let value = if VALUE == HALF_BITS { (half * 8) as u64 } else { VALUE };
        let value = fd.new_constant(half * 2, value);
        let code = [CPUI_INT_MULT, CPUI_INT_LEFT, CPUI_INT_ADD, CPUI_INT_SUB][CODE as usize];
        insert_before(fd, at, code, half * 2, &[wide, value]);
    }
    const HALF_BITS: u64 = u64::MAX;
    fn times_register(fd: &mut Funcdata, at: OpId, wide: VarnodeId, half: i32) {
        let factor = input(fd, half * 2, 0x400);
        insert_before(fd, at, CPUI_INT_MULT, half * 2, &[factor, wide]);
    }
    fn negated(fd: &mut Funcdata, at: OpId, wide: VarnodeId, half: i32) {
        insert_before(fd, at, CPUI_INT_2COMP, half * 2, &[wide]);
    }
    fn copied(fd: &mut Funcdata, at: OpId, wide: VarnodeId, half: i32) {
        let copy = insert_before(fd, at, CPUI_COPY, half * 2, &[wide]);
        by::<1, 3>(fd, at, copy, half);
    }
    let readers: [fn(&mut Funcdata, OpId, VarnodeId, i32); 8] =
        [by::<0, 10>, by::<1, 3>, by::<1, HALF_BITS>, by::<2, 1>, by::<3, 1>, times_register, negated, copied];
    for half in [4, 8] {
        for read in readers {
            for code in UNSIGNED {
                refused(code, half, zext, small_constant, read);
                refused(code, half, zext, zext, read);
            }
            for code in SIGNED {
                refused(code, half, sext, small_constant, read);
            }
        }
    }
}

/// `100 % d << 0x20 | low` heads the next dividend of a long division also when
/// the remainder is read as a register first.
#[test]
fn a_remainder_shifted_through_its_register_keeps_the_width() {
    fn step(fd: &mut Funcdata, at: OpId, wide: VarnodeId, half: i32) {
        let zero = fd.new_constant(4, 0);
        let edx = insert_before(fd, at, CPUI_SUBPIECE, half, &[wide, zero]);
        let clear = fd.new_constant(half, 0);
        let rdx = insert_before(fd, at, CPUI_PIECE, half * 2, &[clear, edx]);
        let register = insert_before(fd, at, CPUI_SUBPIECE, half, &[rdx, zero]);
        let extension = insert_before(fd, at, CPUI_INT_ZEXT, half * 2, &[register]);
        let amount = fd.new_constant(4, half as u64 * 8);
        insert_before(fd, at, CPUI_INT_LEFT, half * 2, &[extension, amount]);
        insert_before(fd, at, CPUI_COPY, half, &[register]);
    }
    refused(CPUI_INT_REM, 4, small_constant, zext, step);
    refused(CPUI_INT_SREM, 4, small_constant, sext, step);
}

/// `SUB164(ZEXT416(n) / ZEXT816(4),0)`: the constant keeps its extension, which
/// is wider than the read.
#[test]
fn a_read_narrower_than_an_extended_constant_still_narrows() {
    let (mut fd, anchor) = fixture();
    let n = input(&mut fd, 4, 0x200);
    let a = insert_before(&mut fd, anchor, CPUI_INT_ZEXT, 16, &[n]);
    let four = fd.new_constant(8, 4);
    let b = insert_before(&mut fd, anchor, CPUI_INT_ZEXT, 16, &[four]);
    let wide = insert_before(&mut fd, anchor, CPUI_INT_DIV, 16, &[a, b]);
    let zero = fd.new_constant(4, 0);
    let read = insert_before(&mut fd, anchor, CPUI_SUBPIECE, 4, &[wide, zero]);
    let op = fd.vbank().get(wide).unwrap().get_def().unwrap();
    assert_eq!(RuleDivNarrow::new("analysis").apply_op(op, &mut fd), 1);
    for value in [0, 3, 4, 0xffff_ffff] {
        assert_eq!(evaluate(&fd, read, &[(n, value)]), value as u128 / 4);
    }
}
