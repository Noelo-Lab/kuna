use super::*;

use kuna_base::space::{addrspace_flags, AddrSpace, ConstantSpace, JoinSpace, UniqueSpace, VarnodeStorage};

use crate::context::{ArchContext, TypeOp};

const A0: u64 = 0;
const A1: u64 = 8;
const SCRATCH: u64 = 0x40;

fn build() -> Funcdata {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let physical = addrspace_flags::hasphysical;
    let register = AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 4, 1, 2, physical, 1, 1);
    m.insert_space(Rc::new(register)).unwrap();
    m.insert_space(Rc::new(JoinSpace::new(3, false))).unwrap();
    m.insert_space(Rc::new(kuna_base::space::IopSpace::new(4))).unwrap();
    let glb = Rc::new(ArchContext::new(m));
    let entry = Address::new(Rc::clone(glb.manage().get_space_by_name("register").unwrap()), 0x1000);
    Funcdata::new("func", "func", glb, entry, 0x1000_0000, 0x40).unwrap()
}

fn reg(fd: &Funcdata, off: u64) -> Address {
    Address::new(Rc::clone(fd.get_arch().manage().get_space_by_name("register").unwrap()), off)
}

fn input(fd: &mut Funcdata, off: u64, size: int4) -> VarnodeId {
    let vn = fd.new_varnode(size, &reg(fd, off), None);
    fd.set_input_varnode(vn).unwrap()
}

fn op(fd: &mut Funcdata, code: OpCode, inputs: &[VarnodeId]) -> OpId {
    let op = fd.new_op(inputs.len() as int4, reg(fd, 0x1000));
    fd.obank_mut().change_opcode(op, TypeOp::new(code, 0, format!("{code:?}")));
    for (i, &vn) in inputs.iter().enumerate() {
        fd.op_set_input(op, vn, i as int4).unwrap();
    }
    op
}

fn make(fd: &mut Funcdata, code: OpCode, inputs: &[VarnodeId], off: u64, size: int4) -> VarnodeId {
    let op = op(fd, code, inputs);
    fd.new_varnode_out(size, &reg(fd, off), op).unwrap()
}

/// `[off, off+size)` of `vn`, held at `at`.
fn cut(fd: &mut Funcdata, vn: VarnodeId, off: u64, at: u64, size: int4) -> VarnodeId {
    let off = fd.new_constant(4, off);
    make(fd, OpCode::CPUI_SUBPIECE, &[vn, off], at, size)
}

#[test]
fn a_failed_attempt_does_not_prove_the_next() {
    let mut fd = build();
    let (low, high) = (input(&mut fd, A0, 4), input(&mut fd, A1, 4));
    make(&mut fd, OpCode::CPUI_PIECE, &[high, low], SCRATCH, 8);
    make(&mut fd, OpCode::CPUI_INT_ADD, &[low, low], SCRATCH + 8, 4);
    let mut walk = Together::default();
    assert!(!walk.holds(&fd, high, low));
    assert!(!walk.holds(&fd, high, low));
    assert_eq!(walk.joins, 0);
}

#[test]
fn halves_that_only_go_round_a_loop_are_not_one_value() {
    let mut fd = build();
    let (low, high) = (input(&mut fd, A0, 4), input(&mut fd, A1, 4));
    let mut round = |vn: VarnodeId, at: u64| {
        let phi = op(&mut fd, OpCode::CPUI_MULTIEQUAL, &[vn, vn]);
        let out = fd.new_varnode_out(4, &reg(&fd, at), phi).unwrap();
        fd.op_set_input(phi, out, 1).unwrap();
        out
    };
    let (l, h) = (round(low, A0), round(high, A1));
    assert!(!are_one_value(&fd, high, low));
    let joined = make(&mut fd, OpCode::CPUI_PIECE, &[h, l], SCRATCH, 8);
    op(&mut fd, OpCode::CPUI_RETURN, &[joined]);
    assert!(are_one_value(&fd, high, low));
}

