// Tests for the `funcdata_op` op-manipulation primitives (included into the
// `mod tests` in funcdata_op.rs, hence plain `//` comments here).
//
// Covered:
//   - op creation / SeqNum (uniq) allocation order via `new_op`/`new_op_seq`.
//   - def-use link integrity after each input mutation primitive.
//   - dead-list discipline (`op_insert`/`op_uninsert`/`op_unlink`/`op_destroy`).
//   - block-relative insertion ordering invariants (MULTIEQUAL-first /
//     INDIRECT-immediately-before / branch-last).
//   - boolean-flip list tracing (`op_flip_in_place_test`).
//   - scans (`get_first_return_op`, `find_primary_branch`).
//   - control-flow walks (`op_next_op`/`op_previous_op`/`op_target`).

use super::*; // Funcdata, OpCode, pcodeop_flags, OpId/VarnodeId/TypeOp from funcdata_op

use std::rc::Rc;

use kuna_base::address::{Address, SeqNum};
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
};

use crate::dtype::{type_metatype, Datatype};
use crate::context::{ArchContext, BlockId};

fn build_manager() -> AddrSpaceManager {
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
    m
}

fn build_fd() -> Funcdata {
    let manage = build_manager();
    let glb = Rc::new(ArchContext::new(manage));
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let addr = Address::new(ram, 0x1000);
    Funcdata::new("func", "func", glb, addr, 0x10000000, 0x40).unwrap()
}

fn ram_space(fd: &Funcdata) -> Rc<AddrSpace> {
    Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap())
}

fn dt(size: int4) -> Rc<Datatype> {
    Rc::new(Datatype::new(size, type_metatype::TYPE_UNKNOWN))
}

/// Create an op with `inputs` slots and a given opcode at `off`, returning its id.
fn mk_op(fd: &mut Funcdata, inputs: int4, off: u64, opc: OpCode) -> OpId {
    let ram = ram_space(fd);
    let op = fd.new_op(inputs, Address::new(ram, off));
    fd.obank_mut().change_opcode(op, TypeOp::new(opc, opcode_flags(opc), format!("{opc:?}")));
    op
}

/// The minimal flag bits the ordering-invariant tests depend on (branch ops carry
/// `branch`, BRANCHIND included; everything else 0).
fn opcode_flags(opc: OpCode) -> kuna_base::types::uint4 {
    match opc {
        OpCode::CPUI_BRANCH
        | OpCode::CPUI_CBRANCH
        | OpCode::CPUI_BRANCHIND => pcodeop_flags::branch,
        OpCode::CPUI_RETURN => pcodeop_flags::returns,
        _ => 0,
    }
}

/// A fresh basic block under the bblocks root.
fn mk_block(fd: &mut Funcdata) -> BlockId {
    let root = fd.bblocks_ref().root.expect("bblocks root");
    fd.bblocks_mut().new_block_basic(root)
}

fn mk_vn(fd: &mut Funcdata, off: u64) -> VarnodeId {
    let ram = ram_space(fd);
    fd.vbank_mut().create(4, Address::new(ram, off), dt(4))
}

/// A call-boundary stack value followed by a cursor PHI, with a warm crossing cache.
fn cursor_cache_fixture() -> (Funcdata, OpId, OpId, VarnodeId, VarnodeId, OpId) {
    use crate::fspec::FuncCallSpecs;
    use crate::varnode::varnode_flags;
    use kuna_base::space::{IopSpace, SpacebaseSpace};

    let mut manager = build_manager();
    manager.insert_space(Rc::new(IopSpace::new(3))).unwrap();
    let ram = Rc::clone(manager.get_space_by_name("ram").unwrap());
    let stack = Rc::new(SpacebaseSpace::new("stack", 4, 8, &ram, 1, true, false));
    manager.insert_space(Rc::clone(&stack)).unwrap();
    let glb = Rc::new(ArchContext::new(manager));
    let mut fd = Funcdata::new(
        "walk",
        "walk",
        glb,
        Address::new(Rc::clone(&ram), 0x1000),
        0x10000000,
        0x100,
    )
    .unwrap();
    let entry = mk_block(&mut fd);
    let head = mk_block(&mut fd);
    let tail = mk_block(&mut fd);
    let exit = mk_block(&mut fd);
    for (index, block) in [entry, head, tail, exit].into_iter().enumerate() {
        fd.bblocks_mut().block_mut(block).set_index(index as int4);
    }
    fd.bblocks_mut().add_edge(entry, head);
    fd.bblocks_mut().add_edge(head, tail);
    fd.bblocks_mut().add_edge(head, exit);
    fd.bblocks_mut().add_edge(tail, head);

    let source = mk_op(&mut fd, 2, 0x1000, OpCode::CPUI_INT_XOR);
    let a = fd.new_constant(8, 0x1234);
    let b = fd.new_constant(8, 0x5678);
    fd.op_set_input(source, a, 0).unwrap();
    fd.op_set_input(source, b, 1).unwrap();
    let saved = fd.new_unique_out(8, source).unwrap();
    fd.op_insert_end(source, entry);

    let call = mk_op(&mut fd, 1, 0x1008, OpCode::CPUI_CALL);
    fd.op_set_opcode(call, crate::typeop::type_op_for(OpCode::CPUI_CALL));
    let target = fd.new_constant(8, 0x2000);
    fd.op_set_input(call, target, 0).unwrap();
    fd.op_insert_end(call, entry);
    fd.push_call_specs(FuncCallSpecs::new(
        call,
        Address::new(Rc::clone(&ram), 0x2000),
    ));

    let indirect = mk_op(&mut fd, 2, 0x1008, OpCode::CPUI_INDIRECT);
    fd.op_set_opcode(indirect, crate::typeop::type_op_for(OpCode::CPUI_INDIRECT));
    fd.op_set_input(indirect, saved, 0).unwrap();
    let iop = fd.new_varnode_iop(call);
    fd.op_set_input(indirect, iop, 1).unwrap();
    let affected = fd
        .new_varnode_out(8, &Address::new(stack, 0xfffffffffffffff0), indirect)
        .unwrap();
    fd.vbank_mut()
        .get_mut(affected)
        .unwrap()
        .set_flags_pub(varnode_flags::addrtied | varnode_flags::addrforce);
    fd.op_insert_before(indirect, call);

    let begin_op = mk_op(&mut fd, 1, 0x1010, OpCode::CPUI_COPY);
    let pointer = fd.new_constant(8, 0x4000);
    fd.op_set_input(begin_op, pointer, 0).unwrap();
    let begin = fd.new_unique_out(8, begin_op).unwrap();
    fd.op_insert_end(begin_op, entry);

    let phi = mk_op(&mut fd, 2, 0x1020, OpCode::CPUI_MULTIEQUAL);
    fd.op_set_opcode(phi, crate::typeop::type_op_for(OpCode::CPUI_MULTIEQUAL));
    let cursor = fd.new_unique_out(8, phi).unwrap();
    fd.op_insert_begin(phi, head);
    let increment = mk_op(&mut fd, 2, 0x1030, OpCode::CPUI_INT_ADD);
    let stride = fd.new_constant(8, 8);
    fd.op_set_input(increment, cursor, 0).unwrap();
    fd.op_set_input(increment, stride, 1).unwrap();
    let next = fd.new_unique_out(8, increment).unwrap();
    fd.op_insert_end(increment, tail);
    fd.op_set_input(phi, begin, 0).unwrap();
    fd.op_set_input(phi, next, 1).unwrap();
    fd.bb_set_order(entry);
    fd.set_high_level();
    let saved_high = fd.vbank().get(saved).unwrap().get_high().unwrap();
    let affected_high = fd.vbank().get(affected).unwrap().get_high().unwrap();
    fd.with_covermerge(|merge, data| {
        assert!(!crate::merge::MergeIntersect::intersection(
            data,
            merge.test_cache_mut(),
            saved_high,
            affected_high
        ));
        assert!(merge.test_cache_mut().affecting_ops_mut().is_populated());
    });
    (fd, call, phi, begin, cursor, indirect)
}

#[test]
fn call_position_cache_cannot_drop_a_loop_cursor_definition() {
    let (mut fd, call, phi, begin, cursor, _) = cursor_cache_fixture();
    let block = fd.obank().get(call).unwrap().get_parent().unwrap();
    let pad = mk_op(&mut fd, 1, 0x1004, OpCode::CPUI_COPY);
    let constant = fd.new_constant(8, 7);
    fd.op_set_input(pad, constant, 0).unwrap();
    fd.new_unique_out(8, pad).unwrap();
    fd.op_insert_before(pad, call);
    fd.bb_set_order(block);
    let values: Vec<_> = fd.vbank().iter_loc().collect();
    for value in values {
        crate::merge::MergeContext::vn_set_cover_dirty(&mut fd, value);
    }
    fd.with_covermerge(|merge, data| merge.merge_marker(data))
        .unwrap();
    let high = fd.vbank().get(cursor).unwrap().get_high();
    assert_eq!(fd.vbank().get(begin).unwrap().get_high(), high);
    for slot in 0..2 {
        let input = fd.obank().get(phi).unwrap().get_in(slot).unwrap();
        assert_eq!(fd.vbank().get(input).unwrap().get_high(), high);
    }
}

