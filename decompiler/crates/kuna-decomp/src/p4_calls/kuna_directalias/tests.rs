//! Which gathered values are frame addresses, on a hand-built `Funcdata`. The
//! end-to-end witness is `tests/stages/kuna-popmix.xml`.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, SpacebaseSpace, UniqueSpace,
    VarnodeStorage,
};

use super::*;
use crate::context::{ArchContext, TypeOp};

/// The stack pointer: register offset 0x10, 4 bytes.
const SP: u64 = 0x10;

fn build_fd() -> Funcdata {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let reg = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 4, 1, 2, addrspace_flags::hasphysical, 1, 1));
    m.insert_space(Rc::clone(&reg)).unwrap();
    m.insert_space(Rc::new(SpacebaseSpace::new("stack", 3, 4, &reg, 1, true, false))).unwrap();
    let stack = Rc::clone(m.get_stack_space().unwrap());
    let sp = VarnodeStorage { space: Some(Rc::clone(&reg)), offset: SP, size: 4 };
    m.add_spacebase_pointer(&stack, &sp, 4, true).unwrap();
    let glb = Rc::new(ArchContext::new(m));
    Funcdata::new("func", "func", glb, Address::new(reg, 0x1000), 0x1000_0000, 0x40).unwrap()
}

fn at(fd: &Funcdata, off: u64) -> Address {
    Address::new(Rc::clone(fd.get_arch().manage().get_space_by_name("register").unwrap()), off)
}

fn input(fd: &mut Funcdata, off: u64) -> VarnodeId {
    let a = at(fd, off);
    let vn = fd.new_varnode(4, &a, None);
    fd.set_input_varnode(vn).unwrap()
}

/// `<opc>(inputs)` in the function's one block, its output a register at `out`.
fn def(fd: &mut Funcdata, opc: OpCode, inputs: &[VarnodeId], out: Option<u64>) -> VarnodeId {
    let a = at(fd, 0x2000);
    let op = fd.new_op(inputs.len() as int4, a);
    fd.op_set_opcode(op, TypeOp::new(opc, 0, format!("{opc:?}")));
    for (i, &vn) in inputs.iter().enumerate() {
        fd.op_set_input(op, vn, i as int4).unwrap();
    }
    let root = fd.bblocks_ref().root.unwrap();
    let bl = match fd.bblocks_ref().block(root).get_size() {
        0 => fd.bblocks_mut().new_block_basic(root),
        _ => fd.bblocks_ref().block(root).get_block(0),
    };
    fd.op_insert(op, bl, None);
    let a = at(fd, out.unwrap_or(0x100));
    fd.new_varnode_out(4, &a, op).unwrap()
}

fn k(fd: &mut Funcdata, v: u64) -> VarnodeId {
    fd.new_constant(4, v)
}

/// `sp_in + off`, the stack pointer at a fixed offset.
fn sp_at(fd: &mut Funcdata, sp_in: VarnodeId, off: u64) -> VarnodeId {
    let c = k(fd, off);
    def(fd, OpCode::CPUI_INT_ADD, &[sp_in, c], Some(SP))
}

/// `-v` as term collection writes it.
fn negated(fd: &mut Funcdata, v: VarnodeId) -> VarnodeId {
    let m1 = k(fd, 0xffff_ffff);
    def(fd, OpCode::CPUI_INT_MULT, &[v, m1], None)
}

