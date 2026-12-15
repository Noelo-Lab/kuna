use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};
use kuna_num::opcodes::OpCode;

use super::*;
use crate::context::{ArchContext, OpId, TypeOp, VarnodeId};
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
    Funcdata::new("tj", "tj", glb, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap()
}

/// Append an op with `out` (a fresh temporary when true) reading `ins`.
fn op(fd: &mut Funcdata, bl: BlockId, at: u64, opc: OpCode, ins: &[VarnodeId], out: bool) -> (OpId, Option<VarnodeId>) {
    let ram = Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap());
    let o = fd.new_op(ins.len() as i32, Address::new(ram, at));
    let flags = match opc {
        OpCode::CPUI_CBRANCH => pcodeop_flags::branch,
        OpCode::CPUI_MULTIEQUAL => pcodeop_flags::marker,
        _ => 0,
    };
    fd.obank_mut().change_opcode(o, TypeOp::new(opc, flags, format!("{opc:?}")));
    for (i, &v) in ins.iter().enumerate() {
        fd.op_set_input(o, v, i as i32).unwrap();
    }
    let w = out.then(|| fd.new_unique_out(4, o).unwrap());
    fd.op_insert(o, bl, None);
    (o, w)
}

struct Skip {
    fd: Funcdata,
    p: BlockId,
    b: BlockId,
    t2: BlockId,
}

/// `while (c == ' ' || c == '\t') step;` rotated: the entry `P` tests `c == ' '`,
/// the body `B` steps and tests `c == ' '` again, looping on itself, and `T2`
/// tests `c == '\t'`.  `P -> T2 | B; B -> T2 | B; T2 -> X | B`.  With `other`,
/// the entry's test reaches `X` instead of `B`.
fn skip_loop(other: bool) -> Skip {
    let mut fd = fd();
    let root = fd.bblocks_root_pub();
    let [p, b, t2, x] = [(); 4].map(|_| fd.bblocks_mut().new_block_basic(root));
    let first = if other { x } else { b };
    for (s, t) in [(p, t2), (p, first), (b, t2), (b, b), (t2, x), (t2, b)] {
        fd.bblocks_mut().add_edge(s, t);
    }
    fd.bblocks_mut().set_start_block(root, p);
    let tgt = fd.new_constant(4, 0x1100);
    let start = fd.new_constant(4, 0x100);
    let (_, p0) = op(&mut fd, p, 0x1000, OpCode::CPUI_COPY, &[start], true);
    let p0 = p0.unwrap();
    let test = |fd: &mut Funcdata, bl: BlockId, at: u64, ptr: VarnodeId| -> VarnodeId {
        let mask = fd.new_constant(4, 0xff);
        let space = fd.new_constant(4, 0x20);
        let (_, c) = op(fd, bl, at, OpCode::CPUI_INT_AND, &[ptr, mask], true);
        let c = c.unwrap();
        let (_, t) = op(fd, bl, at + 4, OpCode::CPUI_INT_EQUAL, &[c, space], true);
        op(fd, bl, at + 8, OpCode::CPUI_CBRANCH, &[tgt, t.unwrap()], false);
        c
    };
    let c0 = test(&mut fd, p, 0x1004, p0);
    let (phi, ptr) = op(&mut fd, b, 0x1100, OpCode::CPUI_MULTIEQUAL, &[p0, p0, p0], true);
    let ptr = ptr.unwrap();
    let one = fd.new_constant(4, 1);
    let (_, p1) = op(&mut fd, b, 0x1104, OpCode::CPUI_INT_ADD, &[ptr, one], true);
    let p1 = p1.unwrap();
    let c1 = test(&mut fd, b, 0x1108, p1);
    let tin = |fd: &Funcdata, bl: BlockId| fd.bblocks_ref().block(t2).get_in_index(bl) as usize;
    let mut cs = [c0, c0];
    cs[tin(&fd, b)] = c1;
    let mut ps = [p0, p0];
    ps[tin(&fd, b)] = p1;
    let (_, c) = op(&mut fd, t2, 0x1200, OpCode::CPUI_MULTIEQUAL, &cs, true);
    let (_, pt) = op(&mut fd, t2, 0x1204, OpCode::CPUI_MULTIEQUAL, &ps, true);
    let tab = fd.new_constant(4, 9);
    let (_, t) = op(&mut fd, t2, 0x1208, OpCode::CPUI_INT_EQUAL, &[c.unwrap(), tab], true);
    op(&mut fd, t2, 0x120c, OpCode::CPUI_CBRANCH, &[tgt, t.unwrap()], false);
    let bb = fd.bblocks_ref().block(b);
    let slots = [bb.get_in_index(p), bb.get_in_index(b), bb.get_in_index(t2)];
    for (s, v) in slots.into_iter().zip([p0, p1, pt.unwrap()]) {
        if s >= 0 {
            fd.op_set_input(phi, v, s).unwrap();
        }
    }
    fd.structure_reset();
    Skip { fd, p, b, t2 }
}

#[test]
fn an_entry_copy_and_a_self_looping_copy_join() {
    let mut s = skip_loop(false);
    let (plan, _) = find_plan(&s.fd, false).expect("the entry test and the body's test are copies");
    assert_eq!(plan.ops_a.len(), 3, "the mask, the comparison and the branch");
    let n = s.fd.bblocks_get_size();
    execute(&mut s.fd, &plan);
    assert_eq!(s.fd.bblocks_get_size(), n + 1, "one new test block");
    let g = s.fd.bblocks_ref();
    assert_eq!(g.block(s.p).size_out(), 1, "the entry falls into the joined test");
    assert_eq!(g.block(s.b).size_out(), 1, "the body falls into the joined test");
    assert_eq!(g.block(s.b).size_in(), 2, "the body is entered from the joined test and the tab test");
    assert_eq!(g.block(s.t2).size_in(), 1, "the tab test is entered once");
    let head = s.fd.bb_op_head(s.t2).unwrap();
    assert_eq!(s.fd.obank().get(head).unwrap().code(), OpCode::CPUI_COPY, "a one-input MULTIEQUAL becomes a COPY");
}

#[test]
fn copies_with_different_targets_are_not_joined() {
    let s = skip_loop(true);
    assert!(find_plan(&s.fd, false).is_none() && find_plan(&s.fd, true).is_none());
}
