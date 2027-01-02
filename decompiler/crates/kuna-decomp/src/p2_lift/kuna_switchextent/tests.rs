use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::PcodeEmit;

use super::Fold;

const TABLE: u64 = 0x8000;
const SECOND_TABLE: u64 = 0x9000;

const POINTER: u64 = 0x10;
const INDEX: u64 = 0x20;
const BASE: u64 = 0x30;
const TARGET: u64 = 0x40;

struct Code<'a> {
    spaces: AddrSpaceManager,
    fold: Fold<'a>,
    at: u64,
    temporaries: u64,
}

impl<'a> Code<'a> {
    fn new(saved: Option<&'a dyn Fn(&VarnodeData) -> bool>) -> Self {
        let mut spaces = AddrSpaceManager::new();
        spaces.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        spaces.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        for (index, name) in [(2, "ram"), (3, "register")] {
            let flags = addrspace_flags::hasphysical;
            let space = AddrSpace::new(spacetype::IPTR_PROCESSOR, name, false, 8, 1, index, flags, 1, 1);
            spaces.insert_space(Rc::new(space)).unwrap();
        }
        Code { spaces, fold: Fold::new(None, saved), at: 0x1000, temporaries: 0 }
    }

    fn varnode(&self, space: &str, offset: u64, size: u32) -> VarnodeData {
        VarnodeData { space: self.spaces.get_space_by_name(space).cloned(), offset, size }
    }

    fn constant(&self, value: u64) -> VarnodeData {
        self.varnode("const", value, 8)
    }

    fn register(&self, offset: u64) -> VarnodeData {
        self.varnode("register", offset, 8)
    }

    fn temporary(&mut self, size: u32) -> VarnodeData {
        self.temporaries += 0x10;
        self.varnode("unique", self.temporaries, size)
    }

    fn op(&mut self, code: OpCode, out: Option<&VarnodeData>, inputs: &[VarnodeData]) {
        let at = Address::new(Rc::clone(self.spaces.get_space_by_name("ram").unwrap()), self.at);
        self.fold.dump(&at, code, out, inputs);
    }

    fn next_instruction(&mut self) {
        self.at += 4;
    }

    fn set_base(&mut self, table: u64) {
        let (base, table) = (self.register(BASE), self.constant(table));
        self.op(OpCode::CPUI_COPY, Some(&base), &[table]);
        self.next_instruction();
    }

    fn load_index_from_field(&mut self) {
        let (address, index) = (self.temporary(8), self.register(INDEX));
        let field = [self.register(POINTER), self.constant(4)];
        self.op(OpCode::CPUI_INT_ADD, Some(&address), &field);
        let word = self.temporary(4);
        let load = [self.constant(2), address];
        self.op(OpCode::CPUI_LOAD, Some(&word), &load);
        self.op(OpCode::CPUI_INT_ZEXT, Some(&index), &[word]);
        self.next_instruction();
    }

    fn dispatch_through_base(&mut self) {
        let (scaled, address, entry) = (self.temporary(8), self.temporary(8), self.temporary(4));
        let scale = [self.register(INDEX), self.constant(4)];
        self.op(OpCode::CPUI_INT_MULT, Some(&scaled), &scale);
        let sum = [self.register(BASE), scaled];
        self.op(OpCode::CPUI_INT_ADD, Some(&address), &sum);
        let load = [self.constant(2), address];
        self.op(OpCode::CPUI_LOAD, Some(&entry), &load);
        let target = self.register(TARGET);
        self.op(OpCode::CPUI_INT_SEXT, Some(&target), &[entry]);
        self.next_instruction();
        let relative = [self.register(TARGET), self.register(BASE)];
        self.op(OpCode::CPUI_INT_ADD, Some(&target), &relative);
        self.next_instruction();
        self.op(OpCode::CPUI_BRANCHIND, None, &[target]);
        self.next_instruction();
    }

    fn call(&mut self) {
        let callee = self.varnode("ram", 0x4000, 8);
        self.op(OpCode::CPUI_CALL, None, &[callee]);
        self.next_instruction();
    }

    fn tables(&self) -> Vec<u64> {
        self.fold.tables.iter().copied().collect()
    }
}

#[test]
fn an_index_read_from_a_field_does_not_name_the_field_as_the_table() {
    let mut code = Code::new(None);
    code.load_index_from_field();
    code.set_base(TABLE);
    code.dispatch_through_base();
    assert_eq!(code.tables(), [TABLE]);
    assert_eq!(code.fold.unnamed_jumps, 0);
}

#[test]
fn a_base_in_a_preserved_register_outlives_a_call() {
    let preserved = |vn: &VarnodeData| vn.offset == BASE;
    for (saved, tables, unnamed) in [
        (Some(&preserved as &dyn Fn(&VarnodeData) -> bool), vec![SECOND_TABLE], 0),
        (None, vec![], 1),
    ] {
        let mut code = Code::new(saved);
        code.set_base(SECOND_TABLE);
        code.call();
        code.dispatch_through_base();
        assert_eq!((code.tables(), code.fold.unnamed_jumps), (tables, unnamed));
    }
}

#[test]
fn a_call_to_the_next_instruction_leaves_its_address_on_the_stack() {
    let mut code = Code::new(None);
    let next = code.at + 4;
    let push = [code.constant(2), code.register(0), code.constant(next)];
    code.op(OpCode::CPUI_STORE, None, &push);
    let target = code.varnode("ram", next, 8);
    code.op(OpCode::CPUI_BRANCH, None, &[target]);
    code.next_instruction();
    let (base, pop) = (code.register(BASE), [code.constant(2), code.register(0)]);
    code.op(OpCode::CPUI_LOAD, Some(&base), &pop);
    code.next_instruction();
    let bias = [code.register(BASE), code.constant(TABLE - next)];
    code.op(OpCode::CPUI_INT_ADD, Some(&base), &bias);
    code.next_instruction();
    code.dispatch_through_base();
    assert_eq!(code.tables(), [TABLE]);
}

#[test]
fn only_a_jump_that_may_read_a_table_counts_as_unnamed() {
    let mut code = Code::new(None);
    let trap = code.temporary(8);
    let userop = [code.constant(1)];
    code.op(OpCode::CPUI_CALLOTHER, Some(&trap), &userop);
    code.op(OpCode::CPUI_BRANCHIND, None, &[trap]);
    code.next_instruction();
    let slot = code.temporary(8);
    let import = [code.constant(2), code.constant(0x7000)];
    code.op(OpCode::CPUI_LOAD, Some(&slot), &import);
    code.op(OpCode::CPUI_BRANCHIND, None, &[slot]);
    code.next_instruction();
    assert_eq!(code.fold.unnamed_jumps, 0);
    let unknown = code.register(TARGET);
    code.op(OpCode::CPUI_BRANCHIND, None, &[unknown]);
    assert_eq!(code.fold.unnamed_jumps, 1);
}
