use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::int4;
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};

use super::*;
use crate::context::{ArchContext, BlockId, TypeOp};
use crate::op::pcodeop_flags;

fn fd() -> Funcdata {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    m.insert_space(Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "ram",
        false,
        8,
        1,
        2,
        addrspace_flags::hasphysical,
        1,
        1,
    )))
    .unwrap();
    let glb = Rc::new(ArchContext::new(m));
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    Funcdata::new("sm", "sm", glb, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap()
}

fn ram(fd: &Funcdata, at: u64) -> Address {
    Address::new(Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap()), at)
}

fn op(fd: &mut Funcdata, bl: BlockId, at: u64, opc: OpCode, ins: &[VarnodeId], size: int4) -> (OpId, VarnodeId) {
    let o = fd.new_op(ins.len() as int4, ram(fd, at));
    let flags = match opc {
        OpCode::CPUI_CBRANCH => pcodeop_flags::branch,
        OpCode::CPUI_MULTIEQUAL => pcodeop_flags::marker,
        _ => 0,
    };
    fd.obank_mut().change_opcode(o, TypeOp::new(opc, flags, format!("{opc:?}")));
    for (i, &v) in ins.iter().enumerate() {
        fd.op_set_input(o, v, i as int4).unwrap();
    }
    let out = fd.new_unique_out(size, o).unwrap();
    fd.op_insert(o, bl, None);
    (o, out)
}

/// How the branch tests the sign, and the masks of the two arms.
#[derive(Clone, Copy)]
struct Shape {
    size: int4,
    /// Test `-x` (gcc's `rsbs`) rather than `x`.
    test_neg: bool,
    cond: OpCode,
    /// The tested value is the comparison's first operand.
    subject_first: bool,
    /// The comparison's constant.
    k: u64,
    flip: bool,
    /// The negate arm is reached over the branch's true edge.
    neg_on_true_edge: bool,
    diamond: bool,
    and_mask: u64,
    neg_mask: u64,
    /// Negate with `* -1` rather than INT_2COMP.
    mult: bool,
    /// The masks read the low `w` bytes of `x` and `-x`.
    narrow: Option<int4>,
}

/// gcc's `x % 128`: `t = -x; c = 0 <= t (as !(t < 0)); r = x & 0x7f; if (c) r = -(t & 0x7f)`.
const MOD128: Shape = Shape {
    size: 4,
    test_neg: true,
    cond: OpCode::CPUI_INT_SLESSEQUAL,
    subject_first: false,
    k: 0,
    flip: false,
    neg_on_true_edge: true,
    diamond: false,
    and_mask: 0x7f,
    neg_mask: 0x7f,
    mult: false,
    narrow: None,
};

struct Built {
    fd: Funcdata,
    phi: OpId,
    x: VarnodeId,
}

fn negate(fd: &mut Funcdata, bl: BlockId, at: u64, a: VarnodeId, s: &Shape, size: int4) -> VarnodeId {
    if s.mult {
        let k = fd.new_constant(size, calc_mask(size));
        op(fd, bl, at, OpCode::CPUI_INT_MULT, &[a, k], size).1
    } else {
        op(fd, bl, at, OpCode::CPUI_INT_2COMP, &[a], size).1
    }
}

/// The low `w` bytes of `a` when the shape is narrow.
fn low(fd: &mut Funcdata, bl: BlockId, at: u64, a: VarnodeId, s: &Shape) -> VarnodeId {
    match s.narrow {
        Some(w) => {
            let zero = fd.new_constant(4, 0);
            op(fd, bl, at, OpCode::CPUI_SUBPIECE, &[a, zero], w).1
        }
        None => a,
    }
}

