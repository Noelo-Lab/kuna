use super::*;
use crate::context::ArchContext;
use crate::kuna_body::{BodyPolicy, RecoveredBody};
use kuna_base::space::{addrspace_flags, AddrSpaceManager, ConstantSpace, IopSpace, SpacebaseSpace, UniqueSpace, VarnodeStorage};

const KEY: u64 = 0x409a_9ede;
const SLOT: u64 = 0xffff_ffd8;

struct Function {
    fd: Funcdata,
    ram: Rc<AddrSpace>,
    stack: Rc<AddrSpace>,
    sp: VarnodeId,
}

impl Function {
    fn new(guard_stack_stores: bool) -> Self {
        let mut manager = AddrSpaceManager::new();
        manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 4, 1, 2, addrspace_flags::hasphysical, 1, 1));
        manager.insert_space(Rc::clone(&ram)).unwrap();
        manager.insert_space(Rc::new(IopSpace::new(3))).unwrap();
        let register = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 4, 1, 4, 0, 0, 0));
        manager.insert_space(Rc::clone(&register)).unwrap();
        let stack = Rc::new(SpacebaseSpace::new("stack", 5, 4, &ram, 1, true, false));
        let pointer = VarnodeStorage { space: Some(Rc::clone(&register)), offset: 0, size: 4 };
        manager.add_spacebase_pointer(&stack, &pointer, 4, true).unwrap();
        manager.insert_space(Rc::clone(&stack)).unwrap();
        let entry = Address::new(Rc::clone(&ram), 0x1000);
        let mut fd = Funcdata::new("f", "f", Rc::new(ArchContext::new(manager)), entry, 0x1000_0000, 0x40).unwrap();
        let root = fd.bblocks_ref().root.unwrap();
        fd.bblocks_mut().new_block_basic(root);
        let sp = fd.new_varnode(4, &Address::new(register, 0), None);
        let sp = fd.set_input_varnode(sp).unwrap();
        fd.kuna_set_body(Some(Rc::new(RecoveredBody::with_policy(BodyPolicy { guard_stack_stores, ..Default::default() }))));
        Function { fd, ram, stack, sp }
    }

    fn op(&mut self, code: OpCode, inputs: &[VarnodeId]) -> OpId {
        let op = self.fd.new_op(inputs.len() as int4, self.fd.get_address().clone());
        self.fd.op_set_opcode(op, crate::typeop::type_op_for(code));
        for (slot, &input) in inputs.iter().enumerate() {
            self.fd.op_set_input(op, input, slot as int4).unwrap();
        }
        let root = self.fd.bblocks_ref().root.unwrap();
        let block = self.fd.bblocks_ref().sub_block(root, 0).unwrap();
        self.fd.op_insert(op, block, None);
        op
    }

    fn value(&mut self, code: OpCode, inputs: &[VarnodeId]) -> VarnodeId {
        let op = self.op(code, inputs);
        self.fd.new_unique_out(4, op).unwrap()
    }

    fn encoded(&mut self, pointer: VarnodeId) -> VarnodeId {
        let key = self.fd.new_constant(4, KEY);
        self.value(OpCode::CPUI_INT_XOR, &[pointer, key])
    }

    fn slot_address(&mut self) -> VarnodeId {
        let offset = self.fd.new_constant(4, SLOT);
        self.value(OpCode::CPUI_INT_ADD, &[self.sp, offset])
    }

    fn store(&mut self, pointer: VarnodeId) -> OpId {
        let space = self.fd.new_constant(4, self.ram.get_index() as u64);
        let written = self.fd.new_constant(4, 9);
        self.op(OpCode::CPUI_STORE, &[space, pointer, written])
    }

    fn marked(&mut self, store: OpId) -> bool {
        let stack = Rc::clone(&self.stack);
        mark(&mut self.fd, &stack);
        self.fd.obank().get(store).unwrap().uses_spacebase_ptr()
    }
}

