use super::*;
use crate::context::ArchContext;
use kuna_base::space::{addrspace_flags, AddrSpace, AddrSpaceManager, ConstantSpace, IopSpace, UniqueSpace};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Case {
    Plain, EarlyExit, Read, Write, Call, Port, Volatile, UserOp, OtherAddress, OtherValue, Incoming,
    ExtraGuardEffect, ExtraExitEffect, EscapedVersion, OtherPhi, Bypass,
}

fn emit(fd: &mut Funcdata, block: BlockId, code: OpCode, inputs: &[VarnodeId]) -> OpId {
    let id = fd.new_op(inputs.len() as i32, fd.get_address().clone());
    fd.op_set_opcode_code(id, code);
    for (i, &v) in inputs.iter().enumerate() { fd.op_set_input(id, v, i as i32).unwrap(); }
    fd.op_insert_end(id, block);
    id
}

fn store(fd: &mut Funcdata, block: BlockId, space: u64, addr: u64, word: u64) -> OpId {
    let space = fd.new_constant(8, space);
    let ptr = fd.new_constant(2, addr);
    let value = fd.new_constant(2, word);
    emit(fd, block, CPUI_STORE, &[space, ptr, value])
}

fn effect(fd: &mut Funcdata, store: OpId, old: VarnodeId, loc: &Address) -> VarnodeId {
    let id = fd.new_op(2, fd.get_address().clone());
    fd.op_set_opcode_code(id, CPUI_INDIRECT);
    let target = fd.new_varnode_iop(store);
    fd.op_set_input(id, old, 0).unwrap();
    fd.op_set_input(id, target, 1).unwrap();
    fd.op_insert_before(id, store);
    fd.new_varnode_out(2, loc, id).unwrap()
}