/// `B: t = -x; r = x & m; c = <sign test>; CBRANCH c` with `-(t & m)` reaching
/// the join `J: MULTIEQUAL` through `N` and `r` directly (or through `D`).
fn build(s: &Shape) -> Built {
    let mut fd = fd();
    let root = fd.bblocks_root_pub();
    let [b, n, d, j] = [(); 4].map(|_| fd.bblocks_mut().new_block_basic(root));
    let and_side = if s.diamond { d } else { j };
    let (false_to, true_to) = if s.neg_on_true_edge { (and_side, n) } else { (n, and_side) };
    fd.bblocks_mut().add_edge(b, false_to);
    fd.bblocks_mut().add_edge(b, true_to);
    fd.bblocks_mut().add_edge(n, j);
    if s.diamond {
        fd.bblocks_mut().add_edge(d, j);
    }
    fd.bblocks_mut().set_start_block(root, b);
    let xv = fd.new_varnode(s.size, &ram(&fd, 0x100), None);
    let x = fd.set_input_varnode(xv).unwrap();
    let w = s.narrow.unwrap_or(s.size);
    let t = negate(&mut fd, b, 0x1000, x, s, s.size);
    let m = fd.new_constant(w, s.and_mask);
    let xl = low(&mut fd, b, 0x1001, x, s);
    let (_, r) = op(&mut fd, b, 0x1002, OpCode::CPUI_INT_AND, &[xl, m], w);
    let subject = if s.test_neg { t } else { x };
    let k = fd.new_constant(s.size, s.k & calc_mask(s.size));
    let ins = if s.subject_first { [subject, k] } else { [k, subject] };
    let (_, c) = op(&mut fd, b, 0x1004, s.cond, &ins, 1);
    let target = fd.new_constant(8, 0x1100);
    let (cb, _) = op(&mut fd, b, 0x1008, OpCode::CPUI_CBRANCH, &[target, c], 1);
    if s.flip {
        fd.op_flip_condition(cb);
    }
    let m = fd.new_constant(w, s.neg_mask);
    let tl = low(&mut fd, n, 0x1009, t, s);
    let (_, tm) = op(&mut fd, n, 0x100a, OpCode::CPUI_INT_AND, &[tl, m], w);
    let neg = negate(&mut fd, n, 0x100c, tm, s, w);
    let slot_n = fd.bblocks_ref().block(j).get_in_index(n);
    let mut ins = [r, r];
    ins[slot_n as usize] = neg;
    let (phi, _) = op(&mut fd, j, 0x1100, OpCode::CPUI_MULTIEQUAL, &ins, w);
    Built { fd, phi, x }
}

/// Whether the rule turns the join into `INT_SREM(x, divisor)`.
fn rem(s: &Shape, divisor: u64) -> bool {
    let mut b = build(s);
    if !recover(b.phi, &mut b.fd) {
        assert_eq!(b.fd.obank().get(b.phi).unwrap().code(), OpCode::CPUI_MULTIEQUAL);
        return false;
    }
    let mut o = b.fd.obank().get(b.phi).unwrap();
    if s.narrow.is_some() {
        assert_eq!(o.code(), OpCode::CPUI_SUBPIECE);
        assert_eq!(constant(&b.fd, o.get_in(1).unwrap()), Some(0));
        let rem = b.fd.vbank().get(o.get_in(0).unwrap()).unwrap().get_def().unwrap();
        assert_eq!(b.fd.bb_op_head(b.fd.obank().get(rem).unwrap().get_parent().unwrap()), Some(rem));
        o = b.fd.obank().get(rem).unwrap();
    }
    assert_eq!(o.code(), OpCode::CPUI_INT_SREM);
    assert_eq!(o.get_in(0), Some(b.x));
    assert_eq!(constant(&b.fd, o.get_in(1).unwrap()), Some(divisor));
    true
}

#[test]
fn a_conditional_negate_of_the_masked_negation_is_a_remainder() {
    assert!(rem(&MOD128, 0x80));
    assert!(rem(&Shape { mult: true, ..MOD128 }, 0x80));
    assert!(rem(&Shape { diamond: true, ..MOD128 }, 0x80));
    assert!(rem(&Shape { and_mask: 1, neg_mask: 1, ..MOD128 }, 2));
    assert!(rem(&Shape { size: 8, and_mask: 0xffff, neg_mask: 0xffff, ..MOD128 }, 0x10000));
    assert!(rem(&Shape { size: 2, and_mask: 0x3fff, neg_mask: 0x3fff, ..MOD128 }, 0x4000));
    assert!(rem(&Shape { size: 1, and_mask: 7, neg_mask: 7, ..MOD128 }, 8));
}

#[test]
fn masks_of_the_low_bytes_are_the_low_bytes_of_the_remainder() {
    assert!(rem(&Shape { narrow: Some(1), and_mask: 3, neg_mask: 3, ..MOD128 }, 4));
    assert!(rem(&Shape { narrow: Some(2), and_mask: 0x1f, neg_mask: 0x1f, ..MOD128 }, 0x20));
    assert!(!rem(&Shape { narrow: Some(1), and_mask: 0xff, neg_mask: 0xff, ..MOD128 }, 0x100));
    assert!(!rem(&Shape { narrow: Some(1), and_mask: 3, neg_mask: 7, ..MOD128 }, 4));
}

