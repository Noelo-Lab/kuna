use super::*;
use crate::context::ArchContext;
use kuna_base::space::{
    addrspace_flags, AddrSpaceManager, ConstantSpace, IopSpace, SpacebaseSpace, UniqueSpace, VarnodeStorage,
};

fn frame(word_size: u32, big_endian: bool) -> (Funcdata, Rc<AddrSpace>, VarnodeId) {
    let mut manager = AddrSpaceManager::new();
    manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manager.insert_space(Rc::new(UniqueSpace::new(1, 0, big_endian))).unwrap();
    let ram = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR, "ram", big_endian, 4, word_size, 2, addrspace_flags::hasphysical, 1, 1,
    ));
    manager.insert_space(Rc::clone(&ram)).unwrap();
    manager.insert_space(Rc::new(IopSpace::new(3))).unwrap();
    let register = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", big_endian, 4, 1, 4, 0, 0, 0));
    manager.insert_space(Rc::clone(&register)).unwrap();
    let stack = Rc::new(SpacebaseSpace::new("stack", 5, 4, &ram, 1, true, big_endian));
    let base = VarnodeStorage { space: Some(Rc::clone(&register)), offset: 0, size: 4 };
    manager.add_spacebase_pointer(&stack, &base, 4, true).unwrap();
    manager.insert_space(Rc::clone(&stack)).unwrap();
    let arch = Rc::new(ArchContext::new(manager));
    let mut data = Funcdata::new("f", "f", arch, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap();
    let root = data.bblocks_ref().root.unwrap();
    data.bblocks_mut().new_block_basic(root);
    let sp = data.new_varnode(4, &Address::new(register, 0), None);
    let sp = data.set_input_varnode(sp).unwrap();
    data.vbank_mut().get_mut(sp).unwrap().set_spacebase();
    (data, stack, sp)
}

fn append(data: &mut Funcdata, code: OpCode, inputs: &[VarnodeId]) -> OpId {
    let op = data.new_op(inputs.len() as int4, data.get_address().clone());
    data.op_set_opcode(op, crate::typeop::type_op_for(code));
    for (slot, &input) in inputs.iter().enumerate() {
        data.op_set_input(op, input, slot as int4).unwrap();
    }
    let block = data.bblocks_ref().sub_block(data.bblocks_ref().root.unwrap(), 0).unwrap();
    data.op_insert(op, block, None);
    op
}

fn value(data: &mut Funcdata, code: OpCode, inputs: &[VarnodeId]) -> VarnodeId {
    let op = append(data, code, inputs);
    data.new_unique_out(4, op).unwrap()
}

fn at(data: &mut Funcdata, sp: VarnodeId, step: u64) -> VarnodeId {
    let step = data.new_constant(4, step);
    value(data, OpCode::CPUI_INT_ADD, &[sp, step])
}

fn store(data: &mut Funcdata, stack: &Rc<AddrSpace>, pointer: VarnodeId) -> OpId {
    let space = data.new_constant(4, stack.get_contain().unwrap().get_index() as u64);
    let stored = data.new_constant(4, 9);
    append(data, OpCode::CPUI_STORE, &[space, pointer, stored])
}

fn guard(data: &mut Funcdata, stack: &Rc<AddrSpace>, store: OpId, slot: u64, size: int4) -> OpId {
    data.new_indirect_op(store, &Address::new(Rc::clone(stack), slot), size, crate::op::pcodeop_flags::indirect_store)
}

fn stores_at(data: &Funcdata, stack: &Rc<AddrSpace>, slot: u64, size: int4) -> Vec<(OpId, bool)> {
    MergedFrameStores::default().stores_over(data, &Address::new(Rc::clone(stack), slot), size, &[])
}