#[test]
fn rebuilding_the_register_is_not_a_joint_read() {
    for extension in [None, Some(OpCode::CPUI_INT_SEXT), Some(OpCode::CPUI_INT_ZEXT)] {
        let mut fd = build();
        let (low, high) = (input(&mut fd, A0, 2), input(&mut fd, A0 + 2, 2));
        let joined = make(&mut fd, OpCode::CPUI_PIECE, &[high, low], SCRATCH, 4);
        let whole = match extension {
            Some(code) => make(&mut fd, code, &[joined], SCRATCH + 4, 5),
            None => joined,
        };
        cut(&mut fd, whole, 0, SCRATCH + 10, 2);
        cut(&mut fd, whole, 2, SCRATCH + 12, 2);
        assert!(!are_one_value(&fd, high, low));
        // A two-byte load across the boundary really does need both words.
        cut(&mut fd, whole, 1, SCRATCH + 14, 2);
        assert!(are_one_value(&fd, high, low));
    }
}

/// A positional convention with two extended argument slots, their word
/// aliases, and a result that is either the first slot or both of them.
fn paired_model(fd: &mut Funcdata) {
    use crate::dtype::type_class::TYPECLASS_GENERAL;
    use crate::fspec::{param_entry_flags, ProtoModel};
    use kuna_num::pcoderaw::VarnodeData;

    let mgr = fd.get_arch().manage();
    let mut model = ProtoModel::new(mgr);
    model.build_param_list("standard").unwrap();
    let entry = |at: Address, size, prev: &[ParamEntry]| {
        ParamEntry::seed(
            prev.len() as int4, TYPECLASS_GENERAL, at.get_space().unwrap().clone(), at.get_offset(),
            size, 1, 0, 0, true, false, prev, mgr,
        ).unwrap()
    };
    let inputs = model.input_mut();
    inputs.set_positional();
    for offset in [A0, A1] {
        for word in [offset, offset + 2] {
            inputs.push_entry(entry(reg(fd, word), 2, inputs.get_entry()));
        }
        let mut wide = entry(reg(fd, offset), 4, inputs.get_entry());
        let physical = VarnodeData { space: reg(fd, offset).get_space().cloned(), offset, size: 5 };
        wide.register_extension = crate::p4_calls::kuna_registerslots::declared(
            Some(physical), 4, 0, param_entry_flags::SMALLSIZE_SEXT,
        );
        inputs.push_entry(wide);
    }
    inputs.finish_decode();
    let outputs = model.output_mut();
    outputs.set_positional();
    outputs.push_entry(entry(reg(fd, A0), 4, &[]));
    let pieces = [A1, A0].map(|offset| VarnodeStorage { space: reg(fd, offset).get_space().cloned(), offset, size: 4 });
    let pair = mgr.find_add_join(&pieces, 0).unwrap().get_unified().get_addr();
    outputs.push_entry(entry(pair, 8, outputs.get_entry()));
    outputs.finish_decode();
    fd.get_func_proto_mut().set_model(Some(Rc::new(model)));
}

#[test]
fn three_return_words_skip_the_first_accumulators_guard_bytes() {
    let mut fd = build();
    paired_model(&mut fd);
    for last in [A1, A0 + 4, A1 + 2] {
        let mut active = ParamActive::new(false);
        for (i, at) in [A0, A0 + 2, last].into_iter().enumerate() {
            active.register_trial(&reg(&fd, at), 2);
            active.get_trial_mut(i as int4).set_entry(Some(1), 2 * i as int4);
        }
        let result = word_result(&fd, &active, 3, 6);
        if last == A1 {
            let parts = pieces_of(fd.get_arch().manage(), &result.unwrap(), 6).unwrap();
            assert_eq!(parts, [(reg(&fd, A0), 4), (reg(&fd, A1), 2)]);
        } else {
            assert!(result.is_none());
        }
    }
}

