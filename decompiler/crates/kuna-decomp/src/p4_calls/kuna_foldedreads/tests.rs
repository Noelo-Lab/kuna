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
        Self::with_mba(true)
    }

    fn with_mba(runs: bool) -> Self {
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
        let mut arch = ArchContext::new(manager);
        arch.deobfuscate_mba = runs;
        let arch = Rc::new(arch);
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

    fn register_out(&mut self, op: OpId, offset: u64, size: int4) -> VarnodeId {
        let at = Address::new(self.register.clone(), offset);
        self.fd.new_varnode_out(size, &at, op).unwrap()
    }

    fn part_in_place(&mut self, whole: VarnodeId, at: u64, skipped: u32, size: int4) -> VarnodeId {
        let bytes = self.constant(skipped);
        let part = self.append(OpCode::CPUI_SUBPIECE, &[whole, bytes]);
        self.register_out(part, at + u64::from(skipped), size)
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

fn terms_compared_pair_by_pair(fd: &Funcdata, sum: VarnodeId) -> Vec<VarnodeId> {
    let mask = calc_mask(fd.vbank().get(sum).unwrap().get_size());
    let mut factors = Vec::<(VarnodeId, u64)>::new();
    let mut pending = vec![(sum, 1u64)];
    let mut steps = LINEAR_STEPS;
    while let Some((vn, factor)) = pending.pop() {
        match (steps > 0).then(|| summands(fd, vn)).flatten() {
            Some(parts) => {
                steps -= 1;
                pending.extend(
                    parts
                        .into_iter()
                        .map(|(part, by)| (part, factor.wrapping_mul(by))),
                );
            }
            None => match factors
                .iter_mut()
                .find(|(term, _)| same_value(fd, *term, vn, SAME_DEPTH))
            {
                Some((_, total)) => *total = total.wrapping_add(factor),
                None => factors.push((vn, factor)),
            },
        }
    }
    factors
        .into_iter()
        .filter(|&(_, factor)| factor & mask != 0)
        .map(|(vn, _)| vn)
        .collect()
}

#[test]
fn grouping_terms_by_class_keeps_what_comparing_every_pair_keeps() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut below = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    let codes = [
        CPUI_INT_ADD,
        CPUI_INT_ADD,
        CPUI_INT_SUB,
        CPUI_INT_2COMP,
        CPUI_INT_MULT,
        CPUI_INT_XOR,
        CPUI_INT_DIV,
        CPUI_COPY,
    ];
    let mut compared = 0;
    for _ in 0..40 {
        let mut body = Body::new();
        let mut pool = vec![body.input(0x20), body.input(0x24), body.constant(3)];
        for _ in 0..50 {
            let a = pool[pool.len() - 1 - below(pool.len().min(6))];
            let b = pool[below(pool.len())];
            let code = codes[below(codes.len())];
            let mut inputs = match code {
                CPUI_INT_2COMP | CPUI_COPY => vec![a],
                CPUI_INT_MULT if below(2) == 0 => vec![a, body.constant(below(3) as u32)],
                _ => vec![a, b],
            };
            pool.push(body.op(code, &inputs));
            if below(2) == 0 {
                if matches!(code, CPUI_INT_ADD | CPUI_INT_XOR) {
                    inputs.reverse();
                }
                pool.push(body.op(code, &inputs));
            }
        }
        let (top, copy_of_top) = (pool[pool.len() - 1], pool[pool.len() - 2]);
        pool.push(body.op(CPUI_INT_SUB, &[top, copy_of_top]));
        let mut likeness = Likeness::default();
        for &sum in &pool[2..] {
            if body.fd.vbank().get(sum).unwrap().get_def().is_some() {
                assert_eq!(
                    linear_terms(&body.fd, &mut likeness, sum),
                    terms_compared_pair_by_pair(&body.fd, sum)
                );
            }
        }
        compared += likeness.compared;
    }
    assert!(compared > 1000, "{compared} terms joined a class");
}

#[test]
fn a_chain_longer_than_the_step_limit_keeps_the_same_terms() {
    let mut body = Body::new();
    let (a, b) = (body.input(0x20), body.input(0x24));
    let mut sum = a;
    for round in 0..400 {
        let by = body.constant(round % 5);
        let term = body.op(CPUI_INT_XOR, &[b, by]);
        let code = [CPUI_INT_ADD, CPUI_INT_SUB][(round % 3 == 0) as usize];
        sum = body.op(code, &[sum, term]);
    }
    let kept = linear_terms(&body.fd, &mut Likeness::default(), sum);
    assert_eq!(kept, terms_compared_pair_by_pair(&body.fd, sum));
}

#[test]
fn a_term_is_compared_only_with_terms_of_its_class() {
    let mut body = Body::new();
    let (a, b) = (body.input(0x20), body.input(0x24));
    let mut sum = a;
    for value in 0..100 {
        let by = body.constant(value);
        let first = body.op(CPUI_INT_XOR, &[b, by]);
        let second = body.op(CPUI_INT_XOR, &[by, b]);
        let both = body.op(CPUI_INT_ADD, &[first, second]);
        sum = body.op(CPUI_INT_ADD, &[sum, both]);
    }
    let mut likeness = Likeness::default();
    assert_eq!(linear_terms(&body.fd, &mut likeness, sum).len(), 101);
    assert_eq!(likeness.compared, 100);
}

#[test]
fn equal_divisions_computed_apart_do_not_cancel() {
    let mut body = Body::new();
    let (a, b) = (body.input(0x20), body.input(0x24));
    let first = body.op(CPUI_INT_DIV, &[a, b]);
    let second = body.op(CPUI_INT_DIV, &[a, b]);
    let difference = body.op(CPUI_INT_SUB, &[first, second]);
    assert_eq!(body.reads(difference), [register(0x20), register(0x24)]);
}

fn stored_into_decoded_afresh(
    fd: &Funcdata,
    op: OpId,
    slot: &Address,
    width: int4,
) -> Option<(VarnodeId, bool)> {
    let op = fd.obank().get(op)?;
    let (at, value) = if op.code() == CPUI_STORE {
        (entry_slot(fd, op.get_in(1)?)?, op.get_in(2)?)
    } else {
        let out = op.get_out()?;
        let at = fd.vbank().get(out)?.get_addr().clone();
        if at.get_space()?.get_index() != slot.get_space()?.get_index() {
            return None;
        }
        (at, out)
    };
    let start = at.get_offset();
    let end = start.saturating_add(fd.vbank().get(value)?.get_size() as u64);
    let wanted = slot.get_offset();
    let wanted_end = wanted.saturating_add(width as u64);
    (start < wanted_end && wanted < end).then_some((value, start <= wanted && wanted_end <= end))
}

#[test]
fn a_remembered_store_is_found_where_decoding_it_again_finds_it() {
    let mut body = Body::new();
    let stack = body
        .fd
        .get_arch()
        .manage()
        .get_stack_space()
        .unwrap()
        .clone();
    let (value, unknown) = (body.input(0x20), body.input(0x24));
    for offset in [-8, -3, 0, 4, 5, 8] {
        body.store(offset, value);
    }
    let space = body.constant(2);
    body.append(CPUI_STORE, &[space, unknown, value]);
    let byte = body.part_in_place(value, 0x20, 1, 1);
    body.store(12, byte);
    let copy = body.append(CPUI_COPY, &[value]);
    body.fd
        .new_varnode_out(4, &Address::new(stack.clone(), 16), copy)
        .unwrap();
    let ops = body.fd.bb_ops(body.block);
    let mut stores = Stores::default();
    let mut found = 0;
    for offset in -12i64..24 {
        let slot = Address::new(stack.clone(), stack.wrap_offset(offset as u64));
        for width in [1, 2, 4, 8] {
            for &op in &ops {
                let hit = stored_into(&body.fd, &mut stores, op, &slot, width);
                assert_eq!(hit, stored_into_decoded_afresh(&body.fd, op, &slot, width));
                found += usize::from(hit.is_some());
            }
        }
    }
    assert!(found > 100, "{found} stores overlap a slot");
    assert_eq!(stores.decodes, 8);
}

#[test]
fn each_load_is_charged_for_every_op_but_each_store_is_decoded_once() {
    let mut body = Body::new();
    let value = body.input(0x20);
    for at in 0..20 {
        body.store(100 + 4 * at, value);
    }
    let loads: Vec<VarnodeId> = (0..10).map(|at| body.load(4 * at)).collect();
    let mut reads = FoldedReads::default();
    let mut stores = Stores::default();
    let mut ops_before_a_load = 0;
    for (index, load) in loads.into_iter().enumerate() {
        let def = body.fd.vbank().get(load).unwrap().get_def().unwrap();
        let at = body.fd.obank().get(def).unwrap().get_in(1).unwrap();
        let slot = entry_slot(&body.fd, at).unwrap();
        let stored = reads.load_from_stack(&body.fd, &mut stores, def, slot, 4);
        assert!(stored.is_empty());
        ops_before_a_load += 2 * 20 + 2 * index + 1;
    }
    assert_eq!(reads.scanned, ops_before_a_load);
    assert_eq!(stores.decodes, 20);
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
fn a_comparison_folded_while_mba_does_not_run_notes_nothing() {
    let mut body = Body::with_mba(false);
    let (a, b) = (body.input(0x20), body.input(0x24));
    let sum = body.op(CPUI_INT_ADD, &[a, b]);
    assert!(body.reads(sum).is_empty());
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
    let left = body.part_in_place(whole, 0x20, 1, 3);
    let low = body.part_in_place(low, 0x30, 0, 1);
    let written = body.op(OpCode::CPUI_PIECE, &[left, low]);
    let moved = body.constant(1);
    let moved = body.op(OpCode::CPUI_SUBPIECE, &[other, moved]);
    let joined = body.op(OpCode::CPUI_PIECE, &[moved, written]);
    assert_eq!(body.reads(joined), [register(0x30), register(0x40)]);
}

#[test]
fn a_high_byte_moved_into_a_low_byte_is_read() {
    let mut body = Body::new();
    let (from, into) = (body.input(0x20), body.input(0x30));
    let high_byte = body.part_in_place(from, 0x20, 1, 1);
    let rest = body.part_in_place(into, 0x30, 1, 3);
    let joined = body.op(OpCode::CPUI_PIECE, &[rest, high_byte]);
    assert_eq!(body.reads(joined), [register(0x20)]);
}

#[test]
fn the_middle_byte_a_partial_write_left_in_place_is_not_read() {
    let mut body = Body::new();
    let (whole, low) = (body.input(0x20), body.input(0x30));
    let upper = body.part_in_place(whole, 0x20, 2, 2);
    let middle = body.part_in_place(whole, 0x20, 1, 1);
    let low = body.part_in_place(low, 0x30, 0, 1);
    let left = body.append(OpCode::CPUI_PIECE, &[upper, middle]);
    let left = body.register_out(left, 0x21, 3);
    let joined = body.op(OpCode::CPUI_PIECE, &[left, low]);
    assert_eq!(body.reads(joined), [register(0x30)]);
}

#[test]
fn a_high_part_merged_with_a_computed_value_is_read() {
    for (computed, expected) in [
        (false, vec![register(0x30)]),
        (true, vec![register(0x20), register(0x30), register(0x40)]),
    ] {
        let mut body = Body::new();
        let (whole, low, other) = (body.input(0x20), body.input(0x30), body.input(0x40));
        let kept = body.part_in_place(whole, 0x20, 1, 3);
        let second = if computed {
            let skipped = body.constant(1);
            let moved = body.append(OpCode::CPUI_SUBPIECE, &[other, skipped]);
            body.register_out(moved, 0x21, 3)
        } else {
            body.part_in_place(whole, 0x20, 1, 3)
        };
        let merged = body.append(OpCode::CPUI_MULTIEQUAL, &[kept, second]);
        let merged = body.register_out(merged, 0x21, 3);
        let low = body.part_in_place(low, 0x30, 0, 1);
        let joined = body.op(OpCode::CPUI_PIECE, &[merged, low]);
        assert_eq!(body.reads(joined), expected);
    }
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
