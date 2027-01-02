//! `tests/stages/kuna-carmel-live-frame.xml` covers the pass end to end.

use super::*;
use crate::context::{ArchContext, BlockId};
use kuna_base::error::KunaError;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpaceManager, ConstantSpace, RegisterLookup, UniqueSpace, VarnodeStorage,
};

const SP: u64 = 0x20;
const PENDING: u64 = 0x40;
const ECFG: u64 = 0x80;

struct Names;

impl RegisterLookup for Names {
    fn get_register(&self, _: &str) -> KunaResult<VarnodeStorage> {
        Err(KunaError::lowlevel("name lookup unused"))
    }
    fn get_register_name(&self, _: &Rc<AddrSpace>, off: u64, _: i32) -> String {
        match off {
            PENDING => "pendingSp".to_string(),
            ECFG => "ecfg".to_string(),
            _ => String::new(),
        }
    }
    fn get_exact_register_name(&self, space: &Rc<AddrSpace>, off: u64, size: i32) -> String {
        self.get_register_name(space, off, size)
    }
}

fn input(fd: &mut Funcdata, off: u64) -> VarnodeId {
    let register = Rc::clone(fd.get_arch().manage().get_space_by_name("register").unwrap());
    let vn = fd.new_varnode(2, &Address::new(register, off), None);
    fd.set_input_varnode(vn).unwrap()
}

fn op(fd: &mut Funcdata, block: BlockId, code: OpCode, inputs: &[VarnodeId]) -> VarnodeId {
    let op = fd.new_op(inputs.len() as int4, fd.get_address().clone());
    fd.op_set_opcode_code(op, code);
    let out = fd.new_unique_out(2, op).unwrap();
    for (i, &vn) in inputs.iter().enumerate() {
        fd.op_set_input(op, vn, i as int4).unwrap();
    }
    fd.op_insert_end(op, block);
    out
}

fn function(count: usize, edges: &[(usize, usize)]) -> (Funcdata, Vec<BlockId>) {
    let mut manage = AddrSpaceManager::new();
    manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let register = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR, "register", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1,
    ));
    manage.insert_space(Rc::clone(&register)).unwrap();
    for (index, name) in [(3, "data"), (4, "code")] {
        manage.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR, name, false, 2, 1, index, addrspace_flags::hasphysical, 1, 1,
        ))).unwrap();
    }
    manage.set_register_lookup(Rc::new(Names));
    let entry = Address::new(register, 0x1000);
    let mut fd = Funcdata::new("f", "f", Rc::new(ArchContext::new(manage)), entry, 0x1000_0000, 0x40).unwrap();
    let root = fd.bblocks_root_pub();
    let blocks: Vec<_> = (0..count).map(|_| fd.bblocks_mut().new_block_basic(root)).collect();
    for &(from, to) in edges {
        fd.bblocks_mut().add_edge(blocks[from], blocks[to]);
    }
    (fd, blocks)
}

/// Eight joins in a row, each of the one before it with itself, have 256 paths to the
/// first. The offset still moves to where `sp` enters.
#[test]
fn joins_that_paths_share_count_once() {
    const COUNT: usize = 8;
    let skips = (0..2 * COUNT).step_by(2).flat_map(|top| [(top, top + 1), (top, top + 2), (top + 1, top + 2)]);
    let (mut fd, blocks) = function(2 * COUNT + 1, &skips.collect::<Vec<_>>());
    let (sp, pending) = (input(&mut fd, SP), input(&mut fd, PENDING));
    let mut joined = op(&mut fd, blocks[2], OpCode::CPUI_MULTIEQUAL, &[sp, pending]);
    for i in 2..=COUNT {
        joined = op(&mut fd, blocks[2 * i], OpCode::CPUI_MULTIEQUAL, &[joined, joined]);
    }
    let down = fd.new_constant(2, 0xffff);
    let address = op(&mut fd, blocks[2 * COUNT], OpCode::CPUI_INT_ADD, &[joined, down]);

    let mut frame = Frame { sp, size: 2, slots: BTreeMap::new(), joined: BTreeMap::new() };
    assert!(frame.resolve(&mut fd).unwrap());
    let mut vn = address;
    for _ in 0..COUNT {
        let join = def(&fd, settled(&fd, vn), OpCode::CPUI_MULTIEQUAL).expect("a join");
        vn = fd.obank().get(join).unwrap().get_in(0).unwrap();
    }
    assert_eq!(frame.offset(&fd, vn), Some(0xffff));
}