#[test]
fn a_pointer_difference_and_a_read_indexed_by_it_are_no_frame_addresses() {
    let mut fd = build_fd();
    let sp_in = input(&mut fd, SP);
    let end = input(&mut fd, 0x0);
    // len = end + sp_push * -1 - 6; *(sp_after + len)
    let sp_push = sp_at(&mut fd, sp_in, 0xffff_fe84);
    let neg = negated(&mut fd, sp_push);
    let c = k(&mut fd, 0xffff_fffa);
    let rest = def(&mut fd, OpCode::CPUI_INT_ADD, &[neg, c], None);
    let len = def(&mut fd, OpCode::CPUI_INT_ADD, &[end, rest], Some(0x0));
    let sp_after = sp_at(&mut fd, sp_in, 0xffff_fe88);
    let read = def(&mut fd, OpCode::CPUI_INT_ADD, &[sp_after, len], None);
    let space = k(&mut fd, 3);
    def(&mut fd, OpCode::CPUI_LOAD, &[space, read], None);

    assert_eq!(stack_terms(&fd, sp_push, MAX_DEPTH), Some(1));
    assert_eq!(stack_terms(&fd, len, MAX_DEPTH), Some(-1));
    assert_eq!(stack_terms(&fd, read, MAX_DEPTH), Some(0));
    assert!(!frame_address(&fd, sp_push), "the stack pointer is only subtracted");
    assert!(!frame_address(&fd, read), "the stack pointer cancels out of the read's address");
    assert_eq!(reached_bytes(&fd, sp_push), Some(0));
    assert_eq!(reached_bytes(&fd, read), Some(0));
}

#[test]
fn a_stack_pointer_with_any_other_use_is_a_frame_address() {
    let mut fd = build_fd();
    let sp_in = input(&mut fd, SP);
    let space = k(&mut fd, 3);
    // Subtracted, and also read through.
    let sp_a = sp_at(&mut fd, sp_in, 0xffff_fe80);
    negated(&mut fd, sp_a);
    def(&mut fd, OpCode::CPUI_LOAD, &[space, sp_a], None);
    assert!(frame_address(&fd, sp_a));
    // Scaled by a constant other than -1.
    let sp_b = sp_at(&mut fd, sp_in, 0xffff_fe90);
    let two = k(&mut fd, 2);
    def(&mut fd, OpCode::CPUI_INT_MULT, &[sp_b, two], None);
    assert!(frame_address(&fd, sp_b));
    // Added to, and never subtracted: the gather follows the sum instead.
    let sp_c = sp_at(&mut fd, sp_in, 0xffff_fea0);
    let four = k(&mut fd, 4);
    def(&mut fd, OpCode::CPUI_INT_ADD, &[sp_c, four], None);
    assert!(frame_address(&fd, sp_c));
    // The stack pointer twice, less once, is still an address.
    let sp_d = sp_at(&mut fd, sp_in, 0xffff_feb0);
    let sp_e = sp_at(&mut fd, sp_in, 0xffff_fec0);
    let twice = def(&mut fd, OpCode::CPUI_INT_ADD, &[sp_d, sp_e], None);
    let neg = def(&mut fd, OpCode::CPUI_INT_2COMP, &[sp_in], None);
    let once = def(&mut fd, OpCode::CPUI_INT_ADD, &[twice, neg], None);
    def(&mut fd, OpCode::CPUI_LOAD, &[space, once], None);
    assert_eq!(stack_terms(&fd, once, MAX_DEPTH), Some(1));
    assert!(frame_address(&fd, once));
}

#[test]
fn a_value_read_through_another_operation_counts_as_no_stack_pointer() {
    let mut fd = build_fd();
    let sp_in = input(&mut fd, SP);
    let mask = k(&mut fd, 0xffff_fff0);
    let aligned = def(&mut fd, OpCode::CPUI_INT_AND, &[sp_in, mask], None);
    assert_eq!(stack_terms(&fd, aligned, MAX_DEPTH), Some(0));
    let product = def(&mut fd, OpCode::CPUI_INT_MULT, &[sp_in, sp_in], None);
    assert_eq!(stack_terms(&fd, product, MAX_DEPTH), None, "a product of two stack pointers is not linear");
}

#[test]
fn a_constant_reads_signed_at_its_size() {
    assert_eq!(signed_constant_of(0xffff_ffff, 4), -1);
    assert_eq!(signed_constant_of(0xff, 1), -1);
    assert_eq!(signed_constant_of(0x7f, 1), 0x7f);
}

fn signed_constant_of(v: u64, size: int4) -> i64 {
    let mut fd = build_fd();
    let c = fd.new_constant(size, v);
    signed_constant(&fd, c).unwrap()
}