#[test]
fn only_identical_reads_of_the_return_register_are_a_test() {
    let mut fd = build();
    paired_model(&mut fd);
    let at = reg(&fd, A1);
    let a = input(&mut fd, A1, 5);
    let b = input(&mut fd, A0, 5);
    let x = make(&mut fd, OpCode::CPUI_COPY, &[a], SCRATCH, 5);
    let y = make(&mut fd, OpCode::CPUI_COPY, &[a], SCRATCH + 8, 5);
    let one = fd.new_constant(5, 1);
    let newer = make(&mut fd, OpCode::CPUI_INT_ADD, &[a, one], A1, 5);
    for code in [OpCode::CPUI_INT_OR, OpCode::CPUI_INT_AND] {
        for (inputs, test) in [([x, y], true), ([x, newer], false), ([x, b], false), ([b, b], false)] {
            let value = make(&mut fd, code, &inputs, A1, 5);
            let out = cut(&mut fd, value, 0, A1, 4);
            assert_eq!(trial_source(&fd, out, &at), if test { None } else { Some(out) });
        }
    }
}

#[test]
fn an_unknown_call_is_not_evidence_of_a_written_high_register() {
    let mut fd = build();
    paired_model(&mut fd);
    let at = reg(&fd, A1);
    let old = input(&mut fd, A1, 4);
    let target = fd.new_constant(4, 0x2000);
    let call = op(&mut fd, OpCode::CPUI_CALL, &[target]);
    let root = fd.bblocks_ref().root.unwrap();
    let block = fd.bblocks_mut().new_block_basic(root);
    fd.op_insert_end(call, block);
    fd.push_call_specs(FuncCallSpecs::new(call, reg(&fd, 0x2000)));
    let create = fd.new_indirect_creation(call, &at, 4, true);
    let unknown = fd.obank().get(create).unwrap().get_out().unwrap();
    let constant = fd.new_constant(4, 21);
    let written = make(&mut fd, OpCode::CPUI_COPY, &[constant], A1, 4);
    let maybe_kept = make(&mut fd, OpCode::CPUI_MULTIEQUAL, &[unknown, old], A1, 4);
    let maybe_set = make(&mut fd, OpCode::CPUI_MULTIEQUAL, &[old, written], A1, 4);
    assert!(trial_source(&fd, maybe_kept, &at).is_none());
    assert_eq!(trial_source(&fd, maybe_set, &at), Some(maybe_set));
    assert_eq!(trial_source(&fd, unknown, &at), Some(unknown));
}

#[test]
fn a_join_is_followed_to_the_bytes_that_are_read() {
    let mut fd = build();
    // The upper word is the caller's, the lower one is not.
    let kept = input(&mut fd, A1 + 2, 2);
    let other = input(&mut fd, SCRATCH, 2);
    let long = make(&mut fd, OpCode::CPUI_PIECE, &[kept, other], A1, 4);
    let untouched = |fd: &Funcdata, vn: VarnodeId, at: u64, size: int4| {
        let at = reg(fd, at);
        let mut origin = Origin::new(fd, &at);
        origin.of(whole(vn, size)).unwrap().untouched()
    };
    assert!(untouched(&fd, long, A1, 4));
    let (low, high) = (cut(&mut fd, long, 0, A1, 2), cut(&mut fd, long, 2, A1 + 2, 2));
    assert!(!untouched(&fd, low, A1, 2));
    assert!(untouched(&fd, high, A1 + 2, 2));
    // In another register it has been moved.
    assert!(!untouched(&fd, long, A0, 4));
}