/// Only the ranges a merged pointer reaches are guarded, in the units and across
/// the top of the space it counts in.
#[test]
fn a_merged_pointer_reaches_its_own_arms_only() {
    for (word_size, arms, hits, misses) in [
        (1, [0xffff_fff0, 0x20], [0xffff_fff0, 0xffff_fff3, 0xffff_ffed, 0x20], [0xffff_fff4, 0xffff_ffec, 0, 0x24]),
        (2, [0x7fff_fff8, 0x10], [0xffff_fff0, 0xffff_fff3, 0xffff_ffed, 0x20], [0xffff_fff4, 0xffff_ffec, 0, 0x24]),
        (1, [0xffff_fffe, 0x20], [0xffff_fffe, 0, 1, 0x20], [2, 0xffff_fffa, 0x1c, 0x24]),
    ] {
        let (mut data, stack, sp) = frame(word_size, false);
        let [a, b] = arms.map(|step| at(&mut data, sp, step));
        let phi = value(&mut data, OpCode::CPUI_MULTIEQUAL, &[a, b]);
        let st = store(&mut data, &stack, phi);
        for slot in hits {
            assert_eq!(stores_at(&data, &stack, slot, 4), [(st, true)], "word {word_size} slot {slot:x}");
        }
        for slot in misses {
            assert_eq!(stores_at(&data, &stack, slot, 4), [], "word {word_size} slot {slot:x}");
        }
    }
}

/// A guard built on a frame address outlives a pointer that is no longer
/// understood, and goes once every arm is known to lead elsewhere.
#[test]
fn an_unknown_pointer_is_no_proof_that_a_guard_is_wrong() {
    #[derive(Clone, Copy, Debug)]
    enum Then { Slot, OtherSlot, Parameter, Literal, Unlinked, Sum, Product, Created }
    for (then, evidence, kept) in [
        (Then::Slot, true, true),
        (Then::OtherSlot, true, false),
        (Then::Parameter, true, false),
        (Then::Literal, true, false),
        (Then::Unlinked, true, true),
        (Then::Unlinked, false, true),
        (Then::Sum, true, true),
        (Then::Product, true, true),
        (Then::Created, true, true),
        // Nothing but a pending link ever pointed at the frame.
        (Then::Sum, false, false),
        (Then::Product, false, false),
        (Then::Slot, false, true),
    ] {
        let (mut data, stack, sp) = frame(1, false);
        let register = Rc::clone(data.vbank().get(sp).unwrap().get_space());
        let free = data.new_varnode(4, &Address::new(Rc::clone(&register), 0x10), None);
        let slot = at(&mut data, sp, 0x20);
        let pointer = match then {
            Then::Slot => slot,
            Then::OtherSlot => at(&mut data, sp, 0x24),
            Then::Parameter => data.set_input_varnode(free).unwrap(),
            Then::Literal => data.new_constant(4, 0x5000),
            Then::Unlinked => free,
            Then::Sum | Then::Product => {
                let index = data.set_input_varnode(free).unwrap();
                value(&mut data, if matches!(then, Then::Sum) { OpCode::CPUI_INT_ADD } else { OpCode::CPUI_INT_MULT }, &[slot, index])
            }
            Then::Created => {
                let call = append(&mut data, OpCode::CPUI_CALL, &[slot]);
                let made = data.new_indirect_creation(call, &Address::new(register, 0x10), 4, false);
                data.obank().get(made).unwrap().get_out().unwrap()
            }
        };
        let st = store(&mut data, &stack, pointer);
        let indirect = guard(&mut data, &stack, st, 0x20, 4);
        let mut stores = MergedFrameStores::default();
        stores.record(indirect, st, evidence);
        stores.prune(&mut data, &mut []);
        assert_eq!(data.obank().get(indirect).is_some_and(|op| !op.is_dead()), kept, "{then:?} evidence={evidence}");
        assert_eq!(stores.guards.len(), kept as usize);
    }
}

/// A spilled pointer leads where the pointers written to its slot do.
#[test]
fn a_spilled_pointer_reaches_what_its_slot_was_given() {
    let (mut data, stack, sp) = frame(1, false);
    let spill = Address::new(Rc::clone(&stack), 0xffff_ffe0);
    for step in [0x20, 0x30] {
        let pointer = at(&mut data, sp, step);
        let write = append(&mut data, OpCode::CPUI_COPY, &[pointer]);
        data.new_varnode_out(4, &spill, write).unwrap();
    }
    let reload = data.new_varnode(4, &spill, None);
    let st = store(&mut data, &stack, reload);
    for (slot, found) in [(0x20, true), (0x30, true), (0x28, false), (0xffff_ffe0, false)] {
        assert_eq!(!stores_at(&data, &stack, slot, 4).is_empty(), found, "{slot:x}");
    }
    let indirect = guard(&mut data, &stack, st, 0x30, 4);
    let mut stores = MergedFrameStores::default();
    stores.record(indirect, st, true);
    stores.prune(&mut data, &mut []);
    assert_eq!(stores.guards.len(), 1);
}

