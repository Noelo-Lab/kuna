//! Tests for the byte provenance behind heap read-only string recovery (kuna
//! `heaprodatastring`): value bytes land in the store space's address order,
//! a pointer held in memory is not mistaken for its pointee, a value through an
//! INDIRECT is unknown, and sign extension pads with the sign.  The end-to-end
//! recovery is proven by `tests/stages/kuna-heaprodatastring.xml`,
//! `kuna-heaprodatastring-be.xml` and `kuna-heaprodatastring-escape.xml`.

use super::*;

use kuna_base::space::{addrspace_flags, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};

use crate::context::{ArchContext, TypeOp};

fn build_fd(big_endian: bool) -> Funcdata {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    m.insert_space(Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "ram",
        big_endian,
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
    Funcdata::new("func", "func", glb, Address::new(ram, 0x1000), 0x1000_0000, 0x40).unwrap()
}

fn ram(fd: &Funcdata) -> Rc<kuna_base::space::AddrSpace> {
    Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap())
}

fn image_space(fd: &Funcdata) -> ImageSpace {
    let r = ram(fd);
    ImageSpace { index: r.get_index(), big_endian: r.is_big_endian() }
}

/// One op of `code` in a fresh block, its inputs set and a unique output of `size`.
fn mk_op(fd: &mut Funcdata, code: OpCode, ins: &[VarnodeId], size: int4) -> VarnodeId {
    let root = fd.bblocks_ref().root.expect("bblocks root");
    let bl = fd.bblocks_mut().new_block_basic(root);
    let op = fd.new_op(ins.len() as int4, Address::new(ram(fd), 0x1000));
    fd.obank_mut().change_opcode(op, TypeOp::new(code, 0, format!("{code:?}")));
    fd.op_insert_end(op, bl);
    for (i, &vn) in ins.iter().enumerate() {
        fd.op_set_input(op, vn, i as int4).unwrap();
    }
    fd.new_unique_out(size, op).unwrap()
}

fn chars(s: &str) -> Vec<Prov> {
    s.bytes().map(Prov::Const).collect()
}

/// A big-endian 4-byte immediate 0x71727374 is "qrst" in memory, not "tsrq".
#[test]
fn big_endian_immediate_lands_in_address_order() {
    let mut fd = build_fd(true);
    let sp = image_space(&fd);
    let c = fd.new_constant(4, 0x7172_7374);
    let v = mk_op(&mut fd, OpCode::CPUI_COPY, &[c], 4);
    let bytes = mem_order(flatten(&fd, v, PROV_DEPTH, &sp).unwrap(), &sp);
    assert_eq!(bytes, chars("qrst"));
}

/// The same immediate on a little-endian target is "tsrq" in memory.
#[test]
fn little_endian_immediate_lands_in_address_order() {
    let mut fd = build_fd(false);
    let sp = image_space(&fd);
    let c = fd.new_constant(4, 0x7172_7374);
    let v = mk_op(&mut fd, OpCode::CPUI_COPY, &[c], 4);
    let bytes = mem_order(flatten(&fd, v, PROV_DEPTH, &sp).unwrap(), &sp);
    assert_eq!(bytes, chars("tsrq"));
}

/// A read-only big-endian word re-stored as a whole copies its bytes in order,
/// and a PIECE of an image word with an immediate keeps both in place.
#[test]
fn big_endian_piece_of_image_and_immediate() {
    let mut fd = build_fd(true);
    let sp = image_space(&fd);
    let src = fd.new_varnode(4, &Address::new(ram(&fd), 0x2000), None);
    fd.vbank_mut().get_mut(src).unwrap().set_flags_pub(varnode_flags::readonly);
    let whole = mem_order(flatten(&fd, src, PROV_DEPTH, &sp).unwrap(), &sp);
    assert_eq!(whole, (0x2000..0x2004).map(Prov::Img).collect::<Vec<_>>());
    // PIECE(hi = image word, lo = 0x7172): image bytes first in memory.
    let lo = fd.new_constant(2, 0x7172);
    let v = mk_op(&mut fd, OpCode::CPUI_PIECE, &[src, lo], 6);
    let bytes = mem_order(flatten(&fd, v, PROV_DEPTH, &sp).unwrap(), &sp);
    let mut want: Vec<Prov> = (0x2000..0x2004).map(Prov::Img).collect();
    want.extend(chars("qr"));
    assert_eq!(bytes, want);
}