#[test]
fn call_position_cache_keeps_real_crossings_and_removed_call_controls() {
    use crate::fspec::FuncCallSpecs;
    let (mut fd, call, _, _, _, indirect) = cursor_cache_fixture();
    let input = fd.obank().get(indirect).unwrap().get_in(0).unwrap();
    let output = fd.obank().get(indirect).unwrap().get_out().unwrap();
    let a = fd.vbank().get(input).unwrap().get_high().unwrap();
    let b = fd.vbank().get(output).unwrap().get_high().unwrap();
    let crossing = mk_op(&mut fd, 1, 0x1004, OpCode::CPUI_CALL);
    fd.op_set_opcode(crossing, crate::typeop::type_op_for(OpCode::CPUI_CALL));
    let target = fd.new_constant(8, 0x3000);
    fd.op_set_input(crossing, target, 0).unwrap();
    fd.op_insert_before(crossing, call);
    let entry = Address::new(ram_space(&fd), 0x3000);
    fd.push_call_specs(FuncCallSpecs::new(crossing, entry));
    fd.with_covermerge(|merge, data| {
        assert!(crate::merge::MergeIntersect::intersection(
            data,
            merge.test_cache_mut(),
            a,
            b
        ));
        assert!(crate::merge::MergeIntersect::intersection(
            data,
            merge.test_cache_mut(),
            a,
            b
        ));
    });
    fd.delete_call_specs(crossing);
    fd.op_destroy(crossing);
    fd.with_covermerge(|merge, data| {
        assert!(!crate::merge::MergeIntersect::intersection(
            data,
            merge.test_cache_mut(),
            a,
            b
        ));
    });
}

// --- op creation / SeqNum allocation ------------------------------------------

#[test]
fn new_op_allocates_uniq_monotonically() {
    let mut fd = build_fd();
    let a = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_COPY);
    let b = mk_op(&mut fd, 1, 0x100, OpCode::CPUI_COPY);
    let c = mk_op(&mut fd, 0, 0x200, OpCode::CPUI_COPY);
    assert_eq!(fd.obank().get(a).unwrap().get_time(), 0);
    assert_eq!(fd.obank().get(b).unwrap().get_time(), 1);
    assert_eq!(fd.obank().get(c).unwrap().get_time(), 2);
    assert_eq!(fd.obank().get_uniq_id(), 3);
    // all start on the dead list in creation order
    assert_eq!(fd.obank().iter_dead().collect::<Vec<_>>(), vec![a, b, c]);
}

#[test]
fn new_op_seq_bumps_uniqid() {
    let mut fd = build_fd();
    let ram = ram_space(&fd);
    let sq = SeqNum::new(Address::new(ram, 0x10), 41);
    let _id = fd.new_op_seq(1, sq);
    assert_eq!(fd.obank().get_uniq_id(), 42);
    let id2 = mk_op(&mut fd, 0, 0x20, OpCode::CPUI_COPY);
    assert_eq!(fd.obank().get(id2).unwrap().get_time(), 42);
}

// --- def-use link integrity ---------------------------------------------------

#[test]
fn op_set_input_links_descend() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_INT_ADD);
    let v0 = mk_vn(&mut fd, 0x10);
    let v1 = mk_vn(&mut fd, 0x20);
    fd.op_set_input(op, v0, 0).unwrap();
    fd.op_set_input(op, v1, 1).unwrap();
    // op reads v0,v1; each varnode lists op as a descendant.
    assert_eq!(fd.obank().get(op).unwrap().get_in(0), Some(v0));
    assert_eq!(fd.obank().get(op).unwrap().get_in(1), Some(v1));
    assert_eq!(fd.vbank().get(v0).unwrap().descend_iter().collect::<Vec<_>>(), vec![op]);
    assert_eq!(fd.vbank().get(v1).unwrap().descend_iter().collect::<Vec<_>>(), vec![op]);
}

#[test]
fn op_set_input_idempotent_when_same() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 1, 0x100, OpCode::CPUI_COPY);
    let v0 = mk_vn(&mut fd, 0x10);
    fd.op_set_input(op, v0, 0).unwrap();
    // setting the same vn again must NOT add a second descend entry.
    fd.op_set_input(op, v0, 0).unwrap();
    assert_eq!(fd.vbank().get(v0).unwrap().num_descend(), 1);
}

#[test]
fn op_set_input_replaces_old_and_fixes_descend() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 1, 0x100, OpCode::CPUI_COPY);
    let v0 = mk_vn(&mut fd, 0x10);
    let v1 = mk_vn(&mut fd, 0x20);
    fd.op_set_input(op, v0, 0).unwrap();
    // replace slot 0 with v1: v0 loses the descendant, v1 gains it.
    fd.op_set_input(op, v1, 0).unwrap();
    assert!(fd.vbank().get(v0).unwrap().has_no_descend());
    assert_eq!(fd.vbank().get(v1).unwrap().descend_iter().collect::<Vec<_>>(), vec![op]);
    assert_eq!(fd.obank().get(op).unwrap().get_in(0), Some(v1));
}

#[test]
fn op_unset_input_severs_descend() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 1, 0x100, OpCode::CPUI_COPY);
    let v0 = mk_vn(&mut fd, 0x10);
    fd.op_set_input(op, v0, 0).unwrap();
    fd.op_unset_input(op, 0);
    assert_eq!(fd.obank().get(op).unwrap().get_in(0), None);
    assert!(fd.vbank().get(v0).unwrap().has_no_descend());
}

#[test]
fn op_swap_input_does_not_touch_descend() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_INT_SUB);
    let v0 = mk_vn(&mut fd, 0x10);
    let v1 = mk_vn(&mut fd, 0x20);
    fd.op_set_input(op, v0, 0).unwrap();
    fd.op_set_input(op, v1, 1).unwrap();
    fd.op_swap_input(op, 0, 1);
    assert_eq!(fd.obank().get(op).unwrap().get_in(0), Some(v1));
    assert_eq!(fd.obank().get(op).unwrap().get_in(1), Some(v0));
    // descend lists unchanged (each varnode still has exactly one descendant).
    assert_eq!(fd.vbank().get(v0).unwrap().num_descend(), 1);
    assert_eq!(fd.vbank().get(v1).unwrap().num_descend(), 1);
}

#[test]
fn op_remove_input_renumbers_and_unlinks() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 3, 0x100, OpCode::CPUI_INT_ADD);
    let v0 = mk_vn(&mut fd, 0x10);
    let v1 = mk_vn(&mut fd, 0x20);
    let v2 = mk_vn(&mut fd, 0x30);
    fd.op_set_input(op, v0, 0).unwrap();
    fd.op_set_input(op, v1, 1).unwrap();
    fd.op_set_input(op, v2, 2).unwrap();
    // remove slot 0: v0 unlinked, v1->0, v2->1.
    fd.op_remove_input(op, 0);
    assert_eq!(fd.obank().get(op).unwrap().num_input(), 2);
    assert_eq!(fd.obank().get(op).unwrap().get_in(0), Some(v1));
    assert_eq!(fd.obank().get(op).unwrap().get_in(1), Some(v2));
    assert!(fd.vbank().get(v0).unwrap().has_no_descend());
}

#[test]
fn op_insert_input_shifts_and_links() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 1, 0x100, OpCode::CPUI_COPY);
    let v0 = mk_vn(&mut fd, 0x10);
    let v_new = mk_vn(&mut fd, 0x20);
    fd.op_set_input(op, v0, 0).unwrap();
    // insert v_new at slot 0: v0 shifts to slot 1.
    fd.op_insert_input(op, v_new, 0).unwrap();
    assert_eq!(fd.obank().get(op).unwrap().num_input(), 2);
    assert_eq!(fd.obank().get(op).unwrap().get_in(0), Some(v_new));
    assert_eq!(fd.obank().get(op).unwrap().get_in(1), Some(v0));
    assert_eq!(fd.vbank().get(v_new).unwrap().descend_iter().collect::<Vec<_>>(), vec![op]);
}

#[test]
fn op_set_all_input_resets_and_relinks() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_INT_ADD);
    let v0 = mk_vn(&mut fd, 0x10);
    let v1 = mk_vn(&mut fd, 0x20);
    let v2 = mk_vn(&mut fd, 0x30);
    fd.op_set_input(op, v0, 0).unwrap();
    fd.op_set_input(op, v1, 1).unwrap();
    // replace all inputs with [v2, v1, v0] (resize 2->3).  Each free varnode may
    // have at most one descendant, exactly as the C++ `addDescend` requires; the
    // old links are unset first, so reusing v0/v1 in different slots is valid.
    fd.op_set_all_input(op, &[v2, v1, v0]).unwrap();
    assert_eq!(fd.obank().get(op).unwrap().num_input(), 3);
    assert_eq!(fd.obank().get(op).unwrap().get_in(0), Some(v2));
    assert_eq!(fd.obank().get(op).unwrap().get_in(1), Some(v1));
    assert_eq!(fd.obank().get(op).unwrap().get_in(2), Some(v0));
    // each varnode read exactly once now.
    assert_eq!(fd.vbank().get(v0).unwrap().num_descend(), 1);
    assert_eq!(fd.vbank().get(v1).unwrap().num_descend(), 1);
    assert_eq!(fd.vbank().get(v2).unwrap().num_descend(), 1);
}

// --- dead-list discipline -----------------------------------------------------

