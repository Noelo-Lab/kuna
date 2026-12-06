//! Logic-level tests for [`ud_site`], [`is_ud_trap_branchind`] and the
//! forced-emulation signature, on hand-built dead-list IR.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
};
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::{ArchContext, OpId, TypeOp, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::op::pcodeop_flags;

use super::*;

const INVALID_USEROP: uintb = 0x4f;
const OTHER_USEROP: uintb = 0x50;
const TARGET: u64 = 0x100;
const RAX: u64 = 0x0;

fn build_manager() -> AddrSpaceManager {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    for (index, name) in [(2, "ram"), (3, "register")] {
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            name,
            false,
            8,
            1,
            index,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
    }
    m
}

fn build_fd() -> Funcdata {
    let glb = Rc::new(ArchContext::new(build_manager()));
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    Funcdata::new("func", "func", glb, Address::new(ram, 0x1000), 0x1000_0000, 0x40).unwrap()
}

fn space(fd: &Funcdata, name: &str) -> Rc<AddrSpace> {
    Rc::clone(fd.get_arch().manage().get_space_by_name(name).unwrap())
}

fn unk_type(size: int4) -> Rc<Datatype> {
    Rc::new(Datatype::new(size, type_metatype::TYPE_UNKNOWN))
}

fn make_op(fd: &mut Funcdata, opc: OpCode, pc_off: u64, ninputs: int4, start: bool) -> OpId {
    let pc = Address::new(space(fd, "ram"), pc_off);
    let op = fd.obank_mut().create_at(ninputs, pc);
    fd.obank_mut().change_opcode(op, TypeOp::new(opc, 0, "op"));
    if start {
        fd.obank_mut().get_mut(op).unwrap().set_flag(pcodeop_flags::startmark);
    }
    op
}

fn constant(fd: &mut Funcdata, value: uintb, size: int4) -> VarnodeId {
    let cspace = space(fd, "const");
    fd.vbank_mut().create(size, Address::new(cspace, value), unk_type(size))
}

fn unique(fd: &mut Funcdata, off: u64, size: int4) -> VarnodeId {
    let uspace = space(fd, "unique");
    fd.vbank_mut().create(size, Address::new(uspace, off), unk_type(size))
}

fn register(fd: &mut Funcdata, off: u64, size: int4) -> VarnodeId {
    let rspace = space(fd, "register");
    fd.vbank_mut().create(size, Address::new(rspace, off), unk_type(size))
}

/// `target = CALLOTHER(#userop:4, operands...)` at `at`, as the first op of
/// its instruction.
fn exception(fd: &mut Funcdata, at: u64, userop: uintb, operands: &[uintb]) -> OpId {
    let callother = make_op(fd, OpCode::CPUI_CALLOTHER, at, 1 + operands.len() as int4, true);
    let id = constant(fd, userop, 4);
    fd.obank_mut().get_mut(callother).unwrap().set_input(Some(id), 0);
    for (slot, &value) in operands.iter().enumerate() {
        let vn = constant(fd, value, 4);
        fd.obank_mut().get_mut(callother).unwrap().set_input(Some(vn), slot as int4 + 1);
    }
    let out = unique(fd, TARGET, 8);
    fd.obank_mut().get_mut(callother).unwrap().set_output(Some(out));
    callother
}

/// `goto [target]` at `at`, following the ops already in the instruction.
fn jump_through(fd: &mut Funcdata, at: u64, target: VarnodeId) -> OpId {
    let op = make_op(fd, OpCode::CPUI_BRANCHIND, at, 1, false);
    fd.obank_mut().get_mut(op).unwrap().set_input(Some(target), 0);
    op
}

/// The lifted `ud2` at 0x1000: its CALLOTHER and its BRANCHIND.
fn ud2(fd: &mut Funcdata) -> (OpId, OpId) {
    let callother = exception(fd, 0x1000, INVALID_USEROP, &[]);
    let target = unique(fd, TARGET, 8);
    (callother, jump_through(fd, 0x1000, target))
}

#[test]
fn a_lifted_ud2_is_a_trap() {
    let mut fd = build_fd();
    let (callother, op) = ud2(&mut fd);
    assert_eq!(ud_site(&fd, op, INVALID_USEROP as u32), Some(callother));
    assert!(is_ud_trap_branchind(&fd, op, INVALID_USEROP as u32));
}

#[test]
fn another_userop_is_not_a_trap() {
    let mut fd = build_fd();
    exception(&mut fd, 0x1000, OTHER_USEROP, &[]);
    let target = unique(&mut fd, TARGET, 8);
    let op = jump_through(&mut fd, 0x1000, target);
    assert_eq!(ud_site(&fd, op, INVALID_USEROP as u32), None);
    assert!(!is_ud_trap_branchind(&fd, op, INVALID_USEROP as u32));
}

#[test]
fn a_userop_with_operands_is_not_a_trap() {
    let mut fd = build_fd();
    exception(&mut fd, 0x1000, INVALID_USEROP, &[0x1]);
    let target = unique(&mut fd, TARGET, 8);
    let op = jump_through(&mut fd, 0x1000, target);
    assert_eq!(ud_site(&fd, op, INVALID_USEROP as u32), None);
}

#[test]
fn a_jump_through_other_storage_is_not_a_trap() {
    let mut fd = build_fd();
    exception(&mut fd, 0x1000, INVALID_USEROP, &[]);
    let rax = register(&mut fd, RAX, 8);
    let op = jump_through(&mut fd, 0x1000, rax);
    assert_eq!(ud_site(&fd, op, INVALID_USEROP as u32), None);
}

#[test]
fn the_walk_stays_in_the_instruction() {
    let mut fd = build_fd();
    exception(&mut fd, 0x0ffe, INVALID_USEROP, &[]);
    let target = unique(&mut fd, TARGET, 8);
    let op = jump_through(&mut fd, 0x1000, target);
    assert_eq!(ud_site(&fd, op, INVALID_USEROP as u32), None);
}

#[test]
fn only_a_branchind_is_matched() {
    let mut fd = build_fd();
    let (callother, _) = ud2(&mut fd);
    assert_eq!(ud_site(&fd, callother, INVALID_USEROP as u32), None);
}

#[test]
fn the_emulation_prefixes_are_recognised() {
    assert!(is_emulation_signature(b"\x0f\x0bxen"));
    assert!(is_emulation_signature(b"\x0f\x0bkvm"));
    for bytes in [b"\x0f\x0bxem", b"\x0f\x0b\x0f\xa2\xc3", b"\x0f\xb9xen", b"\x0b\x0fxen", b"\x0f\x0bXEN"] {
        assert!(!is_emulation_signature(bytes), "{bytes:x?}");
    }
}

#[test]
fn an_unreadable_image_is_no_emulation_prefix() {
    let fd = build_fd();
    let at = Address::new(space(&fd, "ram"), 0x1000);
    assert!(!is_emulation_prefix(&fd, &at));
}
