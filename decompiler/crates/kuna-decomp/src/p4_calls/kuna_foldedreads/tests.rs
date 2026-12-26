use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, SpacebaseSpace,
    UniqueSpace, VarnodeStorage,
};
use kuna_num::opcodes::OpCode;

use super::*;
use crate::context::ArchContext;
use crate::dtype::{type_metatype, Datatype};
use crate::kuna_body::{BodyPolicy, RecoveredBody};
use crate::typeop::seam_type_op_for;

const ESP: u64 = 0x10;

struct Body {
    fd: Funcdata,
    ram: Rc<AddrSpace>,
    register: Rc<AddrSpace>,
    block: BlockId,
    esp: VarnodeId,
}

impl Body {
    fn new() -> Self {
        let mut manager = AddrSpaceManager::new();
        manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manager
            .insert_space(Rc::new(UniqueSpace::new(1, 0, false)))
            .unwrap();
        let ram = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            4,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        ));
        manager.insert_space(ram.clone()).unwrap();
        let register = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "register",
            false,
            4,
            1,
            3,
            0,
            0,
            0,
        ));
        manager.insert_space(register.clone()).unwrap();
        let stack = Rc::new(SpacebaseSpace::new("stack", 4, 4, &ram, 1, true, false));
        manager.insert_space(stack.clone()).unwrap();
        let pointer = VarnodeStorage {
            space: Some(register.clone()),
            offset: ESP,
            size: 4,
        };
        manager
            .add_spacebase_pointer(&stack, &pointer, 4, true)
            .unwrap();
        let arch = Rc::new(ArchContext::new(manager));
        let start = Address::new(ram.clone(), 0x1000);
        let mut fd = Funcdata::new("f", "f", arch, start, 0x10000000, 0x40).unwrap();
        let root = fd.bblocks_ref().root.unwrap();
        let block = fd.bblocks_mut().new_block_basic(root);
        fd.bblocks_mut().set_start_block(root, block);
        let esp = register_input(&mut fd, &register, ESP);
        Body {
            fd,
            ram,
            register,
            block,
            esp,
        }
    }

    fn input(&mut self, offset: u64) -> VarnodeId {
        register_input(&mut self.fd, &self.register, offset)
    }

    fn constant(&mut self, value: u32) -> VarnodeId {
        self.fd.new_constant(4, value.into())
    }

    fn append(&mut self, code: OpCode, inputs: &[VarnodeId]) -> OpId {
        let at = Address::new(self.ram.clone(), 0x1000);
        let op = self.fd.new_op(inputs.len() as i32, at);
        self.fd.op_set_opcode(op, seam_type_op_for(code));
        self.fd.op_set_all_input(op, inputs).unwrap();
        self.fd.op_insert(op, self.block, None);
        op
    }

    fn op(&mut self, code: OpCode, inputs: &[VarnodeId]) -> VarnodeId {
        let op = self.append(code, inputs);
        self.fd.new_unique_out(4, op).unwrap()
    }

    fn slot_address(&mut self, offset: i32) -> VarnodeId {
        let offset = self.constant(offset as u32);
        self.op(CPUI_INT_ADD, &[self.esp, offset])
    }

    fn load(&mut self, offset: i32) -> VarnodeId {
        let space = self.constant(2);
        let at = self.slot_address(offset);
        self.op(CPUI_LOAD, &[space, at])
    }

    fn store(&mut self, offset: i32, value: VarnodeId) {
        let space = self.constant(2);
        let at = self.slot_address(offset);
        self.append(CPUI_STORE, &[space, at, value]);
    }

    fn successor(&mut self, of: &[BlockId]) -> BlockId {
        let root = self.fd.bblocks_ref().root.unwrap();
        let block = self.fd.bblocks_mut().new_block_basic(root);
        for &from in of {
            self.fd.bblocks_mut().add_edge(from, block);
        }
        self.block = block;
        block
    }

    fn reads(&mut self, folded: VarnodeId) -> Vec<(String, u64)> {
        record(&mut self.fd, folded);
        self.recorded()
    }

    fn recorded(&self) -> Vec<(String, u64)> {
        self.fd
            .kuna_folded_reads
            .storage
            .iter()
            .map(|(at, _)| {
                (
                    at.get_space().unwrap().get_name().to_string(),
                    at.get_offset(),
                )
            })
            .collect()
    }
}