#[test]
fn op_insert_marks_alive_and_uninsert_restores() {
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let op = mk_op(&mut fd, 0, 0x100, OpCode::CPUI_COPY);
    assert!(fd.obank().get(op).unwrap().is_dead());
    fd.op_insert(op, bl, None);
    assert!(!fd.obank().get(op).unwrap().is_dead());
    assert_eq!(fd.bb_op_head(bl), Some(op));
    assert_eq!(fd.obank().get(op).unwrap().get_parent(), Some(bl));
    // uninsert: back to dead, removed from block.
    fd.op_uninsert(op);
    assert!(fd.obank().get(op).unwrap().is_dead());
    assert_eq!(fd.bb_op_head(bl), None);
    assert_eq!(fd.obank().get(op).unwrap().get_parent(), None);
}

#[test]
fn op_unlink_severs_io_and_removes_from_block() {
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let op = mk_op(&mut fd, 1, 0x100, OpCode::CPUI_COPY);
    let v0 = mk_vn(&mut fd, 0x10);
    fd.op_set_input(op, v0, 0).unwrap();
    fd.op_insert(op, bl, None);
    fd.op_unlink(op);
    // input severed, op back on dead list, no parent.
    assert!(fd.vbank().get(v0).unwrap().has_no_descend());
    assert!(fd.obank().get(op).unwrap().is_dead());
    assert_eq!(fd.obank().get(op).unwrap().get_parent(), None);
    assert_eq!(fd.bb_op_head(bl), None);
}

#[test]
fn op_destroy_unsets_inputs_and_marks_dead() {
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let op = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_INT_ADD);
    let v0 = mk_vn(&mut fd, 0x10);
    let v1 = mk_vn(&mut fd, 0x20);
    fd.op_set_input(op, v0, 0).unwrap();
    fd.op_set_input(op, v1, 1).unwrap();
    fd.op_insert(op, bl, None);
    fd.op_destroy(op);
    assert!(fd.vbank().get(v0).unwrap().has_no_descend());
    assert!(fd.vbank().get(v1).unwrap().has_no_descend());
    assert!(fd.obank().get(op).unwrap().is_dead());
    assert_eq!(fd.bb_op_head(bl), None);
}

// --- block-relative insertion ordering invariants -----------------------------

#[test]
fn op_insert_before_skips_preceding_indirects() {
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    // block: [copy0, indirect1, copy2]
    let copy0 = mk_op(&mut fd, 0, 0x100, OpCode::CPUI_COPY);
    let ind1 = mk_op(&mut fd, 0, 0x110, OpCode::CPUI_INDIRECT);
    let copy2 = mk_op(&mut fd, 0, 0x120, OpCode::CPUI_COPY);
    fd.op_insert(copy0, bl, None);
    fd.op_insert(ind1, bl, None);
    fd.op_insert(copy2, bl, None);
    // insert a non-INDIRECT before copy2: it must skip back over ind1 and land
    // before ind1 (INDIRECTs stay immediately before their op).
    let newop = mk_op(&mut fd, 0, 0x130, OpCode::CPUI_INT_ADD);
    fd.op_insert_before(newop, copy2);
    assert_eq!(fd.bb_ops(bl), vec![copy0, newop, ind1, copy2]);
}

#[test]
fn op_insert_before_indirect_stays_put() {
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let copy0 = mk_op(&mut fd, 0, 0x100, OpCode::CPUI_COPY);
    let ind1 = mk_op(&mut fd, 0, 0x110, OpCode::CPUI_INDIRECT);
    let copy2 = mk_op(&mut fd, 0, 0x120, OpCode::CPUI_COPY);
    fd.op_insert(copy0, bl, None);
    fd.op_insert(ind1, bl, None);
    fd.op_insert(copy2, bl, None);
    // inserting an INDIRECT before copy2 does NOT skip back; lands right before it.
    let newind = mk_op(&mut fd, 0, 0x130, OpCode::CPUI_INDIRECT);
    fd.op_insert_before(newind, copy2);
    assert_eq!(fd.bb_ops(bl), vec![copy0, ind1, newind, copy2]);
}

#[test]
fn op_insert_after_skips_following_multiequals() {
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    // block: [copy0, multi1, copy2]
    let copy0 = mk_op(&mut fd, 0, 0x100, OpCode::CPUI_COPY);
    let multi1 = mk_op(&mut fd, 0, 0x110, OpCode::CPUI_MULTIEQUAL);
    let copy2 = mk_op(&mut fd, 0, 0x120, OpCode::CPUI_COPY);
    fd.op_insert(copy0, bl, None);
    fd.op_insert(multi1, bl, None);
    fd.op_insert(copy2, bl, None);
    // insert a non-MULTIEQUAL after copy0: skip forward over multi1, land before copy2.
    let newop = mk_op(&mut fd, 0, 0x130, OpCode::CPUI_INT_ADD);
    fd.op_insert_after(newop, copy0);
    assert_eq!(fd.bb_ops(bl), vec![copy0, multi1, newop, copy2]);
}

#[test]
fn op_insert_begin_respects_multiequal_first() {
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let multi0 = mk_op(&mut fd, 0, 0x100, OpCode::CPUI_MULTIEQUAL);
    let copy1 = mk_op(&mut fd, 0, 0x110, OpCode::CPUI_COPY);
    fd.op_insert(multi0, bl, None);
    fd.op_insert(copy1, bl, None);
    // a plain op inserted at begin lands after the leading MULTIEQUAL.
    let newop = mk_op(&mut fd, 0, 0x120, OpCode::CPUI_INT_ADD);
    fd.op_insert_begin(newop, bl);
    assert_eq!(fd.bb_ops(bl), vec![multi0, newop, copy1]);
    // a MULTIEQUAL inserted at begin lands first.
    let newmulti = mk_op(&mut fd, 0, 0x130, OpCode::CPUI_MULTIEQUAL);
    fd.op_insert_begin(newmulti, bl);
    assert_eq!(fd.bb_ops(bl), vec![newmulti, multi0, newop, copy1]);
}

#[test]
fn op_insert_end_keeps_branch_last() {
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let copy0 = mk_op(&mut fd, 0, 0x100, OpCode::CPUI_COPY);
    let br = mk_op(&mut fd, 1, 0x110, OpCode::CPUI_BRANCH);
    fd.op_insert(copy0, bl, None);
    fd.op_insert(br, bl, None);
    // inserting at end lands BEFORE the trailing branch (flow-break stays last).
    let newop = mk_op(&mut fd, 0, 0x120, OpCode::CPUI_INT_ADD);
    fd.op_insert_end(newop, bl);
    assert_eq!(fd.bb_ops(bl), vec![copy0, newop, br]);
}

#[test]
fn op_insert_end_no_branch_appends() {
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let copy0 = mk_op(&mut fd, 0, 0x100, OpCode::CPUI_COPY);
    fd.op_insert(copy0, bl, None);
    let newop = mk_op(&mut fd, 0, 0x110, OpCode::CPUI_INT_ADD);
    fd.op_insert_end(newop, bl);
    assert_eq!(fd.bb_ops(bl), vec![copy0, newop]);
    // on an empty block, insert at end == only op.
    let bl2 = mk_block(&mut fd);
    let solo = mk_op(&mut fd, 0, 0x120, OpCode::CPUI_COPY);
    fd.op_insert_end(solo, bl2);
    assert_eq!(fd.bb_ops(bl2), vec![solo]);
}

// --- boolean-flip list tracing ------------------------------------------------

#[test]
fn normalize_flip_preserves_unordered_float_conditions() {
    for code in [OpCode::CPUI_FLOAT_LESS, OpCode::CPUI_FLOAT_LESSEQUAL] {
        let mut fd = build_fd();
        let compare = mk_op(&mut fd, 2, 0x100, code);
        let a = mk_vn(&mut fd, 0x10);
        let b = mk_vn(&mut fd, 0x20);
        fd.op_set_input(compare, a, 0).unwrap();
        fd.op_set_input(compare, b, 1).unwrap();
        let condition = fd.new_unique_out(1, compare).unwrap();
        let branch = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_CBRANCH);
        let target = fd.new_constant(8, 0x200);
        fd.op_set_input(branch, target, 0).unwrap();
        fd.op_set_input(branch, condition, 1).unwrap();
        fd.obank_mut().get_mut(branch).unwrap().set_flag(pcodeop_flags::boolean_flip);

        assert!(!fd.op_normalize_flip(branch).unwrap());
        let op = fd.obank().get(compare).unwrap();
        assert_eq!(op.code(), code);
        assert_eq!(op.get_in(0), Some(a));
        assert_eq!(op.get_in(1), Some(b));
        assert!(fd.obank().get(branch).unwrap().is_boolean_flip());
    }
}

#[test]
fn op_flip_in_place_test_int_equal_normalizes_to_one() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_INT_EQUAL);
    let mut fliplist = Vec::new();
    // INT_EQUAL -> push op, return 1 (denormalizing/ambivalent).
    assert_eq!(fd.op_flip_in_place_test(op, &mut fliplist, false), 1);
    assert_eq!(fliplist, vec![op]);
}

#[test]
fn op_flip_in_place_test_notequal_returns_zero() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_INT_NOTEQUAL);
    let mut fliplist = Vec::new();
    assert_eq!(fd.op_flip_in_place_test(op, &mut fliplist, false), 0);
    assert_eq!(fliplist, vec![op]);
}