/// Arms linked one pass after another: the guard waits for the last of them, and
/// once one leads to the range it is a guard with evidence.
#[test]
fn a_waiting_guard_becomes_a_known_one_when_its_arms_are_linked() {
    for (second, kept) in [(0x20, true), (0x24, false)] {
        let (mut data, stack, sp) = frame(1, false);
        let register = Rc::clone(data.vbank().get(sp).unwrap().get_space());
        let arms = [0x10, 0x14].map(|at| data.new_varnode(4, &Address::new(Rc::clone(&register), at), None));
        let phi = append(&mut data, OpCode::CPUI_MULTIEQUAL, &arms);
        let pointer = data.new_unique_out(4, phi).unwrap();
        let st = store(&mut data, &stack, pointer);
        assert_eq!(stores_at(&data, &stack, 0x20, 4), [(st, false)]);
        let indirect = guard(&mut data, &stack, st, 0x20, 4);
        let mut stores = MergedFrameStores::default();
        stores.record(indirect, st, false);
        let first = at(&mut data, sp, 0x40);
        data.op_set_input(phi, first, 0).unwrap();
        stores.prune(&mut data, &mut []);
        assert_eq!(stores.guards.iter().map(|g| g.evidence).collect::<Vec<_>>(), [false]);
        let last = at(&mut data, sp, second);
        data.op_set_input(phi, last, 1).unwrap();
        stores.prune(&mut data, &mut []);
        assert_eq!(stores.guards.iter().map(|g| g.evidence).collect::<Vec<_>>(), vec![true; kept as usize]);
        if kept {
            // The frame address is still in there, only no longer readable.
            let index = data.new_varnode(4, &Address::new(register, 0x18), None);
            let index = data.set_input_varnode(index).unwrap();
            let moved = value(&mut data, OpCode::CPUI_INT_ADD, &[last, index]);
            data.op_set_input(phi, moved, 1).unwrap();
            stores.prune(&mut data, &mut []);
            assert_eq!(stores.guards.len(), 1);
        }
    }
}

/// A store through a saved stack pointer that is restored writes a frame link. One
/// through the frame pointer register writes a local, restored from or not.
#[test]
fn a_restored_stack_pointer_reaches_no_local() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Restored { No, Aside, Through }
    for (reloaded, restored, reaches) in [
        (true, Restored::Aside, false),
        (true, Restored::Through, false),
        (true, Restored::No, true),
        (false, Restored::Aside, true),
        (false, Restored::Through, true),
        (false, Restored::No, true),
    ] {
        let (mut data, stack, sp) = frame(1, false);
        let mut pointer = at(&mut data, sp, 0xffff_ffc0);
        if reloaded {
            let slot = Address::new(Rc::clone(&stack), 0xffff_ffe0);
            let save = append(&mut data, OpCode::CPUI_COPY, &[pointer]);
            data.new_varnode_out(4, &slot, save).unwrap();
            let reload = data.new_varnode(4, &slot, None);
            pointer = value(&mut data, OpCode::CPUI_COPY, &[reload]);
        }
        let to_register = |data: &mut Funcdata| {
            let register = data.vbank().get(sp).unwrap().get_addr().clone();
            let copy = append(data, OpCode::CPUI_COPY, &[pointer]);
            data.new_varnode_out(4, &register, copy).unwrap()
        };
        let through = match restored {
            Restored::Through => to_register(&mut data),
            Restored::Aside => { to_register(&mut data); pointer }
            Restored::No => pointer,
        };
        let st = store(&mut data, &stack, through);
        let expect: &[(OpId, bool)] = if reaches { &[(st, true)] } else { &[] };
        assert_eq!(stores_at(&data, &stack, 0xffff_ffc0, 4), expect, "reloaded={reloaded} restored={restored:?}");
    }
}