#[test]
fn only_bytes_in_their_own_place_come_from_a_pair() {
    let mut fd = build();
    let piece = |fd: &Funcdata, off: u64| VarnodeStorage { space: reg(fd, off).get_space().cloned(), offset: off, size: 4 };
    let pieces = [piece(&fd, A1), piece(&fd, A0)];
    let pair = fd.get_arch().manage().find_add_join(&pieces, 0).unwrap().get_unified().get_addr();
    let target = fd.new_constant(4, 0);
    let call = op(&mut fd, OpCode::CPUI_CALL, &[target]);
    let result = fd.new_varnode_out(8, &pair, call).unwrap();
    let from = |fd: &Funcdata, vn: VarnodeId, at: u64| Origin::new(fd, &reg(fd, at)).of(whole(vn, 4));
    let (low, high) = (cut(&mut fd, result, 0, A0, 4), cut(&mut fd, result, 4, A1, 4));
    assert!(from(&fd, low, A0) == Some(Source::Pair(call)));
    assert!(from(&fd, high, A1) == Some(Source::Pair(call)));
    // The upper half handed on as the lower one is a number of its own.
    let moved = make(&mut fd, OpCode::CPUI_COPY, &[high], A0, 4);
    assert!(from(&fd, moved, A0) == Some(Source::Other));
    // So is a half with a word of the function's own.
    let (word, own) = (cut(&mut fd, result, 4, A1, 2), input(&mut fd, SCRATCH, 2));
    let mixed = make(&mut fd, OpCode::CPUI_PIECE, &[own, word], A1, 4);
    assert!(from(&fd, mixed, A1) == Some(Source::Other));
    // Another path may bring anything.
    let either = make(&mut fd, OpCode::CPUI_MULTIEQUAL, &[mixed, high], A1, 4);
    assert!(from(&fd, either, A1).is_some_and(Source::from_pair));

    // Complementary paths provide one word each. No path forwards the whole register.
    let top = cut(&mut fd, result, 6, A1 + 2, 2);
    let root = fd.bblocks_ref().root.unwrap();
    let block = fd.bblocks_mut().new_block_basic(root);
    let merge = |fd: &mut Funcdata, left, right, at| {
        let phi = op(fd, OpCode::CPUI_MULTIEQUAL, &[left, right]);
        let out = fd.new_varnode_out(2, &reg(fd, at), phi).unwrap();
        fd.op_insert_end(phi, block);
        out
    };
    let lower = merge(&mut fd, word, own, A1);
    let upper = merge(&mut fd, own, top, A1 + 2);
    let together = merge(&mut fd, top, own, A1 + 2);
    let forwarded = make(&mut fd, OpCode::CPUI_PIECE, &[together, lower], A1, 4);
    assert!(from(&fd, forwarded, A1).is_some_and(Source::from_pair));
    let crossed = make(&mut fd, OpCode::CPUI_PIECE, &[upper, lower], A1, 4);
    assert!(from(&fd, crossed, A1) == Some(Source::Other));

    // Nor may an older call provide a missing word of a later return.
    let target = fd.new_constant(4, 1);
    let newer = op(&mut fd, OpCode::CPUI_CALL, &[target]);
    let next = fd.new_varnode_out(8, &pair, newer).unwrap();
    let top = cut(&mut fd, next, 6, A1 + 2, 2);
    let mixed = make(&mut fd, OpCode::CPUI_PIECE, &[top, word], A1, 4);
    assert!(from(&fd, mixed, A1) == Some(Source::Conflict));
}

#[test]
fn no_words_are_joined_where_one_return_lacks_a_word() {
    let mut fd = build();
    let (none, low, high) = (fd.new_constant(4, 0), input(&mut fd, A1, 2), input(&mut fd, A1 + 2, 2));
    let first = op(&mut fd, OpCode::CPUI_RETURN, &[none, low, high]);
    let none = fd.new_constant(4, 0);
    let second = op(&mut fd, OpCode::CPUI_RETURN, &[none, low]);
    let root = fd.bblocks_ref().root.unwrap();
    let block = fd.bblocks_mut().new_block_basic(root);
    for op in [first, second] {
        fd.op_insert_end(op, block);
    }
    assert!(returned_words(&fd, &[first, second], [1, 2], 2).is_none());
    assert!(returned_words(&fd, &[first], [1, 2], 2) == Some(vec![(first, 1, [low, high])]));
}