/// A LOAD through a pointer held in memory reads the pointee, which the
/// image does not say; the slot's own address is not the source.
#[test]
fn pointer_in_memory_is_not_its_pointee() {
    let mut fd = build_fd(false);
    let sp = image_space(&fd);
    let slot = fd.new_varnode(8, &Address::new(ram(&fd), 0x3000), None);
    assert_eq!(resolve_addr_abs(&fd, slot, 32), None);
    let space_id = fd.new_constant(4, sp.index as u64);
    let v = mk_op(&mut fd, OpCode::CPUI_LOAD, &[space_id, slot], 8);
    assert_eq!(flatten(&fd, v, PROV_DEPTH, &sp).unwrap(), vec![Prov::Unknown; 8]);
}

/// A LOAD from a constant address in the store space is image provenance.
#[test]
fn load_from_constant_address_is_image() {
    let mut fd = build_fd(false);
    let sp = image_space(&fd);
    let space_id = fd.new_constant(4, sp.index as u64);
    let addr = fd.new_constant(8, 0x2000);
    let v = mk_op(&mut fd, OpCode::CPUI_LOAD, &[space_id, addr], 4);
    let bytes = flatten(&fd, v, PROV_DEPTH, &sp).unwrap();
    assert_eq!(bytes, (0x2000..0x2004).map(Prov::Img).collect::<Vec<_>>());
}

/// Sign extension of a known byte pads with 0x00 or 0xff, and of an image
/// byte with bytes nothing proves.
#[test]
fn sign_extension_pads_with_the_sign() {
    let mut fd = build_fd(false);
    let sp = image_space(&fd);
    let a = fd.new_constant(1, 0x41);
    let v = mk_op(&mut fd, OpCode::CPUI_INT_SEXT, &[a], 2);
    assert_eq!(flatten(&fd, v, PROV_DEPTH, &sp).unwrap(), vec![Prov::Const(0x41), Prov::Const(0)]);
    let neg = fd.new_constant(1, 0x81);
    let v = mk_op(&mut fd, OpCode::CPUI_INT_SEXT, &[neg], 2);
    assert_eq!(flatten(&fd, v, PROV_DEPTH, &sp).unwrap(), vec![Prov::Const(0x81), Prov::Const(0xff)]);
    let src = fd.new_varnode(1, &Address::new(ram(&fd), 0x2000), None);
    fd.vbank_mut().get_mut(src).unwrap().set_flags_pub(varnode_flags::readonly);
    let v = mk_op(&mut fd, OpCode::CPUI_INT_SEXT, &[src], 2);
    assert_eq!(flatten(&fd, v, PROV_DEPTH, &sp).unwrap(), vec![Prov::Img(0x2000), Prov::Unknown]);
}

/// A value an INDIRECT passes through may have been changed by its IOP (a
/// call the local's address went to), so its bytes before the IOP prove
/// nothing.
#[test]
fn indirect_value_is_unknown() {
    let mut fd = build_fd(false);
    let sp = image_space(&fd);
    let before = fd.new_constant(8, 0x0068_6766_6564_6362);
    let iop = fd.new_constant(8, 0);
    let v = mk_op(&mut fd, OpCode::CPUI_INDIRECT, &[before, iop], 8);
    assert_eq!(flatten(&fd, v, PROV_DEPTH, &sp).unwrap(), vec![Prov::Unknown; 8]);
}
