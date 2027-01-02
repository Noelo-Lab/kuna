use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, IopSpace, UniqueSpace,
};

use super::*;
use crate::context::{ArchContext, TypeOp};

const RESULT: u64 = 0;
const SIZE: i32 = 5;

fn build() -> Funcdata {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let register = AddrSpace::new(
        spacetype::IPTR_PROCESSOR, "register", false, 2, 1, 2, addrspace_flags::hasphysical, 1, 1,
    );
    m.insert_space(Rc::new(register)).unwrap();
    m.insert_space(Rc::new(IopSpace::new(3))).unwrap();
    let glb = Rc::new(ArchContext::new(m));
    let entry = Address::new(Rc::clone(glb.manage().get_space_by_name("register").unwrap()), 0x1000);
    Funcdata::new("func", "func", glb, entry, 0x1000_0000, 0x40).unwrap()
}

fn reg(fd: &Funcdata, off: u64) -> Address {
    Address::new(Rc::clone(fd.get_arch().manage().get_space_by_name("register").unwrap()), off)
}

fn op(fd: &mut Funcdata, code: OpCode, inputs: &[VarnodeId]) -> OpId {
    let op = fd.new_op(inputs.len() as i32, reg(fd, 0x1000));
    fd.obank_mut().change_opcode(op, TypeOp::new(code, 0, format!("{code:?}")));
    for (i, &vn) in inputs.iter().enumerate() {
        fd.op_set_input(op, vn, i as i32).unwrap();
    }
    op
}

fn make(fd: &mut Funcdata, code: OpCode, inputs: &[VarnodeId]) -> VarnodeId {
    let op = op(fd, code, inputs);
    let at = reg(fd, RESULT);
    fd.new_varnode_out(SIZE, &at, op).unwrap()
}

/// `value` in the result register behind a two-byte store at `at` in register space.
fn guarded(fd: &mut Funcdata, value: VarnodeId, at: VarnodeId) -> VarnodeId {
    let space = fd.new_constant(4, 2);
    let word = fd.new_constant(2, 7);
    let store = op(fd, OpCode::CPUI_STORE, &[space, at, word]);
    let effect = fd.new_varnode_iop(store);
    make(fd, OpCode::CPUI_INDIRECT, &[value, effect])
}

fn source(fd: &Funcdata, vn: VarnodeId) -> VarnodeId {
    Search { data: fd, found: BTreeMap::new() }.source(vn)
}

/// The store may have written the value unless its address is known to be beside it.
#[test]
fn only_a_store_beside_the_register_leaves_its_value() {
    let mut fd = build();
    let seven = fd.new_constant(SIZE, 7);
    let write = make(&mut fd, OpCode::CPUI_COPY, &[seven]);
    // The history slot of a register, at a constant distance from it, and the bytes around it.
    for (register, slot, beside) in [(0x40, 0x100, true), (3, 2, true), (2, 2, false), (0, 0, false)] {
        let (register, slot) = (fd.new_constant(2, register), fd.new_constant(2, slot));
        let sum = op(&mut fd, OpCode::CPUI_INT_ADD, &[register, slot]);
        let at = fd.new_unique_out(2, sum).unwrap();
        let after = guarded(&mut fd, write, at);
        let joined = make(&mut fd, OpCode::CPUI_MULTIEQUAL, &[write, after]);
        assert_eq!(source(&fd, after), if beside { write } else { after });
        assert_eq!(source(&fd, joined), if beside { write } else { joined });
    }
    let unknown = fd.new_varnode(2, &reg(&fd, 0x40), None);
    let unknown = fd.set_input_varnode(unknown).unwrap();
    let after = guarded(&mut fd, write, unknown);
    assert_eq!(source(&fd, after), after);
}

#[test]
fn a_call_or_another_value_ends_the_search() {
    let mut fd = build();
    let (seven, eight) = (fd.new_constant(SIZE, 7), fd.new_constant(SIZE, 8));
    let write = make(&mut fd, OpCode::CPUI_COPY, &[seven]);
    let other = make(&mut fd, OpCode::CPUI_COPY, &[eight]);
    let joined = make(&mut fd, OpCode::CPUI_MULTIEQUAL, &[write, other]);
    assert_eq!(source(&fd, joined), joined);
    let target = fd.new_constant(2, 0x40);
    let call = op(&mut fd, OpCode::CPUI_CALL, &[target]);
    let effect = fd.new_varnode_iop(call);
    let after = make(&mut fd, OpCode::CPUI_INDIRECT, &[write, effect]);
    assert_eq!(source(&fd, after), after);
    // A created value has no input, even at a store that misses the register.
    let beside = fd.new_constant(2, 0x40);
    let zero = fd.new_constant(SIZE, 0);
    let created = guarded(&mut fd, zero, beside);
    assert_eq!(source(&fd, created), zero);
    let def = fd.vbank().get(created).unwrap().get_def().unwrap();
    fd.mark_indirect_creation(def, false).unwrap();
    assert_eq!(source(&fd, created), created);
}
