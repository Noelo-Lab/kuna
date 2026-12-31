use super::*;
use crate::context::ArchContext;
use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, AddrSpaceManager, ConstantSpace, IopSpace, SpacebaseSpace, UniqueSpace, VarnodeStorage,
};

/// A function with the processor's stack, and a second space with a base register.
fn function(grows_down: bool) -> (Funcdata, Rc<AddrSpace>, Rc<AddrSpace>, VarnodeId) {
    let mut manager = AddrSpaceManager::new();
    manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let ram = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR, "ram", false, 4, 1, 2, addrspace_flags::hasphysical, 1, 1,
    ));
    manager.insert_space(Rc::clone(&ram)).unwrap();
    manager.insert_space(Rc::new(IopSpace::new(3))).unwrap();
    let register = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 4, 1, 4, 0, 0, 0));
    manager.insert_space(Rc::clone(&register)).unwrap();
    let stack = Rc::new(SpacebaseSpace::new("stack", 5, 4, &ram, 1, true, false));
    let other = Rc::new(SpacebaseSpace::new("zeropage", 6, 4, &ram, 1, false, false));
    for (space, offset, down) in [(&stack, 0, grows_down), (&other, 8, true)] {
        let base = VarnodeStorage { space: Some(Rc::clone(&register)), offset, size: 4 };
        manager.add_spacebase_pointer(space, &base, 4, down).unwrap();
        manager.insert_space(Rc::clone(space)).unwrap();
    }
    let arch = Rc::new(ArchContext::new(manager));
    let mut data = Funcdata::new("f", "f", arch, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap();
    let root = data.bblocks_ref().root.unwrap();
    data.bblocks_mut().new_block_basic(root);
    let sp = data.new_varnode(4, &Address::new(register, 0), None);
    let sp = data.set_input_varnode(sp).unwrap();
    data.vbank_mut().get_mut(sp).unwrap().set_spacebase();
    (data, stack, other, sp)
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

#[test]
fn only_slots_of_the_own_frame_raise_the_delay() {
    for (grows_down, offset, raised) in [
        (true, 0xffff_fff8, true),
        (true, 0x8000_0000, true),
        (true, 0, false),
        (true, 8, false),
        (false, 0, true),
        (false, 8, true),
        (false, 0xffff_fff8, false),
    ] {
        let (mut data, stack, other, _) = function(grows_down);
        let mut removed = FrameBytes::default();
        removed.add(offset, 4);
        let read = data.new_varnode(4, &Address::new(Rc::clone(&stack), offset), None);
        assert_eq!(raised_delay(&data, &stack, read, 2, 3, &removed), raised.then_some(3), "down={grows_down} {offset:x}");
        assert_eq!(raised_delay(&data, &stack, read, 3, 3, &removed), None);
        assert_eq!(raised_delay(&data, &stack, read, 2, MAX_DELAY + 1, &removed), None);
        assert_eq!(raised_delay(&data, &stack, read, 2, 3, &FrameBytes::default()), None, "nothing was removed");
        let elsewhere = data.new_varnode(4, &Address::new(Rc::clone(&other), offset), None);
        assert_eq!(raised_delay(&data, &other, elsewhere, 2, 3, &removed), None);
    }
}

#[test]
fn removed_bytes_are_kept_as_runs() {
    let mut removed = FrameBytes::default();
    for (offset, size) in [(0x20, 4), (0x10, 4), (0x30, 8), (0x22, 0x10), (u64::MAX - 3, 4)] {
        removed.add(offset, size);
    }
    assert_eq!(removed.0, [(0x10, 0x13), (0x20, 0x37), (u64::MAX - 3, u64::MAX)]);
    for (offset, size, hit) in [(0x0c, 4, false), (0x0c, 5, true), (0x13, 1, true), (0x14, 12, false), (0x14, 13, true), (0x38, 4, false), (u64::MAX, 8, true)] {
        assert_eq!(removed.overlaps(offset, size), hit, "{offset:x}:{size}");
    }
}

#[test]
fn only_program_writes_of_the_own_frame_count_as_removed() {
    let (mut data, stack, _, _) = function(true);
    let slot = |offset| Address::new(Rc::clone(&stack), offset);
    let zero = data.new_constant(8, 0);
    let write = append(&mut data, OpCode::CPUI_COPY, &[zero]);
    let whole = data.new_varnode_out(8, &slot(0xffff_fff0), write).unwrap();
    assert_eq!(written_frame_bytes(&data, write), Some((0xffff_fff0, 8)));
    let skip = data.new_constant(4, 0);
    let part = append(&mut data, OpCode::CPUI_SUBPIECE, &[whole, skip]);
    data.new_varnode_out(4, &slot(0xffff_fff0), part).unwrap();
    assert_eq!(written_frame_bytes(&data, part), None, "a read of the low half");
    let moved = append(&mut data, OpCode::CPUI_SUBPIECE, &[whole, skip]);
    data.new_varnode_out(4, &slot(0xffff_ffe0), moved).unwrap();
    assert_eq!(written_frame_bytes(&data, moved), Some((0xffff_ffe0, 4)), "a copy to another slot");
    let merge = append(&mut data, OpCode::CPUI_MULTIEQUAL, &[whole, whole]);
    data.new_varnode_out(8, &slot(0xffff_fff0), merge).unwrap();
    assert_eq!(written_frame_bytes(&data, merge), None);
    let argument = append(&mut data, OpCode::CPUI_COPY, &[zero]);
    data.new_varnode_out(8, &slot(8), argument).unwrap();
    assert_eq!(written_frame_bytes(&data, argument), None, "the caller's slot");
}

#[test]
fn removal_waits_only_for_loads_of_exact_frame_addresses() {
    let (mut data, stack, _, sp) = function(true);
    let space = data.new_constant(4, stack.get_contain().unwrap().get_index() as u64);
    let step = data.new_constant(4, 0xffff_fff0);
    let slot = value(&mut data, OpCode::CPUI_INT_ADD, &[sp, step]);
    let copy = value(&mut data, OpCode::CPUI_COPY, &[slot]);
    let merged = value(&mut data, OpCode::CPUI_MULTIEQUAL, &[slot, sp]);
    let register = Rc::clone(data.vbank().get(sp).unwrap().get_space());
    let index = data.new_varnode(4, &Address::new(register, 0x10), None);
    let index = data.set_input_varnode(index).unwrap();
    let indexed = value(&mut data, OpCode::CPUI_INT_ADD, &[slot, index]);
    let loads: Vec<OpId> = [slot, copy, merged, indexed, index]
        .into_iter()
        .map(|pointer| {
            let space = data.new_constant(4, data.vbank().get(space).unwrap().get_offset());
            let load = append(&mut data, OpCode::CPUI_LOAD, &[space, pointer]);
            data.new_unique_out(4, load).unwrap();
            load
        })
        .collect();
    let mut found = pending_frame_loads(&data);
    found.sort();
    let mut expect = loads[..2].to_vec();
    expect.sort();
    assert_eq!(found, expect);
}

#[test]
fn removal_does_not_wait_when_no_write_can_be_lost() {
    let (mut data, stack, _, sp) = function(true);
    let memory = stack.get_contain().unwrap().get_index() as u64;
    let step = data.new_constant(4, 0xffff_fff0);
    let slot = value(&mut data, OpCode::CPUI_INT_ADD, &[sp, step]);
    let space = data.new_constant(4, memory);
    let load = append(&mut data, OpCode::CPUI_LOAD, &[space, slot]);
    let loaded = data.new_unique_out(4, load).unwrap();
    assert_eq!(pending_frame_loads(&data), [load], "no write known yet");
    let above = data.new_constant(4, 8);
    let argument = value(&mut data, OpCode::CPUI_INT_ADD, &[sp, above]);
    data.op_set_input(load, argument, 1).unwrap();
    assert!(pending_frame_loads(&data).is_empty(), "the caller's slot");
    data.op_set_input(load, slot, 1).unwrap();
    // A write of the upper bytes that removal keeps, then one it may take.
    let mut writes = Vec::new();
    for offset in [0xffff_fff2, 0xffff_fff0] {
        let zero = data.new_constant(4, 0);
        let write = append(&mut data, OpCode::CPUI_COPY, &[zero]);
        writes.push(data.new_varnode_out(4, &Address::new(Rc::clone(&stack), offset), write).unwrap());
    }
    assert_eq!(pending_frame_loads(&data), [load], "removable writes");
    for &write in &writes {
        data.vbank_mut().get_mut(write).unwrap().set_addr_force();
    }
    assert!(pending_frame_loads(&data).is_empty());
    // Reading two bytes of the slot writes nothing; storing two bytes of another does.
    let skip = data.new_constant(4, 0);
    let part = append(&mut data, OpCode::CPUI_SUBPIECE, &[writes[1], skip]);
    data.new_varnode_out(2, &Address::new(Rc::clone(&stack), 0xffff_fff0), part).unwrap();
    assert!(pending_frame_loads(&data).is_empty());
    data.op_set_input(part, sp, 0).unwrap();
    assert_eq!(pending_frame_loads(&data), [load], "a removable partial write");
    data.op_set_input(part, writes[1], 0).unwrap();
    // The loaded value addresses the next LOAD.
    let space = data.new_constant(4, memory);
    let next = append(&mut data, OpCode::CPUI_LOAD, &[space, loaded]);
    data.new_unique_out(4, next).unwrap();
    assert_eq!(pending_frame_loads(&data), [load]);
}