fn store_through_a_flipped_encoding(guard_stack_stores: bool) -> bool {
    let mut f = Function::new(guard_stack_stores);
    let address = f.slot_address();
    let encoded = f.encoded(address);
    let merged = f.value(OpCode::CPUI_MULTIEQUAL, &[encoded, encoded]);
    let decoded = f.encoded(merged);
    let store = f.store(decoded);
    f.marked(store)
}

#[test]
fn a_store_through_an_encoded_frame_address_is_marked() {
    assert!(store_through_a_flipped_encoding(true));
}

#[test]
fn a_body_without_the_policy_is_left_alone() {
    assert!(!store_through_a_flipped_encoding(false));
}

#[test]
fn a_store_through_a_pointer_loaded_from_the_frame_is_not_marked() {
    let mut f = Function::new(true);
    let address = f.slot_address();
    let space = f.fd.new_constant(4, f.ram.get_index() as u64);
    let loaded = f.value(OpCode::CPUI_LOAD, &[space, address]);
    let store = f.store(loaded);
    assert!(!f.marked(store));
}

#[test]
fn a_stored_frame_address_does_not_mark_the_store_that_saves_it() {
    let mut f = Function::new(true);
    let elsewhere = f.fd.new_constant(4, 0x5000);
    let address = f.slot_address();
    let space = f.fd.new_constant(4, f.ram.get_index() as u64);
    let store = f.op(OpCode::CPUI_STORE, &[space, elsewhere, address]);
    assert!(!f.marked(store));
}

#[test]
fn a_frame_address_is_followed_through_a_slot_not_yet_linked() {
    let mut f = Function::new(true);
    let address = f.slot_address();
    let encoded = f.encoded(address);
    let slot = Address::new(Rc::clone(&f.stack), 0xffff_ff00);
    let save = f.op(OpCode::CPUI_COPY, &[encoded]);
    f.fd.new_varnode_out(4, &slot, save).unwrap();
    let reloaded = f.fd.new_varnode(4, &slot, None);
    let decoded = f.encoded(reloaded);
    let store = f.store(decoded);
    assert!(f.marked(store));
}

#[test]
fn only_the_stores_marked_here_are_returned() {
    let mut f = Function::new(true);
    let address = f.slot_address();
    let guarded = f.store(address);
    f.fd.op_mark_spacebase_ptr(guarded);
    let encoded = f.encoded(address);
    let decoded = f.encoded(encoded);
    let store = f.store(decoded);
    let stack = Rc::clone(&f.stack);
    assert_eq!(mark(&mut f.fd, &stack), [store]);
    assert!(mark(&mut f.fd, &stack).is_empty());
}

#[test]
fn an_unlinked_read_is_found_by_any_byte_it_shares() {
    let mut f = Function::new(true);
    let mut reads = Vec::new();
    for (offset, size) in [(0x10, 4), (0x14, 4), (0x18, 8), (0x20, 1), (0xffff_fffc, 4)] {
        let slot = Address::new(Rc::clone(&f.stack), offset);
        let read = f.fd.new_varnode(size, &slot, None);
        f.value(OpCode::CPUI_COPY, &[read]);
        reads.push(read);
    }
    let unread = Address::new(Rc::clone(&f.stack), 0x14);
    f.fd.new_varnode(4, &unread, None);
    let index = UnlinkedReads::of(&f.fd, &f.stack);
    let over = |offset, size| {
        let mut found = Vec::new();
        index.over(offset, size, &mut found);
        found
    };
    assert_eq!(over(0x10, 4), [reads[0]]);
    assert_eq!(over(0x13, 2), [reads[0], reads[1]]);
    assert_eq!(over(0x1f, 1), [reads[2]]);
    assert_eq!(over(0x1c, 8), [reads[2], reads[3]]);
    assert!(over(0x21, 0x40).is_empty());
    assert_eq!(over(0xffff_ffff, 1), [reads[4]]);
}