#[test]
fn op_flip_in_place_test_bool_negate_needs_removal_flag() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 1, 0x100, OpCode::CPUI_BOOL_NEGATE);
    let mut fl = Vec::new();
    // not allowed to remove -> 2 (impossible), nothing pushed.
    assert_eq!(fd.op_flip_in_place_test(op, &mut fl, false), 2);
    assert!(fl.is_empty());
    // allowed -> push op, return 0.
    assert_eq!(fd.op_flip_in_place_test(op, &mut fl, true), 0);
    assert_eq!(fl, vec![op]);
}

#[test]
fn op_flip_in_place_test_less_const_first_normalizes() {
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_INT_LESS);
    // in0 is a constant -> return 0; otherwise 1.
    let cspace = Rc::clone(fd.get_arch().manage().get_space(0).unwrap());
    let cvn = fd.vbank_mut().create(4, Address::new(cspace, 5), dt(4));
    fd.op_set_input(op, cvn, 0).unwrap();
    let mut fl = Vec::new();
    assert_eq!(fd.op_flip_in_place_test(op, &mut fl, false), 0);
    assert_eq!(fl, vec![op]);
}

// --- scans --------------------------------------------------------------------

#[test]
fn get_first_return_op_skips_dead_and_halt() {
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    // dead RETURN (never inserted) is skipped.
    let dead_ret = mk_op(&mut fd, 1, 0x100, OpCode::CPUI_RETURN);
    // halt RETURN is skipped.
    let halt_ret = mk_op(&mut fd, 1, 0x110, OpCode::CPUI_RETURN);
    fd.op_insert(halt_ret, bl, None);
    fd.op_mark_halt(halt_ret, pcodeop_flags::halt).unwrap();
    // a live, non-halt RETURN is returned.
    let good_ret = mk_op(&mut fd, 1, 0x120, OpCode::CPUI_RETURN);
    fd.op_insert(good_ret, bl, None);
    let _ = dead_ret;
    assert_eq!(fd.get_first_return_op(), Some(good_ret));
}

#[test]
fn find_primary_branch_picks_expected() {
    let mut fd = build_fd();
    let copy = mk_op(&mut fd, 0, 0x100, OpCode::CPUI_COPY);
    let call = mk_op(&mut fd, 1, 0x110, OpCode::CPUI_CALL);
    let ret = mk_op(&mut fd, 1, 0x120, OpCode::CPUI_RETURN);
    let ops = vec![copy, call, ret];
    // findcall -> the CALL.
    assert_eq!(fd.find_primary_branch(&ops, false, true, false), Some(call));
    // findreturn -> the RETURN.
    assert_eq!(fd.find_primary_branch(&ops, false, false, true), Some(ret));
    // none requested -> None.
    assert_eq!(fd.find_primary_branch(&ops, false, false, false), None);
}

// --- control-flow walks -------------------------------------------------------

#[test]
fn op_previous_and_next_within_block() {
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let a = mk_op(&mut fd, 0, 0x100, OpCode::CPUI_COPY);
    let b = mk_op(&mut fd, 0, 0x110, OpCode::CPUI_COPY);
    fd.op_insert(a, bl, None);
    fd.op_insert(b, bl, None);
    assert_eq!(fd.op_previous_op(b), Some(a));
    assert_eq!(fd.op_previous_op(a), None);
    // single-out flow is needed for next across blocks; within the block, nextOp
    // of `a` is `b`.
    assert_eq!(fd.op_next_op(a), Some(b));
    // `b` is last in the only block (no out edges) -> next is None.
    assert_eq!(fd.op_next_op(b), None);
}

#[test]
fn op_target_finds_instruction_start_in_deadlist() {
    let mut fd = build_fd();
    // dead ops in creation order: start(startmark), mid, tail.  target() of tail
    // walks back to the startmark op.
    let start = mk_op(&mut fd, 0, 0x100, OpCode::CPUI_COPY);
    fd.obank_mut().get_mut(start).unwrap().set_flag(pcodeop_flags::startmark);
    let mid = mk_op(&mut fd, 0, 0x104, OpCode::CPUI_COPY);
    let tail = mk_op(&mut fd, 0, 0x108, OpCode::CPUI_COPY);
    assert_eq!(fd.op_target(tail), start);
    assert_eq!(fd.op_target(mid), start);
    assert_eq!(fd.op_target(start), start);
}

// --- comparison canonicalization / multiply distribution / CSE (helpers) ------

/// Make an op with `inputs` slots, opcode, and an EXPLICIT flag word (the
/// `glb->inst[opc]` opflags the W6 table would supply — set here so eval-type
/// reading guards like `get_eval_type` see the right `binary`/`booloutput` bits).
fn mk_op_flags(
    fd: &mut Funcdata,
    inputs: int4,
    off: u64,
    opc: OpCode,
    flags: kuna_base::types::uint4,
) -> OpId {
    let ram = ram_space(fd);
    let op = fd.new_op(inputs, Address::new(ram, off));
    fd.obank_mut().change_opcode(op, TypeOp::new(opc, flags, format!("{opc:?}")));
    op
}

/// Attach a fresh output Varnode (at `off`, size 4) to an op via op_set_output.
fn give_out(fd: &mut Funcdata, op: OpId, off: u64) -> VarnodeId {
    let ram = ram_space(fd);
    let vn = fd.new_varnode(4, &Address::new(ram, off), Some(dt(4)));
    fd.op_set_output(op, vn).unwrap();
    op_out(fd, op)
}

fn op_out(fd: &Funcdata, op: OpId) -> VarnodeId {
    fd.obank().get(op).unwrap().get_out().unwrap()
}

/// Make a non-free (function-input) Varnode at (ram off, size 4) so it may carry
/// multiple descendants and is not `isFree()`.
fn mk_input(fd: &mut Funcdata, off: u64) -> VarnodeId {
    let vn = mk_vn(fd, off);
    fd.vbank_mut()
        .set_input(vn, &mut |_: &mut crate::varnode::VarnodeBank, _, _| Ok(()))
        .unwrap()
}

#[test]
fn replace_lessequal_rewrites_x_le_c() {
    // `x <= 5` (unsigned, const in slot 1) => `x < 6`.
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_INT_LESSEQUAL);
    let x = mk_vn(&mut fd, 0x10);
    let c = fd.new_constant(4, 5);
    fd.op_set_input(op, x, 0).unwrap();
    fd.op_set_input(op, c, 1).unwrap();
    let _o = give_out(&mut fd, op, 0x40);
    assert!(fd.replace_lessequal(op).unwrap(), "rewrites");
    assert_eq!(fd.obank().get(op).unwrap().code(), OpCode::CPUI_INT_LESS);
    let newc = fd.obank().get(op).unwrap().get_in(1).unwrap();
    assert_eq!(fd.vbank().get(newc).unwrap().get_offset(), 6, "c+1");
    assert!(fd.obank().get(op).unwrap().is_canonical_lessequal(), "provenance recorded");
}

#[test]
fn replace_lessequal_keeps_a_pointer_constant() {
    for meta in [type_metatype::TYPE_PTR, type_metatype::TYPE_UINT] {
        let mut fd = build_fd();
        let op = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_INT_LESSEQUAL);
        let x = mk_vn(&mut fd, 0x10);
        let c = fd.new_constant(4, 5);
        fd.vbank_mut().get_mut(c).unwrap().update_type(Rc::new(Datatype::new(4, meta)));
        fd.op_set_input(op, c, 0).unwrap();
        fd.op_set_input(op, x, 1).unwrap();
        assert!(fd.replace_lessequal(op).unwrap());
        let newc = fd.vbank().get(fd.obank().get(op).unwrap().get_in(0).unwrap()).unwrap();
        assert_eq!(newc.get_offset(), 4);
        assert_eq!(newc.get_type().get_metatype() == type_metatype::TYPE_PTR, meta == type_metatype::TYPE_PTR);
    }
}

#[test]
fn replace_lessequal_declines_non_constant() {
    // Neither operand constant => no replacement.
    let mut fd = build_fd();
    let op = mk_op(&mut fd, 2, 0x100, OpCode::CPUI_INT_LESSEQUAL);
    let a = mk_vn(&mut fd, 0x10);
    let b = mk_vn(&mut fd, 0x20);
    fd.op_set_input(op, a, 0).unwrap();
    fd.op_set_input(op, b, 1).unwrap();
    assert!(!fd.replace_lessequal(op).unwrap());
    assert_eq!(fd.obank().get(op).unwrap().code(), OpCode::CPUI_INT_LESSEQUAL);
}

