//! Tests for re-rolling a constant-mask bit test: the evaluation of a bit-test
//! condition, and the case map read off a compare tree with one or two masks,
//! with and without a minimum offset.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};
use kuna_num::opcodes::OpCode;

use super::*;
use crate::context::{ArchContext, TypeOp};

fn build_fd() -> Funcdata {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    m.insert_space(Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1)))
        .unwrap();
    let glb = Rc::new(ArchContext::new(m));
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    Funcdata::new("func", "func", glb, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap()
}

fn ram(fd: &Funcdata, off: u64) -> Address {
    Address::new(Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap()), off)
}

fn new_block(fd: &mut Funcdata, off: u64) -> BlockId {
    let root = fd.bblocks_root_pub();
    let bl = fd.bblocks_mut().new_block_basic(root);
    let a = ram(fd, off);
    fd.set_basic_block_range(bl, &a, &a);
    bl
}

/// A `size`-byte selector loaded in a block of its own.
fn selector(fd: &mut Funcdata, size: int4) -> VarnodeId {
    let bl = new_block(fd, 0x0f00);
    let load = fd.new_op(2, ram(fd, 0x0f00));
    fd.op_set_opcode(load, TypeOp::new(OpCode::CPUI_LOAD, 0, "LOAD"));
    let spc = fd.new_constant(4, 0);
    let ptr = fd.new_constant(8, 0x5000);
    fd.op_set_input(load, spc, 0).unwrap();
    fd.op_set_input(load, ptr, 1).unwrap();
    let a = ram(fd, 0x4000);
    let v = fd.new_varnode_out(size, &a, load).unwrap();
    fd.op_insert_end(load, bl);
    v
}

/// An input: a varnode, or a constant of the given size.
enum In {
    V(VarnodeId),
    K(u64, int4),
}

/// `out = code(inputs)` appended to `bl`.
fn op(fd: &mut Funcdata, bl: BlockId, off: u64, code: OpCode, inputs: &[In], out_size: int4) -> VarnodeId {
    let o = fd.new_op(inputs.len() as int4, ram(fd, off));
    fd.op_set_opcode(o, TypeOp::new(code, 0, "op"));
    for (i, input) in inputs.iter().enumerate() {
        let v = match *input {
            In::V(v) => v,
            In::K(k, size) => fd.new_constant(size, k),
        };
        fd.op_set_input(o, v, i as int4).unwrap();
    }
    let out = fd.new_unique_out(out_size, o).unwrap();
    fd.op_insert_end(o, bl);
    out
}

/// End `bl` with `CBRANCH(cond)`; false edge to `on_false`, true edge to `on_true`.
fn branch(fd: &mut Funcdata, bl: BlockId, off: u64, cond: VarnodeId, on_false: BlockId, on_true: BlockId) {
    let cb = fd.new_op(2, ram(fd, off));
    fd.op_set_opcode(cb, TypeOp::new(OpCode::CPUI_CBRANCH, 0, "CBRANCH"));
    let dest = fd.new_constant(8, 0);
    fd.op_set_input(cb, dest, 0).unwrap();
    fd.op_set_input(cb, cond, 1).unwrap();
    fd.op_insert_end(cb, bl);
    fd.bblocks_mut().add_edge(bl, on_false);
    fd.bblocks_mut().add_edge(bl, on_true);
}

/// `((mask >> (SUB41(y) & 0x3f)) & 1) != 0` in `bl`, the gcc -O0 one-mask test.
fn shifted_mask_test(fd: &mut Funcdata, bl: BlockId, off: u64, y: VarnodeId, mask: u64) -> VarnodeId {
    let cl = op(fd, bl, off, OpCode::CPUI_SUBPIECE, &[In::V(y), In::K(0, 4)], 1);
    let amt = op(fd, bl, off, OpCode::CPUI_INT_AND, &[In::V(cl), In::K(0x3f, 1)], 1);
    let r = op(fd, bl, off + 1, OpCode::CPUI_INT_RIGHT, &[In::K(mask, 8), In::V(amt)], 8);
    let bit = op(fd, bl, off + 2, OpCode::CPUI_INT_AND, &[In::V(r), In::K(1, 8)], 8);
    op(fd, bl, off + 3, OpCode::CPUI_INT_NOTEQUAL, &[In::V(bit), In::K(0, 8)], 1)
}