#[test]
fn separate_trials_need_both_words_from_one_call_on_one_edge() {
    #[derive(Debug)]
    enum Path {
        Same, Loop, Opposite, DifferentBlocks, DifferentCalls, SeparateReturns,
        EditHigh, AlternateEdits, ManyWritten, SplitPrimary, LaterLow, LaterHigh, LaterCrossed,
    }
    use Path::*;
    for (path, expected) in [
        (Same, true), (Loop, true), (Opposite, false), (DifferentBlocks, true),
        (DifferentCalls, false), (SeparateReturns, false), (EditHigh, true),
        (AlternateEdits, true), (ManyWritten, true), (SplitPrimary, false),
        (LaterLow, true), (LaterHigh, true), (LaterCrossed, false),
    ] {
        let mut fd = build();
        let root = fd.bblocks_ref().root.unwrap();
        let block = fd.bblocks_mut().new_block_basic(root);
        let other = fd.bblocks_mut().new_block_basic(root);
        if matches!(path, LaterLow | LaterHigh | LaterCrossed) {
            let g = fd.bblocks_mut();
            let bypass = g.new_block_basic(root);
            for (i, id) in [block, other, bypass].into_iter().enumerate() {
                g.block_mut(id).set_index(i as int4);
            }
            g.add_edge(block, other);
            g.add_edge(block, bypass);
            g.add_edge(bypass, other);
            g.calc_forward_dominator(root, &[block]);
        }
        let storage = |off| VarnodeStorage { space: reg(&fd, off).get_space().cloned(), offset: off, size: 4 };
        let pieces = [storage(A1), storage(A0)];
        let pair = fd.get_arch().manage().find_add_join(&pieces, 0).unwrap().get_unified().get_addr();
        let call = |fd: &mut Funcdata, address| {
            let target = fd.new_constant(4, address);
            let call = op(fd, OpCode::CPUI_CALL, &[target]);
            fd.new_varnode_out(8, &pair, call).unwrap()
        };
        let result = call(&mut fd, 0);
        let second = if matches!(path, DifferentCalls) { call(&mut fd, 1) } else { result };
        let primary = matches!(path, SplitPrimary);
        let (split, offset, other_reg) = if primary { (A0, 0, A1) } else { (A1, 4, A0) };
        let lo = cut(&mut fd, result, offset, split, 2);
        let hi = cut(&mut fd, second, offset + 2, split + 2, 2);
        let full = cut(&mut fd, result, 4 - offset, other_reg, 4);
        let old_lo = input(&mut fd, split, 2);
        let old_hi = input(&mut fd, split + 2, 2);
        let phi = |fd: &mut Funcdata, inputs: &[VarnodeId], at, parent| {
            let phi = op(fd, OpCode::CPUI_MULTIEQUAL, inputs);
            let out = fd.new_varnode_out(2, &reg(fd, at), phi).unwrap();
            if matches!(path, Loop) {
                fd.op_set_input(phi, out, 1).unwrap();
            }
            fd.op_insert_end(phi, parent);
            out
        };
        let mut returns = Vec::new();
        let mut ret = |fd: &mut Funcdata, low, high, parent| {
            let pc = fd.new_constant(4, 0);
            let op = op(fd, OpCode::CPUI_RETURN, &[pc, full, low, high]);
            fd.op_insert_end(op, parent);
            returns.push(op);
        };
        if matches!(path, SeparateReturns) {
            ret(&mut fd, lo, old_hi, block);
            ret(&mut fd, old_lo, hi, other);
        } else if matches!(path, ManyWritten) {
            let mut cases = |at, base| {
                let values: Vec<_> = (base..base + 17).map(|i| fd.new_constant(2, i)).collect();
                phi(&mut fd, &values, at, block)
            };
            let (lower, upper) = (cases(A1, 0), cases(A1 + 2, 24));
            ret(&mut fd, lower, upper, block);
        } else {
            let second = if matches!(path, AlternateEdits) { fd.new_constant(2, 0) } else { old_lo };
            let mut lower = phi(&mut fd, &[lo, second], split, block);
            let incoming = match path {
                Opposite | SplitPrimary | LaterCrossed => [old_hi, hi],
                AlternateEdits => [fd.new_constant(2, 0), hi],
                _ => [hi, old_hi],
            };
            let parent = if matches!(path, DifferentBlocks) { other } else { block };
            let mut upper = phi(&mut fd, &incoming, split + 2, parent);
            if matches!(path, EditHigh) {
                let mask = fd.new_constant(2, 0x7fff);
                upper = make(&mut fd, OpCode::CPUI_INT_AND, &[upper, mask], split + 2, 2);
            }
            if matches!(path, LaterLow | LaterHigh | LaterCrossed) {
                let zero = fd.new_constant(2, 0);
                match path {
                    LaterLow => lower = phi(&mut fd, &[zero, lower], split, other),
                    LaterHigh => upper = phi(&mut fd, &[upper, zero], split + 2, other),
                    _ => upper = phi(&mut fd, &[old_hi, upper], split + 2, other),
                }
                let pair = make(&mut fd, OpCode::CPUI_PIECE, &[upper, lower], split, 4);
                let at = reg(&fd, split);
                let mut origin = Origin::new(&fd, &at);
                assert_eq!(origin.of(whole(pair, 4)).unwrap().from_pair(), expected, "{path:?}");
                ret(&mut fd, lower, upper, other);
            } else {
                ret(&mut fd, lower, upper, block);
            }
        }
        let mut active = ParamActive::new(false);
        let places = [reg(&fd, A0), reg(&fd, A1)];
        for (at, size) in [(other_reg, 4), (split, 2), (split + 2, 2)] {
            active.register_trial(&reg(&fd, at), size);
            active.get_trial_mut(active.get_num_trials() - 1).mark_active();
        }
        join_halves(&mut fd, &mut active, &returns, [&places[0], &places[1]], 4);
        assert_eq!(active.get_trial(0).is_active(), !primary, "{path:?}");
        assert_eq!(active.get_trial(1).is_active(), expected || primary, "{path:?}");
        assert_eq!(active.get_trial(2).is_active(), primary, "{path:?}");
        for op in returns {
            let vn = fd.obank().get(op).unwrap().get_in(2).unwrap();
            assert_eq!(fd.vbank().get(vn).unwrap().get_size(), if expected { 4 } else { 2 });
        }
    }
}