/// `t = join(sp, pendingSp) - 1`, then `join(t, other) + 1` through copies.
/// The second join never reads a frame address directly. The word it names
/// on the path of the frame is the one at the entry `sp`, not next to it.
#[test]
fn a_copied_sum_reaches_the_next_join() {
    for code in [OpCode::CPUI_COPY, OpCode::CPUI_CAST] {
        let (mut fd, blocks) = function(5, &[(0, 1), (0, 2), (1, 2), (2, 3), (2, 4), (3, 4)]);
        let (sp, pending, other) = (input(&mut fd, SP), input(&mut fd, PENDING), input(&mut fd, 0x60));
        let first = op(&mut fd, blocks[2], OpCode::CPUI_MULTIEQUAL, &[sp, pending]);
        let down = fd.new_constant(2, 0xffff);
        let below = op(&mut fd, blocks[2], OpCode::CPUI_INT_ADD, &[first, down]);
        let copy = op(&mut fd, blocks[2], code, &[below]);
        let second = op(&mut fd, blocks[4], OpCode::CPUI_MULTIEQUAL, &[copy, other]);
        let copy = op(&mut fd, blocks[4], code, &[second]);
        let up = fd.new_constant(2, 1);
        let address = op(&mut fd, blocks[4], OpCode::CPUI_INT_ADD, &[copy, up]);

        let mut frame = Frame { sp, size: 2, slots: BTreeMap::new(), joined: BTreeMap::new() };
        assert!(frame.resolve(&mut fd).unwrap());

        let path = |vn, slot| {
            let join = def(&fd, settled(&fd, vn), OpCode::CPUI_MULTIEQUAL).expect("a join");
            fd.obank().get(join).unwrap().get_in(slot).unwrap()
        };
        let inner = path(address, 0);
        assert_eq!(frame.offset(&fd, path(inner, 0)), Some(0));
        assert_eq!(frame.offset(&fd, path(inner, 1)), None);
        let (base, constant) = sum(&fd, def(&fd, path(address, 1), OpCode::CPUI_INT_ADD).unwrap()).unwrap();
        assert_eq!((base, constant), (other, 1));
    }
}

/// `p = join(sp, p)` in a loop names the word at the entry `sp`. `p + 1` would
/// step off that word, so the join then keeps the register.
#[test]
fn a_loop_takes_the_address_of_the_entry_word() {
    for steps in [false, true] {
        let (mut fd, blocks) = function(3, &[(0, 1), (1, 1), (1, 2)]);
        let sp = input(&mut fd, SP);
        let pointer = op(&mut fd, blocks[1], OpCode::CPUI_MULTIEQUAL, &[sp, sp]);
        let join = def(&fd, pointer, OpCode::CPUI_MULTIEQUAL).unwrap();
        fd.op_set_input(join, pointer, 1).unwrap();
        let one = fd.new_constant(2, 1);
        let code = if steps { OpCode::CPUI_INT_ADD } else { OpCode::CPUI_INT_EQUAL };
        op(&mut fd, blocks[2], code, &[pointer, one]);

        let mut frame = Frame { sp, size: 2, slots: BTreeMap::new(), joined: BTreeMap::new() };
        assert_eq!(frame.resolve(&mut fd).unwrap(), !steps);
        let entry = fd.obank().get(join).unwrap().get_in(0).unwrap();
        assert_eq!(entry == sp, steps);
        assert_eq!(frame.offset(&fd, entry), Some(0));
        assert!(!frame.resolve(&mut fd).unwrap());
    }
}