#[test]
fn distribute_int_mult_add_distributes_coeff() {
    // op = (x + 7) * 3  with addop = INT_ADD(x, #7).  After distribution:
    //   op becomes INT_ADD; in0 = (x*3) [new INT_MULT], in1 = #21 (=3*7).
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let x = mk_input(&mut fd, 0x10);
    // addop = INT_ADD(x, #7) with a written output.
    let addop = mk_op_flags(&mut fd, 2, 0x100, OpCode::CPUI_INT_ADD, pcodeop_flags::binary);
    let c7 = fd.new_constant(4, 7);
    fd.op_set_input(addop, x, 0).unwrap();
    fd.op_set_input(addop, c7, 1).unwrap();
    let addout = give_out(&mut fd, addop, 0x40);
    fd.op_insert(addop, bl, None);
    // op = INT_MULT(addout, #3).
    let op = mk_op_flags(&mut fd, 2, 0x104, OpCode::CPUI_INT_MULT, pcodeop_flags::binary);
    let c3 = fd.new_constant(4, 3);
    fd.op_set_input(op, addout, 0).unwrap();
    fd.op_set_input(op, c3, 1).unwrap();
    let _out = give_out(&mut fd, op, 0x44);
    fd.op_insert(op, bl, None);

    assert!(fd.distribute_int_mult_add(op).unwrap(), "distributes");
    // op is now INT_ADD.
    assert_eq!(fd.obank().get(op).unwrap().code(), OpCode::CPUI_INT_ADD);
    // in1 became constant 3*7 = 21.
    let in1 = fd.obank().get(op).unwrap().get_in(1).unwrap();
    assert!(fd.vbank().get(in1).unwrap().is_constant());
    assert_eq!(fd.vbank().get(in1).unwrap().get_offset(), 21);
    // in0 is the output of a new INT_MULT(x, #3).
    let in0 = fd.obank().get(op).unwrap().get_in(0).unwrap();
    let multop = fd.vbank().get(in0).unwrap().get_def().unwrap();
    assert_eq!(fd.obank().get(multop).unwrap().code(), OpCode::CPUI_INT_MULT);
    assert_eq!(fd.obank().get(multop).unwrap().get_in(0), Some(x));
    let mc = fd.obank().get(multop).unwrap().get_in(1).unwrap();
    assert_eq!(fd.vbank().get(mc).unwrap().get_offset(), 3, "coefficient");
}

#[test]
fn cse_eliminate_list_collapses_same_block_match() {
    // Two identical INT_ADD(x, #1) ops in the same block; cseEliminateList keeps
    // the earlier one (lower seq order) and destroys the later, recording the
    // survivor's output.  The heritaged predicate returns true for both outputs.
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let x = mk_input(&mut fd, 0x10);
    let bin = pcodeop_flags::binary;
    // op1 = INT_ADD(x, #1).
    let op1 = mk_op_flags(&mut fd, 2, 0x100, OpCode::CPUI_INT_ADD, bin);
    let c1a = fd.new_constant(4, 1);
    fd.op_set_input(op1, x, 0).unwrap();
    fd.op_set_input(op1, c1a, 1).unwrap();
    let out1 = give_out(&mut fd, op1, 0x40);
    fd.op_insert(op1, bl, None);
    // op2 = INT_ADD(x, #1) (a separate but functionally identical op).
    let op2 = mk_op_flags(&mut fd, 2, 0x104, OpCode::CPUI_INT_ADD, bin);
    let c1b = fd.new_constant(4, 1);
    fd.op_set_input(op2, x, 0).unwrap();
    fd.op_set_input(op2, c1b, 1).unwrap();
    let out2 = give_out(&mut fd, op2, 0x44);
    fd.op_insert(op2, bl, None);

    // Build the (hash, op) list the rule would (both hashes equal -> CSE match).
    let h1 = crate::op::get_cse_hash(fd.obank().get(op1).unwrap(), fd.vbank());
    let h2 = crate::op::get_cse_hash(fd.obank().get(op2).unwrap(), fd.vbank());
    assert_eq!(h1, h2, "identical ops hash equal");
    assert_ne!(h1, 0, "INT_ADD is cse-hashable");
    let mut list = vec![(h1, op1), (h2, op2)];
    let mut outlist: Vec<VarnodeId> = Vec::new();
    fd.cse_eliminate_list(&mut list, &mut outlist, |_, _| true).unwrap();

    // op1 (earlier seq) survives; op2 is destroyed; its readers (none) repointed.
    assert_eq!(outlist, vec![out1], "survivor output recorded");
    assert!(fd.obank().get(op2).unwrap().is_dead(), "duplicate op destroyed");
    assert!(!fd.obank().get(op1).unwrap().is_dead(), "dominator survives");
    // out2 was fully freed by op_destroy -> destroyVarnode (C++ opDestroy frees
    // the output Varnode, not merely unsets it), so it is gone from the bank.
    assert!(fd.vbank().get(out2).is_none(), "destroyed op output is freed");
}

#[test]
fn cse_eliminate_list_leaves_an_op_listed_twice() {
    // `x s>> x`: a walk of x's readers lists the one op twice.
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let x = mk_input(&mut fd, 0x10);
    let op = mk_op_flags(&mut fd, 2, 0x100, OpCode::CPUI_INT_SRIGHT, pcodeop_flags::binary);
    fd.op_set_input(op, x, 0).unwrap();
    fd.op_set_input(op, x, 1).unwrap();
    give_out(&mut fd, op, 0x40);
    fd.op_insert(op, bl, None);
    let hash = crate::op::get_cse_hash(fd.obank().get(op).unwrap(), fd.vbank());
    assert_ne!(hash, 0);
    let mut outlist: Vec<VarnodeId> = Vec::new();
    fd.cse_eliminate_list(&mut [(hash, op), (hash, op)], &mut outlist, |_, _| true).unwrap();
    assert!(outlist.is_empty(), "no change to report");
    assert!(!fd.obank().get(op).unwrap().is_dead());
}

#[test]
fn cse_eliminate_list_respects_heritaged_predicate() {
    // Same two matching ops, but the heritaged predicate is false -> no elimination.
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let x = mk_input(&mut fd, 0x10);
    let bin = pcodeop_flags::binary;
    let op1 = mk_op_flags(&mut fd, 2, 0x100, OpCode::CPUI_INT_ADD, bin);
    let c1a = fd.new_constant(4, 1);
    fd.op_set_input(op1, x, 0).unwrap();
    fd.op_set_input(op1, c1a, 1).unwrap();
    let _out1 = give_out(&mut fd, op1, 0x40);
    fd.op_insert(op1, bl, None);
    let op2 = mk_op_flags(&mut fd, 2, 0x104, OpCode::CPUI_INT_ADD, bin);
    let c1b = fd.new_constant(4, 1);
    fd.op_set_input(op2, x, 0).unwrap();
    fd.op_set_input(op2, c1b, 1).unwrap();
    let _out2 = give_out(&mut fd, op2, 0x44);
    fd.op_insert(op2, bl, None);

    let h = crate::op::get_cse_hash(fd.obank().get(op1).unwrap(), fd.vbank());
    let mut list = vec![(h, op1), (h, op2)];
    let mut outlist: Vec<VarnodeId> = Vec::new();
    fd.cse_eliminate_list(&mut list, &mut outlist, |_, _| false).unwrap();
    assert!(outlist.is_empty(), "no elimination when outputs are not heritaged");
    assert!(!fd.obank().get(op2).unwrap().is_dead(), "duplicate survives");
}

#[test]
fn cse_eliminate_list_stable_order_pairs_disjoint_after_elimination() {
    // One hash group of 70 identical ops in one block, kept in descend order by
    // the stable hash sort.  The scan pairs consecutive positions
    // (0,1),(1,2),...; after (0,1) destroys op1, the (1,2) pair sees a dead op
    // and skips, so the effective merges are the disjoint pairs (0,1),(2,3),
    // ...: every odd-indexed op is destroyed and every even-indexed op keeps
    // its output.  The stable ordering must reproduce this exactly.
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let x = mk_input(&mut fd, 0x10);
    let bin = pcodeop_flags::binary;
    let n = 70usize;
    let c1 = fd.new_constant(4, 1);
    let mut ops = Vec::with_capacity(n);
    let mut outs = Vec::with_capacity(n);
    for i in 0..n {
        let op = mk_op_flags(
            &mut fd,
            2,
            0x100 + (i as u64) * 4,
            OpCode::CPUI_INT_ADD,
            bin,
        );
        fd.op_set_input(op, x, 0).unwrap();
        fd.op_set_input(op, c1, 1).unwrap();
        let out = give_out(&mut fd, op, 0x40 + (i as u64) * 8);
        fd.op_insert(op, bl, None);
        ops.push(op);
        outs.push(out);
    }
    let h = crate::op::get_cse_hash(fd.obank().get(ops[0]).unwrap(), fd.vbank());
    let mut list: Vec<(kuna_base::types::uintm, OpId)> = ops.iter().map(|o| (h, *o)).collect();
    let mut outlist: Vec<VarnodeId> = Vec::new();
    fd.cse_eliminate_list(&mut list, &mut outlist, |_, _| true).unwrap();

    assert_eq!(outlist.len(), n / 2, "one merge per disjoint pair");
    for i in 0..n {
        let dead = fd.obank().get(ops[i]).unwrap().is_dead();
        if i % 2 == 1 {
            assert!(dead, "odd op {i} is the duplicate destroyed by its even predecessor");
        } else {
            assert!(!dead, "even op {i} survives as the pair representative");
            assert_eq!(outlist[i / 2], outs[i]);
        }
    }
}

// --- op_is_moveable (for-loop reroll support; PcodeOp::isMoveable, op.cc:201) ---