/// A pointer stepped by a loop has no finite reach.
#[test]
fn a_looping_pointer_is_left_to_the_indexed_guards() {
    let (mut data, stack, sp) = frame(1, false);
    let start = at(&mut data, sp, 0x20);
    let phi = append(&mut data, OpCode::CPUI_MULTIEQUAL, &[start, start]);
    let pointer = data.new_unique_out(4, phi).unwrap();
    let next = at(&mut data, pointer, 4);
    data.op_set_input(phi, next, 1).unwrap();
    let st = store(&mut data, &stack, pointer);
    assert_eq!(stores_at(&data, &stack, 0x20, 4), []);
    // One built while the loop was not linked yet goes again.
    for evidence in [false, true] {
        let indirect = guard(&mut data, &stack, st, 0x20, 4);
        let mut stores = MergedFrameStores::default();
        stores.record(indirect, st, evidence);
        stores.prune(&mut data, &mut []);
        assert_eq!(data.obank().get(indirect).is_some_and(|op| !op.is_dead()), evidence);
    }
}

/// Ten slots, each given eight values loaded from the one before: followed load by
/// load, the pointer has 8^10 origins. The first slot holds a frame address, and the
/// last pointer is loaded and stored back, in a circle.
#[test]
fn a_slot_loaded_by_many_pointers_is_followed_once() {
    let (mut data, stack, sp) = frame(1, false);
    let memory = stack.get_contain().unwrap().get_index() as u64;
    let slot = |level: u64| 0x100 + 4 * level;
    let local = at(&mut data, sp, 0x40);
    let first = append(&mut data, OpCode::CPUI_COPY, &[local]);
    data.new_varnode_out(4, &Address::new(Rc::clone(&stack), slot(0)), first).unwrap();
    for level in 0..10 {
        let from = at(&mut data, sp, slot(level));
        for to in [level + 1; 8].into_iter().chain([level]) {
            let space = data.new_constant(4, memory);
            let load = append(&mut data, OpCode::CPUI_LOAD, &[space, from]);
            data.new_varnode_out(4, &Address::new(Rc::clone(&stack), slot(to)), load).unwrap();
        }
    }
    let (space, from) = (data.new_constant(4, memory), at(&mut data, sp, slot(10)));
    let last = value(&mut data, OpCode::CPUI_LOAD, &[space, from]);
    let st = store(&mut data, &stack, last);
    assert_eq!(stores_at(&data, &stack, 0x40, 4), [(st, true)]);
    assert_eq!(stores_at(&data, &stack, 0x44, 4), []);
}

/// Pointers still to be linked guard every range, up to a bound.
#[test]
fn unlinked_pointers_have_a_budget() {
    for (count, guarded) in [(8, 8), (5000, 0)] {
        let (mut data, stack, sp) = frame(1, false);
        let register = Rc::clone(data.vbank().get(sp).unwrap().get_space());
        data.new_varnode(4, &Address::new(Rc::clone(&stack), 0x20), None);
        for _ in 0..count {
            let free = data.new_varnode(4, &Address::new(Rc::clone(&register), 0x10), None);
            store(&mut data, &stack, free);
        }
        let found = stores_at(&data, &stack, 0x20, 4);
        assert_eq!(found.len(), guarded);
        assert!(found.iter().all(|&(_, evidence)| !evidence));
    }
}

/// The bytes a rebuilt slot takes from the write and from its old value, lowest
/// first: `(from the write, first byte, count)`.
fn rebuilt(data: &Funcdata, vn: VarnodeId, write: VarnodeId, skip: i64, bytes: i64, out: &mut Vec<(bool, i64, i64)>) {
    let op = data.vbank().get(vn).unwrap().get_def().and_then(|d| data.obank().get(d));
    match op.map(|op| (op.code(), op.get_in(0).unwrap(), op.get_in(1))) {
        Some((OpCode::CPUI_PIECE, high, Some(low))) => {
            let below = data.vbank().get(low).unwrap().get_size() as i64;
            rebuilt(data, low, write, 0, below, out);
            rebuilt(data, high, write, 0, bytes - below, out);
        }
        Some((OpCode::CPUI_SUBPIECE, from, Some(cut))) => {
            let cut = data.vbank().get(cut).unwrap().get_offset() as i64;
            rebuilt(data, from, write, skip + cut, bytes, out);
        }
        _ => out.push((vn == write, skip, bytes)),
    }
}