fn register_input(fd: &mut Funcdata, space: &Rc<AddrSpace>, offset: u64) -> VarnodeId {
    let unknown = Rc::new(Datatype::new(4, type_metatype::TYPE_UNKNOWN));
    let vn = fd
        .vbank_mut()
        .create(4, Address::new(space.clone(), offset), unknown);
    fd.vbank_mut().set_input(vn, &mut |_, _, _| Ok(())).unwrap()
}

fn register(offset: u64) -> (String, u64) {
    ("register".to_string(), offset)
}

fn stack(offset: u64) -> (String, u64) {
    ("stack".to_string(), offset)
}

#[test]
fn a_folded_expression_reads_the_inputs_behind_it() {
    let mut body = Body::new();
    let (a, b, _unrelated) = (body.input(0x20), body.input(0x24), body.input(0x28));
    let differ = body.op(CPUI_INT_XOR, &[a, b]);
    let both = body.op(CPUI_INT_AND, &[a, b]);
    let sum = body.op(CPUI_INT_ADD, &[differ, both]);
    assert_eq!(body.reads(sum), [register(0x20), register(0x24)]);
}

#[test]
fn operands_that_cancel_or_are_fixed_by_a_constant_are_not_read() {
    let mut body = Body::new();
    let inputs: Vec<_> = (0..6).map(|i| body.input(0x20 + 4 * i)).collect();
    let [difference, exclusive, masked, filled, borrowed, kept] = inputs[..] else {
        unreachable!()
    };
    let difference = body.op(CPUI_INT_SUB, &[difference, difference]);
    let exclusive = body.op(CPUI_INT_XOR, &[exclusive, exclusive]);
    let zero = body.constant(0);
    let masked = body.op(CPUI_INT_AND, &[masked, zero]);
    let ones = body.constant(u32::MAX);
    let filled = body.op(CPUI_INT_OR, &[filled, ones]);
    let carried = body.op(CPUI_INT_ADD, &[borrowed, kept]);
    let borrow = body.op(CPUI_INT_SUB, &[borrowed, carried]);
    let sum = [difference, exclusive, masked, filled, borrow]
        .into_iter()
        .reduce(|a, b| body.op(CPUI_INT_ADD, &[a, b]))
        .unwrap();
    assert_eq!(body.reads(sum), [register(0x34)]);
}

#[test]
fn a_comparison_of_a_value_with_its_copy_reads_nothing() {
    let mut body = Body::new();
    let (a, b) = (body.input(0x20), body.input(0x24));
    let saved = body.op(CPUI_COPY, &[a]);
    let same = body.op(CPUI_INT_EQUAL, &[a, saved]);
    let below = body.op(CPUI_INT_LESS, &[saved, a]);
    let differ = body.op(CPUI_INT_NOTEQUAL, &[a, b]);
    let flags = body.op(CPUI_INT_OR, &[same, below]);
    assert!(body.reads(flags).is_empty());
    assert_eq!(body.reads(differ), [register(0x20), register(0x24)]);
}

#[test]
fn a_value_computed_twice_cancels_like_one_value() {
    let mut body = Body::new();
    let (a, b, c) = (body.input(0x20), body.input(0x24), body.input(0x28));
    let first = body.op(CPUI_INT_MULT, &[a, b]);
    let second = body.op(CPUI_INT_MULT, &[b, a]);
    let exclusive = body.op(CPUI_INT_XOR, &[first, second]);
    let difference = body.op(CPUI_INT_SUB, &[first, second]);
    let sum = body.op(CPUI_INT_ADD, &[exclusive, difference]);
    let sum = body.op(CPUI_INT_ADD, &[sum, c]);
    assert_eq!(body.reads(sum), [register(0x28)]);
}

#[test]
fn a_removed_block_reads_its_condition_but_not_what_it_passed_to_a_call() {
    let mut body = Body::new();
    let (argument, condition) = (body.input(0x20), body.input(0x24));
    let target = body.constant(0x2000);
    body.append(CPUI_CALL, &[target, argument]);
    let condition = body.op(CPUI_INT_NEGATE, &[condition]);
    body.append(CPUI_CBRANCH, &[target, condition]);
    let zero = body.constant(0);
    let folded = body.op(CPUI_COPY, &[zero]);
    record(&mut body.fd, folded);
    let block = body.block;
    record_removed_blocks(&mut body.fd, &[block]);
    assert_eq!(body.recorded(), [register(0x24)]);
}

