use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};

use super::*;
use crate::context::{ArchContext, TypeOp, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::op::pcodeop_flags;

const EAX: u64 = 0;
const ESI: u64 = 0x18;

struct Code(Funcdata);

impl Code {
    fn new() -> Self {
        let mut manage = AddrSpaceManager::new();
        manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        for (index, name) in [(2, "ram"), (3, "register")] {
            let space =
                AddrSpace::new(spacetype::IPTR_PROCESSOR, name, false, 4, 1, index, addrspace_flags::hasphysical, 1, 1);
            manage.insert_space(Rc::new(space)).unwrap();
        }
        let glb = Rc::new(ArchContext::new(manage));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        Code(Funcdata::new("f", "f", glb, Address::new(ram, 0x1000), 0x1000_0000, 0x40).unwrap())
    }

    fn varnode(&mut self, space: &str, offset: u64, size: i32) -> VarnodeId {
        let space = Rc::clone(self.0.get_arch().manage().get_space_by_name(space).unwrap());
        let unknown = Rc::new(Datatype::new(size, type_metatype::TYPE_UNKNOWN));
        self.0.vbank_mut().create(size, Address::new(space, offset), unknown)
    }

    fn op(&mut self, code: OpCode, out: Option<(u64, i32)>, input: (&str, u64, i32)) -> OpId {
        let ram = Rc::clone(self.0.get_arch().manage().get_space_by_name("ram").unwrap());
        let op = self.0.obank_mut().create_at(1, Address::new(ram, 0x1000));
        let flags = if code == OpCode::CPUI_CALL { pcodeop_flags::call } else { 0 };
        self.0.obank_mut().change_opcode(op, TypeOp::new(code, flags, "op"));
        let input = self.varnode(input.0, input.1, input.2);
        self.0.obank_mut().get_mut(op).unwrap().set_input(Some(input), 0);
        if let Some((offset, size)) = out {
            let out = self.varnode("register", offset, size);
            self.0.obank_mut().get_mut(op).unwrap().set_output(Some(out));
        }
        op
    }

    fn opens_known_frame(mut self) -> bool {
        let call = self.op(OpCode::CPUI_CALL, None, ("ram", 0x2000, 4));
        let register = Rc::clone(self.0.get_arch().manage().get_space_by_name("register").unwrap());
        size_is_constant(&self.0, call, &VarnodeData { space: Some(register), offset: EAX, size: 4 })
    }
}

#[test]
fn a_prologue_sets_the_size_to_a_constant() {
    let mut code = Code::new();
    code.op(OpCode::CPUI_COPY, Some((EAX, 4)), ("const", 0x2004, 4));
    code.op(OpCode::CPUI_COPY, Some((ESI, 4)), ("register", 0x10, 4));
    assert!(code.opens_known_frame());
}

#[test]
fn a_size_copied_from_a_register_is_what_that_register_holds() {
    let mut code = Code::new();
    code.op(OpCode::CPUI_COPY, Some((ESI, 4)), ("const", 0x94, 4));
    code.op(OpCode::CPUI_COPY, Some((EAX, 4)), ("register", ESI, 4));
    assert!(code.opens_known_frame());
    let mut code = Code::new();
    code.op(OpCode::CPUI_COPY, Some((ESI, 4)), ("const", 0x94, 4));
    code.op(OpCode::CPUI_COPY, Some((EAX, 4)), ("register", ESI, 4));
    code.op(OpCode::CPUI_COPY, Some((ESI, 4)), ("register", 0x10, 4));
    assert!(code.opens_known_frame(), "a later write of the register changes nothing");
}

#[test]
fn a_computed_size_is_not_constant() {
    let mut code = Code::new();
    code.op(OpCode::CPUI_COPY, Some((EAX, 4)), ("const", 8, 4));
    code.op(OpCode::CPUI_COPY, Some((EAX, 4)), ("register", ESI, 4));
    assert!(!code.opens_known_frame());
    assert!(!Code::new().opens_known_frame(), "nothing sets it");
}

#[test]
fn a_partial_write_or_a_call_in_between_hides_the_constant() {
    let mut code = Code::new();
    code.op(OpCode::CPUI_COPY, Some((EAX, 4)), ("const", 0x2004, 4));
    code.op(OpCode::CPUI_COPY, Some((EAX + 1, 1)), ("const", 1, 1));
    assert!(!code.opens_known_frame());
    let mut code = Code::new();
    code.op(OpCode::CPUI_COPY, Some((EAX, 4)), ("const", 0x2004, 4));
    code.op(OpCode::CPUI_CALL, None, ("ram", 0x3000, 4));
    assert!(!code.opens_known_frame());
}