#[test]
fn a_partial_write_keeps_the_other_bytes_in_order() {
    let (new, old) = (true, false);
    for (big_endian, slot, size, at, width, expect) in [
        (false, 0x20, 4, 0x20, 2, vec![(new, 0, 2), (old, 2, 2)]),
        (false, 0x20, 4, 0x22, 2, vec![(old, 0, 2), (new, 0, 2)]),
        (false, 0x20, 4, 0x21, 1, vec![(old, 0, 1), (new, 0, 1), (old, 2, 2)]),
        (false, 0x20, 4, 0x1e, 4, vec![(new, 2, 2), (old, 2, 2)]),
        (false, 0x20, 4, 0x23, 4, vec![(old, 0, 3), (new, 0, 1)]),
        (true, 0x20, 4, 0x20, 2, vec![(old, 0, 2), (new, 0, 2)]),
        (true, 0x20, 4, 0x22, 2, vec![(new, 0, 2), (old, 2, 2)]),
        (true, 0x20, 4, 0x21, 1, vec![(old, 0, 2), (new, 0, 1), (old, 3, 1)]),
        (true, 0x20, 4, 0x1e, 4, vec![(old, 0, 2), (new, 0, 2)]),
        (true, 0x20, 4, 0x23, 4, vec![(new, 3, 1), (old, 1, 3)]),
        (false, 0xffff_fff8, 4, 0xffff_fffa, 2, vec![(old, 0, 2), (new, 0, 2)]),
        (false, 0xffff_fff8, 4, 0xffff_fff6, 4, vec![(new, 2, 2), (old, 2, 2)]),
        (true, 0xffff_fffc, 4, 0xffff_fffe, 2, vec![(new, 0, 2), (old, 2, 2)]),
        // Not a partial write that plain offsets describe: left alone.
        (false, 0xffff_fffc, 4, 0, 4, vec![]),
        (false, 0, 4, 0xffff_fffc, 4, vec![]),
        (false, 0x20, 4, 0x24, 4, vec![]),
        (false, 0x20, 4, 0x20, 8, vec![]),
        (false, 0, 4, 0xffff_fffe, 4, vec![]),
    ] {
        let (mut data, stack, _) = frame(1, big_endian);
        let source = data.new_constant(width, 9);
        let write = append(&mut data, OpCode::CPUI_COPY, &[source]);
        let written = data.new_varnode_out(width, &Address::new(Rc::clone(&stack), at), write).unwrap();
        let indirect = guard(&mut data, &stack, write, slot, size);
        assert!(!resolve_partial(&mut data, indirect, write), "the old value is not linked yet");
        let old = data.obank().get(indirect).unwrap().get_in(0).unwrap();
        data.set_input_varnode(old).unwrap();
        let out = data.obank().get(indirect).unwrap().get_out().unwrap();
        assert_eq!(resolve_partial(&mut data, indirect, write), !expect.is_empty(), "{at:x}+{width} be={big_endian}");
        if expect.is_empty() {
            assert_eq!(data.obank().get(indirect).unwrap().code(), OpCode::CPUI_INDIRECT);
            continue;
        }
        let mut bytes = Vec::new();
        rebuilt(&data, out, written, 0, size as i64, &mut bytes);
        assert_eq!(bytes, expect, "{at:x}+{width} be={big_endian}");
    }
}

/// A partial write outside the frame is never widened.
#[test]
fn a_partial_write_of_memory_is_left_alone() {
    let (mut data, stack, _) = frame(1, false);
    let ram = Rc::clone(stack.get_contain().unwrap());
    let source = data.new_constant(2, 9);
    let write = append(&mut data, OpCode::CPUI_COPY, &[source]);
    data.new_varnode_out(2, &Address::new(Rc::clone(&ram), 0x5000), write).unwrap();
    let indirect = guard(&mut data, &ram, write, 0x5000, 4);
    let old = data.obank().get(indirect).unwrap().get_in(0).unwrap();
    data.set_input_varnode(old).unwrap();
    assert!(!resolve_partial(&mut data, indirect, write));
}