#[test]
fn a_removed_block_does_not_read_a_register_it_copies_onto_itself() {
    let mut body = Body::new();
    for (from, to) in [(0x20, 0x20), (0x24, 0x28)] {
        let input = body.input(from);
        let copy = body.append(CPUI_COPY, &[input]);
        let at = Address::new(body.register.clone(), to);
        body.fd.new_varnode_out(4, &at, copy).unwrap();
    }
    let block = body.block;
    body.successor(&[block]);
    let zero = body.constant(0);
    let folded = body.op(CPUI_COPY, &[zero]);
    record(&mut body.fd, folded);
    record_removed_blocks(&mut body.fd, &[block]);
    assert_eq!(body.recorded(), [register(0x24)]);
}

#[test]
fn the_bytes_a_partial_write_left_above_itself_are_not_read() {
    let mut body = Body::new();
    let (whole, low, other) = (body.input(0x20), body.input(0x30), body.input(0x40));
    let skipped = body.constant(1);
    let left = body.append(OpCode::CPUI_SUBPIECE, &[whole, skipped]);
    let at = Address::new(body.register.clone(), 0x21);
    let left = body.fd.new_varnode_out(3, &at, left).unwrap();
    let written = body.op(OpCode::CPUI_PIECE, &[left, low]);
    let moved = body.constant(1);
    let moved = body.op(OpCode::CPUI_SUBPIECE, &[other, moved]);
    let joined = body.op(OpCode::CPUI_PIECE, &[moved, written]);
    assert_eq!(body.reads(joined), [register(0x30), register(0x40)]);
}

#[test]
fn a_dead_value_reads_nothing() {
    let mut body = Body::new();
    let a = body.input(0x20);
    let dead = body.op(CPUI_INT_NEGATE, &[a]);
    body.fd.vbank_mut().get_mut(dead).unwrap().set_consume(0);
    assert!(body.reads(dead).is_empty());
}

#[test]
fn a_parameter_slot_is_read_only_where_no_store_has_overwritten_it() {
    let mut body = Body::new();
    let a = body.input(0x20);
    body.store(8, a);
    let kept = body.load(4);
    let overwritten = body.load(8);
    let both = body.op(CPUI_INT_XOR, &[kept, overwritten]);
    assert_eq!(body.reads(both), [register(0x20), stack(4)]);
}

#[test]
fn a_slot_overwritten_on_one_path_only_is_still_read() {
    let mut body = Body::new();
    let entry = body.block;
    let a = body.input(0x20);
    let writes = body.successor(&[entry]);
    body.store(4, a);
    let skips = body.successor(&[entry]);
    body.successor(&[writes, skips]);
    let merged = body.load(4);
    assert_eq!(body.reads(merged), [register(0x20), stack(4)]);
}

#[test]
fn an_address_is_followed_through_pushes_of_copied_constants() {
    let mut body = Body::new();
    let down = body.constant(-4i32 as u32);
    let step = body.op(CPUI_COPY, &[down]);
    let pushed = body.op(CPUI_INT_ADD, &[body.esp, step]);
    let eight = body.constant(8);
    let at = body.op(CPUI_INT_ADD, &[pushed, eight]);
    let space = body.constant(2);
    let loaded = body.op(CPUI_LOAD, &[space, at]);
    assert_eq!(body.reads(loaded), [stack(4)]);
}

#[test]
fn a_devirtualized_body_records_no_reads() {
    let mut body = Body::new();
    let policy = BodyPolicy {
        residue_rules: true,
        ..Default::default()
    };
    body.fd
        .kuna_set_body(Some(Rc::new(RecoveredBody::with_policy(policy))));
    let a = body.input(0x20);
    let folded = body.op(CPUI_INT_NEGATE, &[a]);
    assert!(body.reads(folded).is_empty());
}

#[test]
fn blocks_removed_before_any_fold_record_nothing() {
    let mut body = Body::new();
    let a = body.input(0x20);
    body.store(-8, a);
    let entry = body.block;
    record_removed_blocks(&mut body.fd, &[entry]);
    assert!(body.recorded().is_empty());
    let zero = body.constant(0);
    let folded = body.op(CPUI_COPY, &[zero]);
    record(&mut body.fd, folded);
    record_removed_blocks(&mut body.fd, &[entry]);
    assert_eq!(body.recorded(), [register(ESP), register(0x20)]);
}