#[test]
fn cse_dirty_generation_tracks_group_content() {
    // RuleSelectCse memoizes each (in0, opcode) sibling group by the root
    // varnode's dirty_gen.  The generation must move on every change that can
    // alter the group's hash list: descend edges, any input rewrite, and an
    // opcode change.  Replacing in0 dirties both the old and the new root.
    let mut fd = build_fd();
    fd.start_rule_pass(8);
    let root = mk_input(&mut fd, 0x10);
    let other = mk_input(&mut fd, 0x20);
    let op = mk_op_flags(
        &mut fd,
        2,
        0x100,
        OpCode::CPUI_SUBPIECE,
        pcodeop_flags::binary,
    );

    let g0 = fd.vbank().dirty_gen(root);
    fd.op_set_input(op, root, 0).unwrap();
    assert!(fd.vbank().dirty_gen(root) > g0, "in0 edge bumps root");

    let before = fd.vbank().dirty_gen(root);
    fd.op_set_input(op, other, 1).unwrap();
    assert!(
        fd.vbank().dirty_gen(root) > before,
        "non-root input change dirties the in0 group root"
    );

    let before = fd.vbank().dirty_gen(root);
    fd.op_set_opcode_code(op, OpCode::CPUI_INT_SRIGHT);
    assert!(fd.vbank().dirty_gen(root) > before, "opcode change dirties root");

    let newroot = mk_input(&mut fd, 0x30);
    let old_before = fd.vbank().dirty_gen(root);
    let new_before = fd.vbank().dirty_gen(newroot);
    fd.op_set_input(op, newroot, 0).unwrap();
    assert!(fd.vbank().dirty_gen(root) > old_before, "old in0 loses the op");
    assert!(fd.vbank().dirty_gen(newroot) > new_before, "new in0 gains the op");
}

#[test]
fn every_change_to_an_op_advances_its_first_input() {
    // A declined subvariable trace (option `rulecache`) checks an op it read by
    // the generation of the op's first input alone.
    let mut fd = build_fd();
    let (a, b) = (mk_input(&mut fd, 0x10), mk_input(&mut fd, 0x20));
    let op = mk_op_flags(&mut fd, 2, 0x100, OpCode::CPUI_INT_ADD, pcodeop_flags::binary);
    fd.op_set_input(op, a, 0).unwrap();
    fd.op_set_input(op, b, 1).unwrap();
    let before = fd.vbank().dirty_gen(a);
    fd.op_set_opcode_code(op, OpCode::CPUI_INT_AND);
    assert_eq!(fd.vbank().dirty_gen(a), before, "a short pool run counts nothing");

    fd.start_rule_pass(8);
    fn moves(fd: &mut Funcdata, first: VarnodeId, what: &str, change: impl FnOnce(&mut Funcdata)) {
        let before = fd.vbank().dirty_gen(first);
        change(fd);
        assert!(fd.vbank().dirty_gen(first) > before, "{what}");
    }
    moves(&mut fd, a, "new unique output", |fd| {
        fd.new_unique_out(4, op).unwrap();
    });
    moves(&mut fd, a, "output removed", |fd| fd.op_unset_output(op));
    moves(&mut fd, a, "new output", |fd| {
        let addr = Address::new(ram_space(fd), 0x40);
        fd.new_varnode_out(4, &addr, op).unwrap();
    });
    moves(&mut fd, a, "output destroyed", |fd| {
        let out = op_out(fd, op);
        fd.destroy_varnode(out).unwrap();
    });
    moves(&mut fd, a, "later input removed", |fd| fd.op_remove_input(op, 1));
    moves(&mut fd, a, "later input inserted", |fd| fd.op_insert_input(op, b, 1).unwrap());
    moves(&mut fd, a, "inputs swapped", |fd| fd.op_swap_input(op, 0, 1));
    moves(&mut fd, b, "inputs swapped back", |fd| fd.op_swap_input(op, 0, 1));

    // Linking an input can fail after the op has changed.
    let free = mk_vn(&mut fd, 0x30);
    let reader = mk_op(&mut fd, 1, 0x104, OpCode::CPUI_COPY);
    fd.op_set_input(reader, free, 0).unwrap();
    moves(&mut fd, a, "failed replacement", |fd| assert!(fd.op_set_input(op, free, 1).is_err()));
    moves(&mut fd, a, "failed insertion", |fd| assert!(fd.op_insert_input(op, free, 1).is_err()));

    let read = mk_op_flags(&mut fd, 2, 0x108, OpCode::CPUI_INT_ADD, pcodeop_flags::binary);
    let later = mk_input(&mut fd, 0x50);
    fd.op_set_input(read, a, 0).unwrap();
    fd.op_set_input(read, later, 1).unwrap();
    moves(&mut fd, a, "later input destroyed", |fd| fd.destroy_varnode(later).unwrap());
}

#[test]
fn cse_dirty_generation_tracks_output_and_slot0_renumber() {
    let mut fd = build_fd();
    fd.start_rule_pass(8);
    let a = mk_input(&mut fd, 0x10);
    let b = mk_input(&mut fd, 0x20);
    let op = mk_op_flags(
        &mut fd,
        2,
        0x100,
        OpCode::CPUI_SUBPIECE,
        pcodeop_flags::binary,
    );
    fd.op_set_input(op, a, 0).unwrap();
    fd.op_set_input(op, b, 1).unwrap();

    // Attaching the output (whose size feeds the CSE hash) dirties the root.
    let before = fd.vbank().dirty_gen(a);
    let out = give_out(&mut fd, op, 0x40);
    assert!(fd.vbank().dirty_gen(a) > before, "output attach bumps root");

    // Replacing the output also dirties the root.
    let before = fd.vbank().dirty_gen(a);
    let out2 = fd.new_varnode(4, &Address::new(ram_space(&fd), 0x48), Some(dt(4)));
    fd.op_set_output(op, out2).unwrap();
    assert!(fd.vbank().dirty_gen(a) > before, "output replace bumps root");
    assert_ne!(out, out2);

    // Removing slot 0 shifts b into in0: both the old root a (descend erase)
    // and the new root b (renumber) must move.
    let a_before = fd.vbank().dirty_gen(a);
    let b_before = fd.vbank().dirty_gen(b);
    fd.op_remove_input(op, 0);
    assert_eq!(fd.obank().get(op).unwrap().get_in(0), Some(b));
    assert!(fd.vbank().dirty_gen(a) > a_before, "removed root invalidated");
    assert!(fd.vbank().dirty_gen(b) > b_before, "shifted-in root invalidated");

    // Inserting at slot 0 displaces b (now slot 1); b's group must move and the
    // freshly inserted root is covered by its descend add.
    let c = mk_input(&mut fd, 0x50);
    let b_before = fd.vbank().dirty_gen(b);
    let c_before = fd.vbank().dirty_gen(c);
    fd.op_insert_input(op, c, 0).unwrap();
    assert_eq!(fd.obank().get(op).unwrap().get_in(0), Some(c));
    assert!(fd.vbank().dirty_gen(b) > b_before, "displaced root invalidated");
    assert!(fd.vbank().dirty_gen(c) > c_before, "inserted root invalidated");
}

#[test]
fn op_is_moveable_identity_is_true() {
    // this == point: no movement necessary.
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let bin = pcodeop_flags::binary;
    let op = mk_op_flags(&mut fd, 2, 0x100, OpCode::CPUI_INT_ADD, bin);
    let x = mk_input(&mut fd, 0x10);
    let c = fd.new_constant(4, 1);
    fd.op_set_input(op, x, 0).unwrap();
    fd.op_set_input(op, c, 1).unwrap();
    let _ = give_out(&mut fd, op, 0x40);
    fd.op_insert_end(op, bl);
    assert!(fd.op_is_moveable(op, op));
}

#[test]
fn op_is_moveable_special_store_is_not_moveable() {
    // A STORE is a special op (not LOAD) -> never moveable.
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let special = pcodeop_flags::special;
    let store = mk_op_flags(&mut fd, 3, 0x100, OpCode::CPUI_STORE, special);
    let point = mk_op_flags(&mut fd, 2, 0x104, OpCode::CPUI_INT_ADD, pcodeop_flags::binary);
    fd.op_insert_end(store, bl);
    fd.op_insert_end(point, bl);
    assert!(!fd.op_is_moveable(store, point), "special STORE is not moveable");
}

#[test]
fn op_is_moveable_cross_block_is_false() {
    // this and point in different blocks -> not moveable.
    let mut fd = build_fd();
    let bl1 = mk_block(&mut fd);
    let bl2 = mk_block(&mut fd);
    let bin = pcodeop_flags::binary;
    let a = mk_op_flags(&mut fd, 2, 0x100, OpCode::CPUI_INT_ADD, bin);
    let b = mk_op_flags(&mut fd, 2, 0x104, OpCode::CPUI_INT_ADD, bin);
    let _ = give_out(&mut fd, a, 0x40);
    let _ = give_out(&mut fd, b, 0x44);
    fd.op_insert_end(a, bl1);
    fd.op_insert_end(b, bl2);
    assert!(!fd.op_is_moveable(a, b), "ops in different blocks are not moveable");
}