fn starts(rec: &KunaLoweredSwitchRecord) -> Vec<(u64, u64)> {
    rec.case_vals.iter().zip(rec.case_targets.iter()).map(|(v, t)| (*v, t.get_offset())).collect()
}

#[test]
fn a_shifted_mask_test_is_evaluated_bit_by_bit() {
    let mut fd = build_fd();
    let x = selector(&mut fd, 4);
    let bl = new_block(&mut fd, 0x1000);
    let c = shifted_mask_test(&mut fd, bl, 0x1000, x, 0xc44);
    for v in 0..64u64 {
        assert_eq!(eval(&fd, c, x, v), Some((0xc44u64 >> v) & 1), "bit {v}");
    }
    assert_eq!(eval(&fd, c, x, 66), Some(1), "the amount is masked to 6 bits");
}

/// `B0: if (x u<= 0xb) -> B1 else D;  B1: if (0xc44 >> x & 1) -> A else D`
#[test]
fn one_mask_behind_a_range_check_lists_the_mask_bits() {
    for size in [1, 4] {
        let mut fd = build_fd();
        let x = selector(&mut fd, size);
        let b0 = new_block(&mut fd, 0x1000);
        let b1 = new_block(&mut fd, 0x1100);
        let a = new_block(&mut fd, 0x2000);
        let d = new_block(&mut fd, 0x3000);
        let c0 = op(&mut fd, b0, 0x1000, OpCode::CPUI_INT_LESSEQUAL, &[In::V(x), In::K(0xb, size)], 1);
        branch(&mut fd, b0, 0x1001, c0, d, b1);
        let c1 = shifted_mask_test(&mut fd, b1, 0x1100, x, 0xc44);
        branch(&mut fd, b1, 0x1104, c1, d, a);
        let (head, rec) = recover(&fd).expect("the bit test re-rolls");
        assert_eq!(head, b0);
        assert_eq!(starts(&rec), vec![(2, 0x2000), (6, 0x2000), (10, 0x2000), (11, 0x2000)], "size {size}");
        assert_eq!(rec.default_target.get_offset(), 0x3000);
        assert!(rec.bits && !rec.base_shape && rec.spine.is_empty());
    }
}

/// gcc -O0 over `unsigned char c` with cases 'a'..'u' in two bodies:
/// `y = zext(c) - 0x61; if (y u<= 0x14) { r = 1 << y; if (r & 0x104111) A; if (r & 0xe) B; } D`
#[test]
fn two_masks_behind_an_offset_range_check_keep_their_bodies_apart() {
    for size in [1, 4] {
        let mut fd = build_fd();
        let x = selector(&mut fd, size);
        let b0 = new_block(&mut fd, 0x1000);
        let b1 = new_block(&mut fd, 0x1100);
        let b2 = new_block(&mut fd, 0x1200);
        let a = new_block(&mut fd, 0x2000);
        let b = new_block(&mut fd, 0x2100);
        let d = new_block(&mut fd, 0x3000);
        let wide = if size < 4 { op(&mut fd, b0, 0x1000, OpCode::CPUI_INT_ZEXT, &[In::V(x)], 4) } else { x };
        let y = op(&mut fd, b0, 0x1000, OpCode::CPUI_INT_ADD, &[In::V(wide), In::K(0xffff_ff9f, 4)], 4);
        let c0 = op(&mut fd, b0, 0x1001, OpCode::CPUI_INT_LESSEQUAL, &[In::V(y), In::K(0x14, 4)], 1);
        branch(&mut fd, b0, 0x1002, c0, d, b1);
        let cl = op(&mut fd, b1, 0x1100, OpCode::CPUI_SUBPIECE, &[In::V(y), In::K(0, 4)], 1);
        let amt = op(&mut fd, b1, 0x1100, OpCode::CPUI_INT_AND, &[In::V(cl), In::K(0x3f, 1)], 1);
        let r = op(&mut fd, b1, 0x1101, OpCode::CPUI_INT_LEFT, &[In::K(1, 8), In::V(amt)], 8);
        let t1 = op(&mut fd, b1, 0x1102, OpCode::CPUI_INT_AND, &[In::V(r), In::K(0x104111, 8)], 8);
        let c1 = op(&mut fd, b1, 0x1103, OpCode::CPUI_INT_NOTEQUAL, &[In::V(t1), In::K(0, 8)], 1);
        branch(&mut fd, b1, 0x1104, c1, b2, a);
        let t2 = op(&mut fd, b2, 0x1200, OpCode::CPUI_INT_AND, &[In::V(r), In::K(0xe, 8)], 8);
        let c2 = op(&mut fd, b2, 0x1201, OpCode::CPUI_INT_NOTEQUAL, &[In::V(t2), In::K(0, 8)], 1);
        branch(&mut fd, b2, 0x1202, c2, d, b);
        let (head, rec) = recover(&fd).expect("the bit tests re-roll");
        assert_eq!(head, b0);
        let want: Vec<(u64, u64)> = vec![
            (b'a' as u64, 0x2000),
            (b'b' as u64, 0x2100),
            (b'c' as u64, 0x2100),
            (b'd' as u64, 0x2100),
            (b'e' as u64, 0x2000),
            (b'i' as u64, 0x2000),
            (b'o' as u64, 0x2000),
            (b'u' as u64, 0x2000),
        ];
        assert_eq!(starts(&rec), want, "size {size}");
        assert_eq!(rec.default_target.get_offset(), 0x3000);
    }
}