#[test]
fn an_early_exit_only_keeps_the_input_pair_beside_a_computed_pair() {
    for other in [None, Some(true), Some(false)] {
        let mut fd = build();
        paired_model(&mut fd);
        let pieces = [(A1, 2), (A0, 4)].map(|(offset, size)| VarnodeStorage {
            space: reg(&fd, offset).get_space().cloned(), offset, size,
        });
        let addr = fd.get_arch().manage().find_add_join(&pieces, 0).unwrap().get_unified().get_addr();
        let low = input(&mut fd, A0, 4);
        let high = input(&mut fd, A1, 2);
        let mut early = None;
        for computed in [other == Some(true), other == Some(false)] {
            if other.is_none() && early.is_some() {
                break;
            }
            let root = fd.bblocks_ref().root.unwrap();
            let block = fd.bblocks_mut().new_block_basic(root);
            let (h, l) = if computed { (fd.new_constant(2, 3), fd.new_constant(4, 7)) } else { (high, low) };
            let join = op(&mut fd, OpCode::CPUI_PIECE, &[h, l]);
            let result = fd.new_varnode_out(6, &addr, join).unwrap();
            fd.op_insert_end(join, block);
            let pc = fd.new_constant(4, 0);
            let ret = op(&mut fd, OpCode::CPUI_RETURN, &[pc, result]);
            fd.op_insert_end(ret, block);
            if !computed {
                early = Some((ret, result));
            }
        }
        crate::kuna_returnuncomputed::strip_uncomputed_return_piece(&mut fd);
        let (ret, result) = early.unwrap();
        let expected = if other.is_some() { result } else { low };
        assert_eq!(fd.obank().get(ret).unwrap().get_in(1), Some(expected), "{other:?}");
    }
}