#[test]
fn op_is_moveable_simple_forward_move_ok() {
    // Two independent normal ops in the same block: the first can move to after
    // the second (no reader of the first's output lies before the point).
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let bin = pcodeop_flags::binary;
    let x = mk_input(&mut fd, 0x10);
    let op_a = mk_op_flags(&mut fd, 2, 0x100, OpCode::CPUI_INT_ADD, bin);
    let ca = fd.new_constant(4, 1);
    fd.op_set_input(op_a, x, 0).unwrap();
    fd.op_set_input(op_a, ca, 1).unwrap();
    let _ = give_out(&mut fd, op_a, 0x40);
    fd.op_insert_end(op_a, bl);
    let op_b = mk_op_flags(&mut fd, 2, 0x104, OpCode::CPUI_INT_ADD, bin);
    let cb = fd.new_constant(4, 2);
    fd.op_set_input(op_b, x, 0).unwrap();
    fd.op_set_input(op_b, cb, 1).unwrap();
    let _ = give_out(&mut fd, op_b, 0x44);
    fd.op_insert_end(op_b, bl);
    assert!(fd.op_is_moveable(op_a, op_b), "independent normal op moves past another");
}

#[test]
fn op_is_moveable_blocked_when_output_read_before_point() {
    // op_a's output is read by op_b (which sits before `point`): op_a cannot move
    // past its own reader.
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let bin = pcodeop_flags::binary;
    let x = mk_input(&mut fd, 0x10);
    let op_a = mk_op_flags(&mut fd, 2, 0x100, OpCode::CPUI_INT_ADD, bin);
    let ca = fd.new_constant(4, 1);
    fd.op_set_input(op_a, x, 0).unwrap();
    fd.op_set_input(op_a, ca, 1).unwrap();
    let out_a = give_out(&mut fd, op_a, 0x40);
    fd.op_insert_end(op_a, bl);
    // op_b reads out_a.
    let op_b = mk_op_flags(&mut fd, 2, 0x104, OpCode::CPUI_INT_ADD, bin);
    let cb = fd.new_constant(4, 2);
    fd.op_set_input(op_b, out_a, 0).unwrap();
    fd.op_set_input(op_b, cb, 1).unwrap();
    let _ = give_out(&mut fd, op_b, 0x44);
    fd.op_insert_end(op_b, bl);
    // point is op_b; op_a's output is read at op_b (order <= point) -> not moveable.
    assert!(!fd.op_is_moveable(op_a, op_b), "cannot move past a reader of own output");
}

// --- VERIFIER adversarial tests for op_is_moveable -----------------------------
// These exercise op_is_moveable branches the 5 above leave uncovered:
// the LOAD `movingLoad` special path (op.cc:206-211 + the STORE/LOAD restriction
// arms at 252-265), and the run-off-block-end bail the Rust port added for the
// C++ do-while that has no terminating guard (op.cc:247-292).

// Helper: a 2-input INT_ADD `x + c` with an output at `out_off`, fully wired.
fn mk_add(fd: &mut Funcdata, off: u64, x: VarnodeId, cval: u64, out_off: u64) -> OpId {
    let op = mk_op_flags(fd, 2, off, OpCode::CPUI_INT_ADD, pcodeop_flags::binary);
    let c = fd.new_constant(4, cval);
    fd.op_set_input(op, x, 0).unwrap();
    fd.op_set_input(op, c, 1).unwrap();
    let _ = give_out(fd, op, out_off);
    op
}

#[test]
fn vfy_op_is_moveable_load_is_special_but_allowed() {
    // C++ op.cc:206-211: a LOAD is special, but `movingLoad=true` lets it move
    // (unlike STORE which returns false). With a non-addr-tied output and a
    // benign normal op as the move point, the LOAD is moveable.
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let special = pcodeop_flags::special;
    let ptr = mk_input(&mut fd, 0x10);
    let load = mk_op_flags(&mut fd, 2, 0x100, OpCode::CPUI_LOAD, special);
    let spc = fd.new_constant(4, 0); // space-id annotation slot 0
    fd.op_set_input(load, spc, 0).unwrap();
    fd.op_set_input(load, ptr, 1).unwrap();
    let _ = give_out(&mut fd, load, 0x40); // plain (not addr-tied) output
    fd.op_insert_end(load, bl);
    // A benign normal op as the move point (no STORE/CALL between).
    let x = mk_input(&mut fd, 0x14);
    let point = mk_add(&mut fd, 0x104, x, 2, 0x44);
    fd.op_insert_end(point, bl);
    assert!(
        fd.op_is_moveable(load, point),
        "a LOAD (movingLoad) with non-tied output is moveable past a benign op"
    );
}

#[test]
fn vfy_moving_load_blocked_by_intervening_store() {
    // C++ op.cc:257-259: when movingLoad is set and a STORE lies between `this`
    // and `point`, the move is rejected (a LOAD must not be reordered past a
    // STORE).  This tests STORE-as-obstacle for a moving LOAD.
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let special = pcodeop_flags::special;
    let ptr = mk_input(&mut fd, 0x10);
    let load = mk_op_flags(&mut fd, 2, 0x100, OpCode::CPUI_LOAD, special);
    let spc = fd.new_constant(4, 0);
    fd.op_set_input(load, spc, 0).unwrap();
    fd.op_set_input(load, ptr, 1).unwrap();
    let _ = give_out(&mut fd, load, 0x40);
    fd.op_insert_end(load, bl);
    // Intervening STORE (special, 3 inputs, no output).
    let store = mk_op_flags(&mut fd, 3, 0x104, OpCode::CPUI_STORE, special);
    let spc2 = fd.new_constant(4, 0);
    let dval = mk_input(&mut fd, 0x18);
    fd.op_set_input(store, spc2, 0).unwrap();
    fd.op_set_input(store, ptr, 1).unwrap();
    fd.op_set_input(store, dval, 2).unwrap();
    fd.op_insert_end(store, bl);
    // Move point after the STORE.
    let x = mk_input(&mut fd, 0x14);
    let point = mk_add(&mut fd, 0x108, x, 2, 0x44);
    fd.op_insert_end(point, bl);
    assert!(!fd.op_is_moveable(load, point), "a moving LOAD cannot cross a STORE");
}

#[test]
fn vfy_op_is_moveable_point_must_follow_this() {
    // The Rust port replaced the C++ do-while (op.cc:247-292, which derefs past
    // end() if `point` precedes `this` — UB) with a `None => return false` bail
    // when the block-op walk runs off the end before reaching `point`. Pin that
    // bail: with `point` placed BEFORE `this` in the block, the forward walk
    // never reaches it, so the op is reported not-moveable (no panic, no UB).
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let x = mk_input(&mut fd, 0x10);
    // point is inserted FIRST (earlier in the block) ...
    let point = mk_add(&mut fd, 0x100, x, 1, 0x40);
    fd.op_insert_end(point, bl);
    // ... `this` op is inserted AFTER point.
    let this_op = mk_add(&mut fd, 0x104, x, 2, 0x44);
    fd.op_insert_end(this_op, bl);
    assert!(
        !fd.op_is_moveable(this_op, point),
        "forward walk that never reaches an earlier point bails to false (no UB)"
    );
}

// --- VERIFIER (w10-forloop-reroll) adversarial tests -------------------------
// The 5 porter unit tests + 3 porter "vfy_*" tests above cover: identity,
// special-STORE reject, cross-block reject, simple forward move, reader-before-
// point reject, the movingLoad allow path, moving-LOAD-blocked-by-STORE, and the
// run-off-end bail.  The op.cc:251-278 special-op SWITCH arms reached while
// scanning forward from `this` to `point` are otherwise UNCOVERED.  These pin
// the three remaining arms of that switch on a *normal* op crossing an
// intervening special op (movingLoad=false, no tied list):
//   * CPUI_INDIRECT/SEGMENTOP/CPOOLREF -> let through (op.cc:267-270, `break`),
//   * CPUI_CALL/CALLIND/NEW            -> allowed iff crossCalls (op.cc:271-275),
//   * default special op (e.g. CALLOTHER) -> reject (op.cc:276-277).

#[test]
fn vfy_w10_forloop_normal_op_crosses_indirect_lets_through() {
    // op.cc:267-270: an INDIRECT (special) between `this` and `point` is in the
    // explicit let-through set.  A benign normal op (non-tied out, const inputs)
    // is moveable across it.
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let x = mk_input(&mut fd, 0x10);
    let this_op = mk_add(&mut fd, 0x100, x, 1, 0x40);
    fd.op_insert_end(this_op, bl);
    // Intervening INDIRECT (special, 2 inputs, with an unrelated output).
    let indirect = mk_op_flags(&mut fd, 2, 0x104, OpCode::CPUI_INDIRECT, pcodeop_flags::special);
    let iv = mk_input(&mut fd, 0x18);
    let iarg = fd.new_constant(4, 0);
    fd.op_set_input(indirect, iv, 0).unwrap();
    fd.op_set_input(indirect, iarg, 1).unwrap();
    let _ = give_out(&mut fd, indirect, 0x50);
    fd.op_insert_end(indirect, bl);
    // Move point after the INDIRECT.
    let y = mk_input(&mut fd, 0x14);
    let point = mk_add(&mut fd, 0x108, y, 2, 0x44);
    fd.op_insert_end(point, bl);
    assert!(
        fd.op_is_moveable(this_op, point),
        "a normal op crosses an INDIRECT (the op.cc let-through set)"
    );
}