/// Without a range check the 6-bit amount repeats every 64 values of a wide
/// selector, which no list of labels below 64 values covers.
#[test]
fn a_bit_test_a_wide_selector_reaches_unbounded_is_refused() {
    let mut fd = build_fd();
    let x = selector(&mut fd, 4);
    let b0 = new_block(&mut fd, 0x1000);
    let a = new_block(&mut fd, 0x2000);
    let d = new_block(&mut fd, 0x3000);
    let c = shifted_mask_test(&mut fd, b0, 0x1000, x, 0xc44);
    branch(&mut fd, b0, 0x1004, c, d, a);
    assert!(recover(&fd).is_none());
}

/// A case body the code before the switch also jumps to stays a case body:
/// `P: if (z == 0) -> A else B0`, with A the bit-set body, the shape of a
/// loop's `if (c == NULL) continue;` in front of a switch whose arms continue.
#[test]
fn a_body_entered_from_before_the_switch_is_a_case() {
    let mut fd = build_fd();
    let x = selector(&mut fd, 4);
    let z = selector(&mut fd, 8);
    let p = new_block(&mut fd, 0x0800);
    let b0 = new_block(&mut fd, 0x1000);
    let b1 = new_block(&mut fd, 0x1100);
    let a = new_block(&mut fd, 0x2000);
    let d = new_block(&mut fd, 0x3000);
    let cz = op(&mut fd, p, 0x0800, OpCode::CPUI_INT_EQUAL, &[In::V(z), In::K(0, 8)], 1);
    branch(&mut fd, p, 0x0801, cz, b0, a);
    let c0 = op(&mut fd, b0, 0x1000, OpCode::CPUI_INT_LESSEQUAL, &[In::V(x), In::K(0xb, 4)], 1);
    branch(&mut fd, b0, 0x1001, c0, d, b1);
    let c1 = shifted_mask_test(&mut fd, b1, 0x1100, x, 0xc44);
    branch(&mut fd, b1, 0x1104, c1, d, a);
    let (head, rec) = recover(&fd).expect("the bit test re-rolls");
    assert_eq!(head, b0);
    assert_eq!(starts(&rec), vec![(2, 0x2000), (6, 0x2000), (10, 0x2000), (11, 0x2000)]);
    assert_eq!(rec.default_target.get_offset(), 0x3000);
}

#[test]
fn an_affine_map_inverts_through_its_extension() {
    let zext = Affine { ext: Some(OpCode::CPUI_INT_ZEXT), width: 4, add: 0xffff_ff9f };
    assert_eq!(zext.preimage(0, 1), Some(0x61));
    assert_eq!(zext.preimage(0x14, 1), Some(0x75));
    assert_eq!(zext.preimage(0xa0, 1), None, "zext(x) - 0x61 never reaches 0xa0");
    let sext = Affine { ext: Some(OpCode::CPUI_INT_SEXT), width: 4, add: 0 };
    assert_eq!(sext.preimage(0xffff_ff80, 1), Some(0x80));
    assert_eq!(sext.preimage(0x80, 1), None, "sext(x) is never 0x80");
    let plain = Affine { ext: None, width: 4, add: 0xffff_ffe0 };
    assert_eq!(plain.preimage(3, 4), Some(0x23));
}