/// On entry the store is skipped. The header and exit both write a word
/// that may alias a named DATA location with a loop-carried definition.
fn exercise(case: Case) {
    use Case::*;
    let mut spaces = AddrSpaceManager::new();
    spaces.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    spaces.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    spaces.insert_space(Rc::new(IopSpace::new(2))).unwrap();
    for (index, name) in [(3, "DATA"), (4, "IO"), (5, "register")] {
        spaces.insert_space(Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, name, false, 2, 2, index,
            addrspace_flags::hasphysical, 1, 1))).unwrap();
    }
    let data = spaces.get_space_by_name("DATA").unwrap().clone();
    let loc = Address::new(data.clone(), 0x240);
    let mut fd = Funcdata::new("f", "f", Rc::new(ArchContext::new(spaces)), Address::new(data.clone(), 0x100), 0x10000000, 0x40).unwrap();
    let root = fd.bblocks_ref().root.unwrap();
    let g = fd.bblocks_mut();
    let blocks = std::array::from_fn(|i| {
        let b = g.new_block_basic(root);
        g.block_mut(b).set_index(i as i32);
        b
    });
    let [entry, h, arm, latch, test, exit, done] = blocks;
    for (a, b) in [(entry, h), (h, latch), (h, arm), (arm, latch), (latch, test), (latch, h), (test, exit), (exit, done)] {
        g.add_edge(a, b);
    }
    if case == EarlyExit {
        let restore = g.new_block_basic(root);
        g.block_mut(restore).set_index(7);
        g.add_edge(test, restore);
        g.add_edge(restore, exit);
    } else if case == Bypass {
        g.add_edge(test, done);
    }
    g.calc_forward_dominator(root, &[entry]);
    let registers = fd.get_arch().manage().get_space_by_name("register").unwrap().clone();
    let condition = fd.new_varnode(1, &Address::new(registers.clone(), 0), None);
    let condition = fd.set_input_varnode(condition).unwrap();
    let alternate = fd.new_varnode(1, &Address::new(registers, 1), None);
    let alternate = fd.set_input_varnode(alternate).unwrap();
    let first = fd.new_constant(1, u64::from(case == Incoming));
    let later = fd.new_constant(1, 1);
    let count = emit(&mut fd, h, CPUI_MULTIEQUAL, &[first, later]);
    let ready = fd.new_unique_out(1, count).unwrap();
    let initial = fd.new_varnode(2, &loc, None);
    let initial = fd.set_input_varnode(initial).unwrap();
    let phi = emit(&mut fd, h, CPUI_MULTIEQUAL, &[initial, initial]);
    let at_head = fd.new_varnode_out(2, &loc, phi).unwrap();
    if case == OtherPhi {
        let extra = emit(&mut fd, h, CPUI_MULTIEQUAL, &[initial, initial]);
        fd.new_varnode_out(2, &Address::new(data.clone(), 0x250), extra).unwrap();
    }
    let dest = fd.new_constant(4, 4);
    let branch = emit(&mut fd, h, CPUI_CBRANCH, &[dest, ready]);
    let space = if case == Port { 4 } else { 3 };
    let guarded = store(&mut fd, arm, space, 0x120, 7);
    let first_write = effect(&mut fd, guarded, at_head, &loc);
    if case == Volatile { fd.vbank_mut().get_mut(first_write).unwrap().set_flags_pub(crate::varnode::varnode_flags::volatil); }
    let merge = emit(&mut fd, latch, CPUI_MULTIEQUAL, &[at_head, first_write]);
    let at_latch = fd.new_varnode_out(2, &loc, merge).unwrap();
    fd.op_set_input(phi, at_latch, 1).unwrap();
    if case == EscapedVersion {
        let extra = emit(&mut fd, latch, CPUI_MULTIEQUAL, &[at_head, at_head]);
        fd.new_unique_out(2, extra).unwrap();
    }
    let bound = fd.new_constant(4, 8);
    emit(&mut fd, latch, CPUI_CBRANCH, &[bound, condition]);
    match case {
        Read => {
            let space = fd.new_constant(8, 3);
            let addr = fd.new_constant(2, 0x120);
            let read = emit(&mut fd, test, CPUI_LOAD, &[space, addr]);
            fd.new_unique_out(2, read).unwrap();
        }
        Write => { store(&mut fd, test, 3, 0x120, 0); }
        Call => {
            let target = fd.new_constant(4, 0x180);
            emit(&mut fd, test, CPUI_CALL, &[target]);
        }
        UserOp => {
            let port = fd.new_constant(4, 1);
            emit(&mut fd, test, CPUI_CALLOTHER, &[port]);
        }
        EarlyExit | Bypass => {
            let dest = fd.new_constant(4, 8);
            emit(&mut fd, test, CPUI_CBRANCH, &[dest, alternate]);
        }
        _ => (),
    }
    let target = store(&mut fd, exit, space, if case == OtherAddress { 0x121 } else { 0x120 }, if case == OtherValue { 8 } else { 7 });
    let final_word = effect(&mut fd, target, at_latch, &loc);
    if matches!(case, ExtraGuardEffect | ExtraExitEffect) {
        let iop = fd.new_varnode_iop(if case == ExtraGuardEffect { guarded } else { target });
        let extra = emit(&mut fd, done, CPUI_INDIRECT, &[final_word, iop]);
        fd.new_varnode_out(2, &loc, extra).unwrap();
    }
    let changed = Rotate.apply_op(branch, &mut fd);
    let safe = matches!(case, Plain | EarlyExit);
    assert_eq!(changed, i32::from(safe), "{case:?}");
    assert_eq!(fd.obank().get(target).unwrap().get_parent(), Some(if safe { latch } else { exit }), "{case:?}");
    assert_eq!(fd.obank().get(phi).unwrap().get_in(1), Some(if safe { final_word } else { at_latch }), "{case:?}");
    assert_eq!(fd.obank().get(merge).unwrap().get_in(1), Some(if safe { at_head } else { first_write }), "{case:?}");
}

#[test]
fn only_the_same_store_on_every_path_can_move() {
    use Case::*;
    for case in [Plain, EarlyExit, Bypass, Read, Write, Call, Port, Volatile, UserOp, OtherAddress, OtherValue, Incoming] { exercise(case); }
}

#[test]
fn all_memory_versions_and_markers_must_be_accounted_for() {
    use Case::*;
    for case in [ExtraGuardEffect, ExtraExitEffect, EscapedVersion, OtherPhi] { exercise(case); }
}