#[test]
fn every_sign_test_of_x_or_its_negation_picks_the_arms() {
    // -x < 0 / -x <= 0 / -x <= -1 take the `&` arm when true.
    for (cond, first, k) in
        [(OpCode::CPUI_INT_SLESS, true, 0), (OpCode::CPUI_INT_SLESSEQUAL, true, 0), (OpCode::CPUI_INT_SLESSEQUAL, true, u64::MAX)]
    {
        let s = Shape { cond, subject_first: first, k, ..MOD128 };
        assert!(rem(&Shape { neg_on_true_edge: false, ..s }, 0x80));
        assert!(rem(&Shape { flip: true, ..s }, 0x80));
        assert!(!rem(&s, 0x80));
    }
    // -x > 0 / -x >= 0 / 1 <= -x take the negate arm when true.
    for (cond, k) in [(OpCode::CPUI_INT_SLESS, 0), (OpCode::CPUI_INT_SLESS, u64::MAX), (OpCode::CPUI_INT_SLESSEQUAL, 1)] {
        let s = Shape { cond, subject_first: false, k, ..MOD128 };
        assert!(rem(&s, 0x80));
        assert!(!rem(&Shape { flip: true, ..s }, 0x80));
    }
    // A test of x itself: x < 0 takes the negate arm.
    let s = Shape { test_neg: false, cond: OpCode::CPUI_INT_SLESS, subject_first: true, k: 0, ..MOD128 };
    assert!(rem(&s, 0x80));
    assert!(rem(&Shape { cond: OpCode::CPUI_INT_SLESS, subject_first: true, k: 1, ..s }, 0x80));
    assert!(!rem(&Shape { neg_on_true_edge: false, ..s }, 0x80));
}

#[test]
fn the_wrong_arm_or_a_test_off_the_sign_is_not_a_remainder() {
    assert!(!rem(&Shape { neg_on_true_edge: false, ..MOD128 }, 0x80));
    assert!(!rem(&Shape { flip: true, ..MOD128 }, 0x80));
    assert!(!rem(&Shape { k: 2, ..MOD128 }, 0x80));
    assert!(!rem(&Shape { cond: OpCode::CPUI_INT_LESSEQUAL, ..MOD128 }, 0x80));
    assert!(!rem(&Shape { cond: OpCode::CPUI_INT_SLESS, subject_first: true, k: u64::MAX, ..MOD128 }, 0x80));
}

#[test]
fn both_masks_must_be_one_power_of_two_less_one() {
    assert!(!rem(&Shape { neg_mask: 0x3f, ..MOD128 }, 0x80));
    assert!(!rem(&Shape { and_mask: 0x7e, neg_mask: 0x7e, ..MOD128 }, 0x80));
    assert!(!rem(&Shape { and_mask: 0x7fff_ffff, neg_mask: 0x7fff_ffff, ..MOD128 }, 0x8000_0000));
    assert!(rem(&Shape { and_mask: 0x3fff_ffff, neg_mask: 0x3fff_ffff, ..MOD128 }, 0x4000_0000));
}

/// The arithmetic the rule relies on, at 8 bits over every value.
#[test]
fn the_two_arms_compute_the_truncating_remainder() {
    for n in 1..=6u32 {
        let m = (1i8 << n) - 1;
        for x in i8::MIN..=i8::MAX {
            let want = x.wrapping_rem(1i8 << n);
            if x >= 0 || x == i8::MIN {
                assert_eq!(x & m, want, "x={x} n={n}");
            }
            if x <= 0 {
                assert_eq!((x.wrapping_neg() & m).wrapping_neg(), want, "x={x} n={n}");
            }
        }
    }
}

#[test]
fn multicollapse_recovers_the_remainder() {
    use crate::action::Rule;
    let mut b = build(&MOD128);
    assert_eq!(crate::ruleaction_3::RuleMultiCollapse::default().apply_op(b.phi, &mut b.fd), 1);
    assert_eq!(b.fd.obank().get(b.phi).unwrap().code(), OpCode::CPUI_INT_SREM);
}