#[test]
fn an_acyclic_delayed_join_still_reaches_the_entry_slot() {
    let (mut fd, b) = function(4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
    let sp = input(&mut fd, SP);
    let other = input(&mut fd, 0x60);
    let register = Rc::clone(fd.get_arch().manage().get_space_by_name("register").unwrap());
    let phi = fd.new_op(2, fd.get_address().clone());
    fd.op_set_opcode_code(phi, OpCode::CPUI_MULTIEQUAL);
    let saved = fd.new_varnode_out(2, &Address::new(register, PENDING), phi).unwrap();
    fd.op_set_input(phi, sp, 0).unwrap();
    fd.op_set_input(phi, other, 1).unwrap();
    fd.op_insert_end(phi, b[3]);
    let delta = fd.new_constant(2, 0xfffe);
    let word = op(&mut fd, b[3], OpCode::CPUI_INT_ADD, &[saved, delta]);
    let mut frame = Frame { sp, size: 2, slots: BTreeMap::new(), joined: BTreeMap::new() };
    assert!(frame.resolve(&mut fd).unwrap());
    let join = def(&fd, settled(&fd, word), OpCode::CPUI_MULTIEQUAL).unwrap();
    let inputs = fd.obank().get(join).unwrap();
    assert_eq!(frame.offset(&fd, inputs.get_in(0).unwrap()), Some(0xfffe));
    let add = def(&fd, inputs.get_in(1).unwrap(), OpCode::CPUI_INT_ADD).unwrap();
    assert_eq!(sum(&fd, add), Some((other, 0xfffe)));
    assert!(!frame.resolve(&mut fd).unwrap());
}

/// A saved SP can itself be defined by the backedge. The saved edge keeps
/// its own addition; only the entry edge becomes a frame slot.
#[test]
fn a_delayed_word_ends_the_frame_walk_even_when_it_copies_the_join() {
    let (mut fd, b) = function(4, &[(0, 1), (1, 2), (2, 1), (1, 3)]);
    let sp = input(&mut fd, SP);
    let addr = op(&mut fd, b[1], OpCode::CPUI_MULTIEQUAL, &[sp, sp]);
    let phi = def(&fd, addr, OpCode::CPUI_MULTIEQUAL).unwrap();
    let copy = fd.new_op(1, fd.get_address().clone());
    fd.op_set_opcode_code(copy, OpCode::CPUI_COPY);
    let register = Rc::clone(fd.get_arch().manage().get_space_by_name("register").unwrap());
    let saved = fd.new_varnode_out(2, &Address::new(register, PENDING), copy).unwrap();
    fd.op_set_input(copy, addr, 0).unwrap();
    fd.op_insert_end(copy, b[2]);
    fd.op_set_input(phi, saved, 1).unwrap();
    let delta = fd.new_constant(2, 0xfffe);
    let word = op(&mut fd, b[3], OpCode::CPUI_INT_ADD, &[addr, delta]);
    let mut frame = Frame { sp, size: 2, slots: BTreeMap::new(), joined: BTreeMap::new() };
    assert!(frame.resolve(&mut fd).unwrap());
    let join = def(&fd, settled(&fd, word), OpCode::CPUI_MULTIEQUAL).unwrap();
    let inputs = fd.obank().get(join).unwrap();
    assert_eq!(frame.offset(&fd, inputs.get_in(0).unwrap()), Some(0xfffe));
    let add = def(&fd, inputs.get_in(1).unwrap(), OpCode::CPUI_INT_ADD).unwrap();
    assert_eq!(sum(&fd, add), Some((saved, 0xfffe)));
    assert!(!frame.resolve(&mut fd).unwrap());
}

/// A delayed PHI is a base both on its own and as an input of the next join.
#[test]
fn a_named_delayed_join_keeps_its_backedge_offset() {
    let (mut fd, b) = function(4, &[(0, 1), (0, 2), (1, 2), (2, 1), (2, 3)]);
    let sp = input(&mut fd, SP);
    let register = Rc::clone(fd.get_arch().manage().get_space_by_name("register").unwrap());
    let phi = fd.new_op(2, fd.get_address().clone());
    fd.op_set_opcode_code(phi, OpCode::CPUI_MULTIEQUAL);
    let saved = fd.new_varnode_out(2, &Address::new(register, PENDING), phi).unwrap();
    let addr = op(&mut fd, b[2], OpCode::CPUI_MULTIEQUAL, &[sp, saved]);
    fd.op_set_input(phi, sp, 0).unwrap();
    fd.op_set_input(phi, addr, 1).unwrap();
    fd.op_insert_end(phi, b[1]);
    let delta = fd.new_constant(2, 0xfffe);
    let direct = op(&mut fd, b[1], OpCode::CPUI_INT_ADD, &[saved, delta]);
    let word = op(&mut fd, b[3], OpCode::CPUI_INT_ADD, &[addr, delta]);
    let mut frame = Frame { sp, size: 2, slots: BTreeMap::new(), joined: BTreeMap::new() };
    assert!(frame.resolve(&mut fd).unwrap());
    let join = def(&fd, settled(&fd, word), OpCode::CPUI_MULTIEQUAL).unwrap();
    let inputs = fd.obank().get(join).unwrap();
    assert_eq!(frame.offset(&fd, inputs.get_in(0).unwrap()), Some(0xfffe));
    for out in [direct, inputs.get_in(1).unwrap()] {
        let add = def(&fd, out, OpCode::CPUI_INT_ADD).unwrap();
        assert_eq!(sum(&fd, add), Some((saved, 0xfffe)));
    }
    assert!(!frame.resolve(&mut fd).unwrap());
}

/// The loop pushes two words and pops them after an indirect call. A delayed
/// SP can replace the base; only the balanced path has a fixed local slot.
#[test]
fn a_balanced_callback_loop_keeps_the_saved_word() {
    for (pop, alternate, balanced) in [(2, PENDING, true), (1, PENDING, false), (2, ECFG, false)] {
        let (mut fd, blocks) = function(5, &[(0, 1), (1, 2), (1, 3), (2, 3), (3, 1), (3, 4)]);
        let sp = input(&mut fd, SP);
        let other = input(&mut fd, alternate);
        let header = op(&mut fd, blocks[1], OpCode::CPUI_MULTIEQUAL, &[sp, sp]);
        let minus_two = fd.new_constant(2, 0xfffe);
        let pushed = op(&mut fd, blocks[1], OpCode::CPUI_INT_ADD, &[header, minus_two]);
        let after = op(&mut fd, blocks[3], OpCode::CPUI_MULTIEQUAL, &[pushed, other]);
        let amount = fd.new_constant(2, pop);
        let next = op(&mut fd, blocks[3], OpCode::CPUI_INT_ADD, &[after, amount]);
        let join = def(&fd, header, OpCode::CPUI_MULTIEQUAL).unwrap();
        fd.op_set_input(join, next, 1).unwrap();
        let mut frame = Frame { sp, size: 2, slots: BTreeMap::new(), joined: BTreeMap::new() };
        assert_eq!(frame.resolve(&mut fd).unwrap(), balanced);
        if balanced {
            let slot = def(&fd, settled(&fd, pushed), OpCode::CPUI_MULTIEQUAL).unwrap();
            let address = fd.obank().get(slot).unwrap().get_in(0).unwrap();
            assert_eq!(frame.offset(&fd, address), Some(0xfffe));
        }
        assert!(!frame.resolve(&mut fd).unwrap());
    }
}

/// `*p = frame; q = *p; q[2]` needs an array at `frame`, but only where `q` is that word.
#[test]
fn only_the_stored_address_read_back_makes_an_array() {
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Do {
        Frame,
        ByMode,
        ByOne,
        ByAny,
        Other,
        OtherInCode,
        OtherOnOnePath,
        Load,
    }
    use Do::*;
    for (steps, size, from, through, reaches) in [
        (&[Frame, Load][..], 2, "data", "data", true),
        (&[ByMode, Load], 2, "data", "data", true),
        (&[Other, Frame, Load], 2, "data", "data", true),
        (&[Frame, Load, Other], 2, "data", "data", true),
        (&[Frame, OtherInCode, Load], 2, "data", "data", true),
        (&[Frame, OtherOnOnePath, Load], 2, "data", "data", true),
        (&[Load, Frame], 2, "data", "data", false),
        (&[Frame, Other, Load], 2, "data", "data", false),
        (&[ByOne, Load], 2, "data", "data", false),
        (&[ByAny, Load], 2, "data", "data", false),
        (&[Frame, Load], 1, "data", "data", false),
        (&[Frame, Load], 2, "code", "data", false),
        (&[Frame, Load], 2, "data", "code", false),
    ] {
        let (mut fd, blocks) = function(3, &[(0, 1), (0, 2), (1, 2)]);
        let root = fd.bblocks_root_pub();
        fd.bblocks_mut().calc_forward_dominator(root, &[blocks[0]]);
        let (frame, place, other) = (input(&mut fd, 0x60), input(&mut fd, 0x62), input(&mut fd, 0x64));
        let (mode, any) = (input(&mut fd, ECFG), input(&mut fd, 0x66));
        let space = |fd: &mut Funcdata, name: &str| {
            let space = Rc::clone(fd.get_arch().manage().get_space_by_name(name).unwrap());
            fd.new_varnode_space(&space)
        };
        let mut block = blocks[0];
        let mut loaded = None;
        for &step in steps {
            let shifted = |fd: &mut Funcdata, amount| op(fd, block, OpCode::CPUI_INT_SRIGHT, &[frame, amount]);
            let value = match step {
                Frame => frame,
                Other | OtherInCode | OtherOnOnePath => other,
                ByAny => shifted(&mut fd, any),
                ByOne => {
                    let one = fd.new_constant(2, 1);
                    shifted(&mut fd, one)
                }
                ByMode => {
                    let (five, one) = (fd.new_constant(2, 5), fd.new_constant(2, 1));
                    let bit = op(&mut fd, block, OpCode::CPUI_INT_RIGHT, &[mode, five]);
                    let amount = op(&mut fd, block, OpCode::CPUI_INT_AND, &[bit, one]);
                    shifted(&mut fd, amount)
                }
                Load => {
                    let id = space(&mut fd, from);
                    let load = fd.new_op(2, fd.get_address().clone());
                    fd.op_set_opcode_code(load, OpCode::CPUI_LOAD);
                    loaded = Some(fd.new_unique_out(size, load).unwrap());
                    fd.op_set_input(load, id, 0).unwrap();
                    fd.op_set_input(load, place, 1).unwrap();
                    fd.op_insert_end(load, block);
                    continue;
                }
            };
            let id = space(&mut fd, if step == OtherInCode { "code" } else { "data" });
            let store = fd.new_op(3, fd.get_address().clone());
            fd.op_set_opcode_code(store, OpCode::CPUI_STORE);
            for (slot, vn) in [id, place, value].into_iter().enumerate() {
                fd.op_set_input(store, vn, slot as int4).unwrap();
            }
            fd.op_insert_end(store, if step == OtherOnOnePath { blocks[1] } else { block });
            if step == OtherOnOnePath {
                block = blocks[2];
            }
        }
        let q = loaded.unwrap();
        let id = space(&mut fd, through);
        let access = |fd: &mut Funcdata, at, store, bytes| {
            let op = fd.new_op(if store { 3 } else { 2 }, fd.get_address().clone());
            if store {
                fd.op_set_opcode_code(op, OpCode::CPUI_STORE);
                let value = fd.new_constant(bytes, 1);
                fd.op_set_input(op, value, 2).unwrap();
            } else {
                fd.op_set_opcode_code(op, OpCode::CPUI_LOAD);
                fd.new_unique_out(bytes, op).unwrap();
            }
            fd.op_set_input(op, id, 0).unwrap();
            fd.op_set_input(op, at, 1).unwrap();
            fd.op_insert_end(op, blocks[2]);
        };
        let check = |fd: &Funcdata, bytes| {
            let expected = if reaches { bytes } else { 0 };
            assert_eq!(accessed_extent(fd, frame, 2), (0, expected), "{steps:?} {size} {from} {through}");
        };
        access(&mut fd, q, false, 4);
        check(&fd, 4);
        let two = fd.new_constant(size, 2);
        let third = op(&mut fd, blocks[2], OpCode::CPUI_INT_ADD, &[q, two]);
        access(&mut fd, third, false, 2);
        check(&fd, 6);
        access(&mut fd, third, false, 4);
        check(&fd, 8);
        let four = fd.new_constant(size, 4);
        let fifth = op(&mut fd, blocks[2], OpCode::CPUI_INT_ADD, &[q, four]);
        access(&mut fd, fifth, true, 4);
        check(&fd, 12);
        let minus_one = fd.new_constant(size, calc_mask(size));
        let prev = op(&mut fd, blocks[2], OpCode::CPUI_INT_ADD, &[q, minus_one]);
        access(&mut fd, prev, true, 2);
        assert_eq!(accessed_extent(&fd, frame, 2).0, 0);
        access(&mut fd, q, false, 2);
        let before = |fd: &Funcdata, bytes| assert_eq!(accessed_extent(fd, frame, 2).0, if reaches { bytes } else { 0 });
        before(&fd, 2);
        let minus_three = fd.new_constant(size, calc_mask(size) - 2);
        let far = op(&mut fd, blocks[2], OpCode::CPUI_INT_ADD, &[q, minus_three]);
        access(&mut fd, far, true, 2);
        before(&fd, 2);
        let minus_two = fd.new_constant(size, calc_mask(size) - 1);
        let middle = op(&mut fd, blocks[2], OpCode::CPUI_INT_ADD, &[q, minus_two]);
        access(&mut fd, middle, true, 1);
        before(&fd, 2);
        access(&mut fd, middle, false, 2);
        before(&fd, 6);
    }
}