#[test]
fn vfy_w10_forloop_normal_op_crosses_call_when_crosscalls() {
    // op.cc:271-275: a CALL between `this` and `point` is allowed ONLY if
    // crossCalls is set.  For a normal op whose output and all inputs are
    // neither addr-tied nor persist (op.cc:227-238) crossCalls is TRUE, so the
    // move across the CALL is permitted.  This pins the permissive cross-call
    // arm (the porter's tests never cross a CALL).
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let x = mk_input(&mut fd, 0x10);
    let this_op = mk_add(&mut fd, 0x100, x, 1, 0x40); // non-tied out, const/input inputs
    fd.op_insert_end(this_op, bl);
    // Intervening CALL (special, 1 input target, no output).
    let call = mk_op_flags(&mut fd, 1, 0x104, OpCode::CPUI_CALL, pcodeop_flags::special);
    let target = fd.new_constant(8, 0x400500);
    fd.op_set_input(call, target, 0).unwrap();
    fd.op_insert_end(call, bl);
    let y = mk_input(&mut fd, 0x14);
    let point = mk_add(&mut fd, 0x108, y, 2, 0x44);
    fd.op_insert_end(point, bl);
    assert!(
        fd.op_is_moveable(this_op, point),
        "a fully-untied normal op (crossCalls=true) may cross a CALL"
    );
}

#[test]
fn vfy_w10_forloop_unknown_special_op_blocks_move() {
    // op.cc:276-277 (`default: return false`): a special op NOT in the
    // let-through / LOAD / STORE / CALL set (here CALLOTHER) between `this` and
    // `point` rejects the move outright.  Pins the catch-all reject arm.
    let mut fd = build_fd();
    let bl = mk_block(&mut fd);
    let x = mk_input(&mut fd, 0x10);
    let this_op = mk_add(&mut fd, 0x100, x, 1, 0x40);
    fd.op_insert_end(this_op, bl);
    // Intervening CALLOTHER (special, not in any allowed arm -> default reject).
    let other = mk_op_flags(&mut fd, 1, 0x104, OpCode::CPUI_CALLOTHER, pcodeop_flags::special);
    let sel = fd.new_constant(4, 7);
    fd.op_set_input(other, sel, 0).unwrap();
    fd.op_insert_end(other, bl);
    let y = mk_input(&mut fd, 0x14);
    let point = mk_add(&mut fd, 0x108, y, 2, 0x44);
    fd.op_insert_end(point, bl);
    assert!(
        !fd.op_is_moveable(this_op, point),
        "an unhandled special op (CALLOTHER) in the path blocks the move (default reject)"
    );
}

#[test]
fn read_only_block_queries_keep_their_distinct_orderings() {
    let mut fd = build_fd();
    let block = mk_block(&mut fd);
    let other = mk_block(&mut fd);
    let empty = mk_block(&mut fd);
    let input = mk_vn(&mut fd, 0x100);
    let input = fd.set_input_varnode(input).unwrap();
    let mut ops = Vec::new();
    for (index, (parent, output)) in [(block, true), (block, true), (block, true), (other, true), (block, false)].into_iter().enumerate() {
        let op = mk_op(&mut fd, 1, 0x1000 + index as u64, OpCode::CPUI_COPY);
        fd.op_set_opcode(op, crate::typeop::type_op_for(OpCode::CPUI_COPY));
        if output {
            fd.new_unique_out(4, op).unwrap();
        }
        fd.op_set_input(op, input, 0).unwrap();
        fd.op_insert(op, parent, None);
        ops.push(op);
    }
    for (&op, order) in ops.iter().zip([20, 15, 5, 1, 0]) {
        fd.obank_mut().get_mut(op).unwrap().set_order(order);
    }
    let flags: Vec<_> = fd.vbank().iter_loc().map(|id| fd.vbank().get(id).unwrap().get_flags()).collect();
    for _ in 0..3 {
        assert_eq!(fd.cse_find_in_block(ops[0], input, block, None), Some(ops[1]));
        assert_eq!(fd.cse_find_in_block(ops[0], input, block, Some(ops[2])), Some(ops[2]));
        assert_eq!(fd.cse_find_in_block(ops[0], input, block, Some(ops[4])), None);
        assert_eq!(fd.cse_find_in_block(ops[4], input, block, None), None);
        assert_eq!(fd.cse_find_in_block(ops[0], input, other, None), Some(ops[3]));
        assert_eq!(fd.cse_find_in_block(ops[0], input, empty, None), None);
        assert_eq!(fd.block_earliest_use(block, input), Some(ops[4]));
        assert_eq!(fd.block_earliest_use(other, input), Some(ops[3]));
        assert_eq!(fd.block_earliest_use(empty, input), None);
    }
    assert_eq!(flags, fd.vbank().iter_loc().map(|id| fd.vbank().get(id).unwrap().get_flags()).collect::<Vec<_>>());
}

#[test]
fn cse_query_checks_identifiers_before_walking_empty_descendants() {
    let mut fd = build_fd();
    let block = mk_block(&mut fd);
    let input = mk_vn(&mut fd, 0x100);
    let input = fd.set_input_varnode(input).unwrap();
    let op = mk_op(&mut fd, 0, 0x1000, OpCode::CPUI_COPY);
    for (query_op, query_vn, expected) in [
        (OpId::default(), input, "cse_find_in_block: stale op"),
        (op, VarnodeId::default(), "cse_find_in_block: stale vn"),
        (op, input, "cse_find_in_block: stale earliest"),
    ] {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            fd.cse_find_in_block(query_op, query_vn, block, Some(OpId::default()))
        }));
        let panic = result.expect_err("invalid identifiers must still be checked");
        let message = panic.downcast_ref::<String>().map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied()).unwrap();
        assert_eq!(message, expected);
    }
}

#[test]
fn isolated_local_type_lock_follows_its_definition_without_typing_register_reuse() {
    let mut manage = build_manager();
    for (index, name, kind) in [
        (3, "register", spacetype::IPTR_PROCESSOR),
        (4, "stack", spacetype::IPTR_SPACEBASE),
    ] {
        manage
            .insert_space(Rc::new(AddrSpace::new(
                kind,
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
    let types = crate::dtype::TypeFactoryImpl::new();
    types.set_default_alignment_map();
    types.set_max_basetype_size(8);
    let mut arch = ArchContext::new(manage);
    arch.types = Some(Rc::new(types));
    let ram = Rc::clone(arch.manage().get_space_by_name("ram").unwrap());
    let reg = Rc::clone(arch.manage().get_space_by_name("register").unwrap());
    let mut fd = Funcdata::new(
        "func",
        "func",
        Rc::new(arch),
        Address::new(Rc::clone(&ram), 0x1000),
        0,
        0x40,
    )
    .unwrap();
    let storage = Address::new(reg, 0x10);
    let point = Address::new(ram, 0x1010);
    let scope = fd.get_scope_local_mut().unwrap();
    let ct = Rc::new(Datatype::new_with_align(4, 4, type_metatype::TYPE_UINT));
    let symbol = scope
        .add_symbol("local", Rc::clone(&ct), &storage, &point)
        .unwrap();
    scope.set_attribute(symbol, crate::varnode::varnode_flags::typelock);
    scope.set_symbol_isolated(symbol, true);

    let input = fd.new_varnode(4, &storage, None);
    let input = fd.set_input_varnode(input).unwrap();
    assert!(!fd.vbank().get(input).unwrap().is_type_lock());

    let op = mk_op(&mut fd, 1, 0x1010, OpCode::CPUI_COPY);
    let local = fd.new_varnode_out(4, &storage, op).unwrap();
    let local_vn = fd.vbank().get(local).unwrap();
    assert!(local_vn.is_type_lock());
    assert_eq!(local_vn.get_type().get_metatype(), type_metatype::TYPE_UINT);

    let later = mk_op(&mut fd, 1, 0x1020, OpCode::CPUI_COPY);
    let reused = fd.new_varnode_out(4, &storage, later).unwrap();
    assert!(!fd.vbank().get(reused).unwrap().is_type_lock());
    assert_eq!(
        fd.vbank().get(reused).unwrap().get_type().get_metatype(),
        type_metatype::TYPE_UNKNOWN
    );
    assert!(!fd.vbank().get(input).unwrap().is_type_lock());

    let rewritten = mk_op(&mut fd, 1, 0x1030, OpCode::CPUI_COPY);
    fd.op_move_output(rewritten, local).unwrap();
    let moved = fd.obank().get(rewritten).unwrap().get_out().unwrap();
    assert!(fd.vbank().get(moved).unwrap().is_type_lock());
    assert_eq!(
        fd.vbank().get(moved).unwrap().get_type().get_metatype(),
        type_metatype::TYPE_UINT
    );
}

#[test]
fn padding_slices_have_no_storage_to_write() {
    let mut fd = build_fd();
    let ram = ram_space(&fd);
    let constant = Rc::clone(fd.get_arch().manage().get_constant_space().unwrap());
    let op = fd.new_op(1, Address::new(ram, 0x100));
    let out = fd.new_varnode_out(4, &Address::new(constant.clone(), 0), op).unwrap();
    let written = fd.vbank().get(out).unwrap();
    assert!(!written.is_constant(), "a padding slice output gets temporary storage");
    assert!(written.get_space().get_type() == spacetype::IPTR_INTERNAL);
    assert_eq!(fd.obank().get(op).unwrap().get_out(), Some(out));
    let zero = fd.new_varnode(4, &Address::new(constant, 0), None);
    assert!(fd.op_set_output(op, zero).is_err(), "a constant is never an op output");
    assert_eq!(fd.obank().get(op).unwrap().get_out(), Some(out));
}
