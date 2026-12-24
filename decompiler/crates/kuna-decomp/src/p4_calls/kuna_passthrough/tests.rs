//! Unit tests for the `passthrough` option surface and the decisions the module
//! makes without a function in front of it: which ranges a claim covers
//! ([`overlaps_claim`]), which forwarded registers extend a
//! settled argument list ([`extension`], [`extension_past_gaps`]), and the width a callee's body says it
//! consumes ([`crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead::live_input_width`]).
//! The end-to-end behaviour is
//! `tests/cli/passthrough-gives-a-forwarding-function-its-parameter.json` and
//! its option-off arm.

use super::*;

use crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead;
use kuna_base::space::{spacetype, AddrSpace};
use std::rc::Rc;

const REG: int4 = 3;
const RDI: u64 = 0x38;
const RAX: u64 = 0x0;

fn reg_space() -> Rc<AddrSpace> {
    Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 8, 1, REG, 0, 0, 0))
}

fn ram_space() -> Rc<AddrSpace> {
    Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 1, 0, 0, 0))
}

fn op(n: u64) -> OpId {
    slotmap::KeyData::from_ffi((1u64 << 32) | n).into()
}

fn claim(sp: &Rc<AddrSpace>, off: u64, size: int4, args: &[u64], rets: &[u64]) -> PassThroughClaim {
    PassThroughClaim {
        body_touches: false,
        beside_own: false,
        whole: false,
        addr: Address::new(Rc::clone(sp), off),
        size,
        arg_owners: args.iter().map(|&n| op(n)).collect(),
        ret_owners: rets.iter().map(|&n| op(n)).collect(),
    }
}

#[test]
fn late_linking_preserves_existing_forwarded_register_claims() {
    use crate::context::ArchContext;
    use kuna_base::space::{AddrSpaceManager, ConstantSpace, UniqueSpace};

    let mut manage = AddrSpaceManager::new();
    manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manage.insert_space(Rc::new(UniqueSpace::new(2, 0, false))).unwrap();
    let ram = ram_space();
    let reg = reg_space();
    manage.insert_space(Rc::clone(&ram)).unwrap();
    manage.insert_space(Rc::clone(&reg)).unwrap();
    let mut arch = ArchContext::new(manage);
    arch.pass_through = true;
    let mut data = Funcdata::new("f", "f", Rc::new(arch), Address::new(ram, 0x1000), 0x10000000, 0).unwrap();
    data.kuna_set_passthrough_claims(vec![claim(&reg, RDI, 8, &[1], &[])]);
    claim_untouched_registers_late(&mut data);
    let claims = data.kuna_passthrough_claims();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].arg_owners, vec![op(1)]);
    claim_untouched_registers_late(&mut data);
    assert_eq!(data.kuna_passthrough_claims().len(), 1);
}

#[test]
fn option_parses_on_and_off_and_rejects_anything_else() {
    let parse = |v| OptionPassThrough.apply(v).map(|(on, imports, _)| (on, imports)).ok();
    assert_eq!(parse("on"), Some((true, true)));
    assert_eq!(parse("off"), Some((false, false)));
    assert_eq!(parse("bodies"), Some((true, false)));
    assert!(OptionPassThrough.apply("args").is_err());
    assert_eq!(OptionPassThrough::NAME, "passthrough");
}

#[test]
fn no_claim_overlaps_nothing() {
    let sp = reg_space();
    let a = Address::new(Rc::clone(&sp), RDI);
    assert!(!overlaps_claim(&[], &a, 8));
}

#[test]
fn a_claim_covers_every_overlapping_width_and_nothing_beside_it() {
    let sp = reg_space();
    let claims = [claim(&sp, RDI, 4, &[1], &[])];
    let rdi = Address::new(Rc::clone(&sp), RDI);
    let rsi = Address::new(Rc::clone(&sp), 0x30);
    assert!(overlaps_claim(&claims, &rdi, 8), "rdi overlaps a claimed edi");
    assert!(overlaps_claim(&claims, &rdi, 1), "and so does dil");
    assert!(!overlaps_claim(&claims, &rsi, 8), "rsi does not");
    let ram = Address::new(ram_space(), RDI);
    assert!(!overlaps_claim(&claims, &ram, 8), "the same offset in another space does not");
}

#[test]
fn a_return_claim_covers_the_return_register() {
    let sp = reg_space();
    let claims = [claim(&sp, RAX, 8, &[], &[7])];
    let rax = Address::new(Rc::clone(&sp), RAX);
    assert!(overlaps_claim(&claims, &rax, 8), "the RETURN trial is the pass's own");
    assert!(overlaps_claim(&claims, &rax, 4), "eax too");
}

#[test]
fn a_return_claim_the_body_touches_leaves_call_site_trials_to_scoring() {
    let sp = reg_space();
    let r0 = Address::new(Rc::clone(&sp), RAX);
    let mut touched = claim(&sp, RAX, 4, &[], &[7]);
    touched.body_touches = true;
    assert!(!holds_trials(&[touched.clone()], &r0, 4), "the option-off run has these trials too");
    assert!(holds_trials(&[claim(&sp, RAX, 4, &[], &[7])], &r0, 4), "an untouched return register is the claim's alone");
    touched.arg_owners.push(op(1));
    assert!(holds_trials(&[touched], &r0, 4), "a forwarded argument always holds its trials");
}

#[test]
fn a_range_claimed_for_a_result_alone_has_nothing_else_reading_it() {
    let sp = reg_space();
    let rax = Address::new(Rc::clone(&sp), RAX);
    assert!(result_alone(&[], false, false, &rax, 4));
    assert!(result_alone(&[claim(&sp, RAX, 4, &[], &[7])], false, false, &rax, 4), "another result claim owns no argument");
    assert!(result_alone(&[claim(&sp, RDI, 4, &[3], &[])], false, false, &rax, 4), "nor does an argument elsewhere");
    assert!(!result_alone(&[claim(&sp, RAX, 4, &[3], &[])], false, false, &rax, 4), "a callee that takes it narrow owns the trial");
    assert!(!result_alone(&[claim(&sp, RAX, 8, &[3], &[])], false, false, &rax, 4), "and one that takes the whole register names it already");
    assert!(!result_alone(&[], true, false, &rax, 4), "the body's own read makes the range visible anyway");
    assert!(!result_alone(&[], false, true, &rax, 4), "a RETURN that hands back the function's own value reads it narrow");
}

#[test]
fn only_the_low_part_of_one_general_register_names_the_whole_register() {
    use crate::dtype::type_class::{TYPECLASS_FLOAT, TYPECLASS_GENERAL};
    use crate::fspec::ParamEntry;
    use kuna_base::space::{AddrSpaceManager, ConstantSpace, JoinSpace, VarnodeStorage};
    const X0: u64 = 0x4000;
    const X1: u64 = 0x4008;
    const X2: u64 = 0x4010;
    const X3: u64 = 0x4018;
    const D0: u64 = 0x5000;
    const WIN: u64 = 0x6000;
    for big in [false, true] {
        let sp = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", big, 8, 1, REG, 0, 0, 0));
        let mut manage = AddrSpaceManager::new();
        manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manage.insert_space(Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", big, 8, 1, 1, 0, 0, 0))).unwrap();
        manage.insert_space(Rc::new(JoinSpace::new(2, big))).unwrap();
        manage.insert_space(Rc::clone(&sp)).unwrap();
        let piece = |off| VarnodeStorage { space: Some(Rc::clone(&sp)), offset: off, size: 8 };
        let pair = manage.find_add_join(&[piece(X3), piece(X2)], 0).unwrap().get_unified().get_addr();
        let join = Rc::clone(pair.get_space().unwrap());
        let mut entries: Vec<ParamEntry> = Vec::new();
        for (group, (class, space, base, size, align)) in [
            (TYPECLASS_FLOAT, &sp, D0, 8, 0),
            (TYPECLASS_GENERAL, &sp, WIN, 8, 4),
            (TYPECLASS_GENERAL, &sp, X0, 8, 0),
            (TYPECLASS_GENERAL, &sp, X1, 8, 0),
            (TYPECLASS_GENERAL, &sp, X2, 8, 0),
            (TYPECLASS_GENERAL, &sp, X3, 8, 0),
            (TYPECLASS_GENERAL, &join, pair.get_offset(), 16, 0),
        ]
        .into_iter()
        .enumerate()
        {
            let e = ParamEntry::seed(group as int4, class, Rc::clone(space), base, size, 1, align, 0, true, false, &entries, &manage)
                .unwrap();
            entries.push(e);
        }
        let at = |off: u64| Address::new(Rc::clone(&sp), off);
        let (low, high) = if big { (4, 0) } else { (0, 4) };
        assert_eq!(wider_register(&entries, &at(X0 + low), 4), Some((at(X0), 8)), "w0 is the low half of x0");
        assert_eq!(wider_register(&entries, &at(X1 + low), 4), Some((at(X1), 8)), "and w1 of x1");
        assert_eq!(wider_register(&entries, &at(X0), 8), None, "the whole register is no wider than itself");
        assert_eq!(wider_register(&entries, &at(X0 + if big { 6 } else { 0 }), 2), Some((at(X0), 8)), "so is a quarter");
        assert_eq!(wider_register(&entries, &at(X0 + if big { 7 } else { 0 }), 1), Some((at(X0), 8)), "and the low byte");
        assert_eq!(wider_register(&entries, &at(X1 + if big { 7 } else { 0 }), 1), Some((at(X1), 8)), "of each register");
        assert_eq!(wider_register(&entries, &at(X0 + if big { 0 } else { 7 }), 1), None, "the high byte is not what a narrow value occupies");
        assert_eq!(wider_register(&entries, &at(X0 + 3), 1), None, "nor is a byte in the middle");
        assert_eq!(wider_register(&entries, &at(D0 + if big { 7 } else { 0 }), 1), None, "a float register's low byte is left alone");
        assert_eq!(wider_register(&entries, &at(WIN + if big { 3 } else { 0 }), 1), None, "as is a byte of an entry of two slots");
        assert_eq!(wider_register(&entries, &at(X0 + high), 4), None, "the high half is not what a narrow value occupies");
        assert_eq!(wider_register(&entries, &at(D0 + low), 4), None, "a float register is left alone");
        assert_eq!(wider_register(&entries, &at(WIN + low), 4), None, "an entry of two slots is no single register");
        assert_eq!(entries[6].justified_contain(&at(X2), 8), 0, "the pair's entry holds its low register justified");
        assert_eq!(wider_register(&entries, &at(X2), 8), None, "a joined pair is no single register");
    }
}

#[test]
fn a_call_whose_inputs_are_settled_gets_no_whole_register_read() {
    use crate::context::{ArchContext, TypeOp};
    use kuna_base::space::{AddrSpaceManager, ConstantSpace, UniqueSpace};

    let mut manage = AddrSpaceManager::new();
    manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manage.insert_space(Rc::new(UniqueSpace::new(2, 0, false))).unwrap();
    let ram = ram_space();
    let reg = reg_space();
    manage.insert_space(Rc::clone(&ram)).unwrap();
    manage.insert_space(Rc::clone(&reg)).unwrap();
    let mut data = Funcdata::new("f", "f", Rc::new(ArchContext::new(manage)), Address::new(ram, 0x1000), 0x10000000, 0).unwrap();
    let target = data.new_constant(8, 0x2000);
    let call = data.new_op(1, data.get_address().clone());
    data.op_set_opcode(call, TypeOp::new(OpCode::CPUI_CALL, 0, "call".to_string()));
    data.op_set_input(call, target, 0).unwrap();
    let root = data.bblocks_ref().root.unwrap();
    let block = data.bblocks_mut().new_block_basic(root);
    data.op_insert(call, block, None);
    let entry = data.get_address().clone();
    data.push_call_specs(FuncCallSpecs::new(call, entry));
    let rdi = Address::new(Rc::clone(&reg), RDI);

    read_whole_register(&mut data, call, &rdi, 8);
    assert_eq!(data.obank().get(call).unwrap().num_input(), 1, "a settled list is not added to");
    assert_eq!(data.get_call_specs(0).active_input().get_num_trials(), 0);
}

/// A function at `ram:0x1000` with no ops.
fn empty_function() -> Funcdata {
    use crate::context::ArchContext;
    use kuna_base::space::{AddrSpaceManager, ConstantSpace, UniqueSpace};

    let mut manage = AddrSpaceManager::new();
    manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manage.insert_space(Rc::new(UniqueSpace::new(2, 0, false))).unwrap();
    let ram = ram_space();
    manage.insert_space(Rc::clone(&ram)).unwrap();
    manage.insert_space(reg_space()).unwrap();
    Funcdata::new("f", "f", Rc::new(ArchContext::new(manage)), Address::new(ram, 0x1000), 0x10000000, 0).unwrap()
}

/// `out = CALL; mid = <opc> out; RETURN mid`, plus `extra` further readers of
/// `out`, with one claim of `[RAX, RAX+1)` for the call's result.
fn copied_result(opc: OpCode, mid_off: u64, mid_size: int4, extra: usize, edit: impl Fn(&mut PassThroughClaim)) -> (Funcdata, OpId, OpId, OpId) {
    use crate::context::TypeOp;

    let reg = reg_space();
    let mut data = empty_function();
    let root = data.bblocks_ref().root.unwrap();
    let block = data.bblocks_mut().new_block_basic(root);
    let pc = data.get_address().clone();
    let al = Address::new(Rc::clone(&reg), RAX);

    let call = data.new_op(1, pc.clone());
    data.op_set_opcode(call, TypeOp::new(OpCode::CPUI_CALL, 0, "call".to_string()));
    let target = data.new_constant(8, 0x2000);
    data.op_set_input(call, target, 0).unwrap();
    let out = data.new_varnode_out(1, &al, call).unwrap();
    data.op_insert(call, block, None);

    let mid_op = data.new_op(1, pc.clone());
    data.op_set_opcode(mid_op, TypeOp::new(opc, 0, "mid".to_string()));
    data.op_set_input(mid_op, out, 0).unwrap();
    let mid = data.new_varnode_out(mid_size, &Address::new(Rc::clone(&reg), mid_off), mid_op).unwrap();
    data.op_insert(mid_op, block, None);

    for _ in 0..extra {
        let other = data.new_op(1, pc.clone());
        data.op_set_opcode(other, TypeOp::new(OpCode::CPUI_COPY, 0, "copy".to_string()));
        data.op_set_input(other, out, 0).unwrap();
        data.new_varnode_out(1, &Address::new(Rc::clone(&reg), RDI), other).unwrap();
        data.op_insert(other, block, None);
    }

    let ret = data.new_op(2, pc);
    data.op_set_opcode(ret, TypeOp::new(OpCode::CPUI_RETURN, 0, "return".to_string()));
    let zero = data.new_constant(8, 0);
    data.op_set_input(ret, zero, 0).unwrap();
    data.op_set_input(ret, mid, 1).unwrap();
    data.op_insert(ret, block, None);

    let mut c = PassThroughClaim {
        addr: al,
        size: 1,
        arg_owners: Vec::new(),
        ret_owners: vec![call],
        body_touches: false,
        beside_own: false,
        whole: true,
    };
    edit(&mut c);
    data.kuna_set_passthrough_claims(vec![c]);
    (data, call, mid_op, ret)
}

/// Does `ret` read `call`'s output itself, with `mid_op` gone?
fn reads_result(data: &Funcdata, call: OpId, mid_op: OpId, ret: OpId) -> bool {
    let out = data.obank().get(call).unwrap().get_out();
    let direct = data.obank().get(ret).unwrap().get_in(1) == out;
    let gone = data.obank().get(mid_op).is_none_or(|o| o.is_dead());
    assert_eq!(direct, gone, "the copy goes exactly when the RETURN stops reading it");
    direct
}

#[test]
fn a_return_reads_a_claimed_whole_register_result_itself() {
    let (mut data, call, copy, ret) = copied_result(OpCode::CPUI_COPY, RAX, 1, 0, |_| {});
    return_result_directly(&mut data, call);
    assert!(reads_result(&data, call, copy, ret));
}

#[test]
fn a_copy_is_kept_unless_it_copies_a_claimed_whole_register_result_alone() {
    let kept = |opc, off, size, extra, edit: &dyn Fn(&mut PassThroughClaim)| {
        let (mut data, call, mid, ret) = copied_result(opc, off, size, extra, edit);
        return_result_directly(&mut data, call);
        !reads_result(&data, call, mid, ret)
    };
    assert!(kept(OpCode::CPUI_COPY, RAX, 1, 0, &|c| c.whole = false), "no whole-register read was planted for the claim");
    assert!(kept(OpCode::CPUI_COPY, RAX, 1, 0, &|c| c.ret_owners.clear()), "another call produces the claimed result");
    assert!(kept(OpCode::CPUI_COPY, RAX, 1, 0, &|c| c.size = 2), "the claim is of another width");
    assert!(kept(OpCode::CPUI_COPY, RAX, 1, 0, &|c| c.addr = &c.addr + 1i64), "or of another range");
    assert!(kept(OpCode::CPUI_INT_NEGATE, RAX, 1, 0, &|_| {}), "the reader is not a COPY");
    assert!(kept(OpCode::CPUI_COPY, RDI, 1, 0, &|_| {}), "the COPY moves the result elsewhere");
    assert!(kept(OpCode::CPUI_COPY, RAX, 1, 1, &|_| {}), "the result has another reader");
}

#[test]
fn a_call_without_an_output_is_left_alone() {
    let (mut data, call, copy, ret) = copied_result(OpCode::CPUI_COPY, RAX, 1, 0, |_| {});
    let out = data.obank().get(call).unwrap().get_out().unwrap();
    return_result_directly(&mut data, ret);
    assert!(!reads_result(&data, call, copy, ret), "a RETURN produces nothing");
    assert_eq!(data.lone_descend(out), Some(copy));
}

#[test]
fn only_a_copy_back_to_the_same_storage_hands_on_its_producer() {
    let producer = |opc, off, size| {
        let (data, call, mid, _) = copied_result(opc, off, size, 0, |_| {});
        (copied_producer(&data, mid), call)
    };
    let (found, call) = producer(OpCode::CPUI_COPY, RAX, 1);
    assert_eq!(found, Some((call, 1)));
    assert_eq!(producer(OpCode::CPUI_INT_NEGATE, RAX, 1).0, None, "the op is not a COPY");
    assert_eq!(producer(OpCode::CPUI_COPY, RDI, 1).0, None, "the COPY moves the result elsewhere");
    let (data, call, _, ret) = copied_result(OpCode::CPUI_COPY, RAX, 1, 0, |_| {});
    assert_eq!(copied_producer(&data, call), None, "a call copies nothing");
    assert_eq!(copied_producer(&data, ret), None, "nor does a RETURN");
}

#[test]
fn a_destroyed_call_is_no_producer_though_its_call_spec_remains() {
    use crate::context::TypeOp;

    let mut data = empty_function();
    let root = data.bblocks_ref().root.unwrap();
    let block = data.bblocks_mut().new_block_basic(root);
    let entry = data.get_address().clone();
    let calls: Vec<OpId> = (0..3)
        .map(|_| {
            let call = data.new_op(1, entry.clone());
            data.op_set_opcode(call, TypeOp::new(OpCode::CPUI_CALL, 0, "call".to_string()));
            let target = data.new_constant(8, 0x2000);
            data.op_set_input(call, target, 0).unwrap();
            data.op_insert(call, block, None);
            data.push_call_specs(FuncCallSpecs::new(call, entry.clone()));
            call
        })
        .collect();
    let owners: std::collections::HashSet<OpId> = calls[..2].iter().copied().collect();
    fn live(data: &Funcdata, owners: &std::collections::HashSet<OpId>) -> Vec<OpId> {
        live_producers(data, owners).map(|fc| fc.get_op()).collect()
    }
    assert_eq!(live(&data, &owners), calls[..2], "the claim's calls, and no other call of the function");

    data.op_destroy(calls[1]);
    assert_eq!(data.num_calls(), 3, "the destroyed call's spec is still there");
    assert_eq!(live(&data, &owners), calls[..1], "a destroyed call has no say");
}

#[test]
fn a_claimed_result_finds_its_trial_behind_the_rest_of_the_register() {
    use crate::fspec::ParamActive;
    let sp = reg_space();
    let at = |off: u64| Address::new(Rc::clone(&sp), off);
    let mut active = ParamActive::new(false);
    active.register_trial(&at(RAX), 7);
    active.register_trial(&at(RAX + 7), 1);
    assert_eq!(active.which_trial(&at(RAX + 7), 1), -1, "the upstream lookup stops at the first trial");
    let c = claim(&sp, RAX + 7, 1, &[], &[5]);
    let find = |c: &PassThroughClaim, call: u64, off: u64, size: int4| {
        let mut data = empty_function();
        data.kuna_set_passthrough_claims(vec![c.clone()]);
        claimed_result_trial(&data, op(call), &active, &at(off), size)
    };
    assert_eq!(find(&c, 5, RAX + 7, 1), 1);
    assert_eq!(find(&c, 6, RAX + 7, 1), -1, "another call's claim");
    assert_eq!(find(&c, 5, RAX, 7), -1, "the rest of the register is not the claimed range");
    assert_eq!(find(&c, 5, RAX + 7, 2), -1, "nor is a range of another width");
    let mut given = c.clone();
    given.whole = true;
    assert_eq!(find(&given, 5, RAX + 7, 1), 1, "whether or not the call was given a read of the whole register");
    let mut arg = c.clone();
    arg.arg_owners = std::mem::take(&mut arg.ret_owners);
    assert_eq!(find(&arg, 5, RAX + 7, 1), -1, "a range claimed for the call's argument, not its result");
    let mut wide = c.clone();
    wide.addr = at(RAX + 6);
    wide.size = 2;
    assert_eq!(find(&wide, 5, RAX + 6, 2), -1, "a claimed range no trial stands on exactly");
    let mut other = ParamActive::new(false);
    other.register_trial(&at(RAX), 8);
    other.register_trial(&at(RAX + 7), 2);
    let mut data = empty_function();
    data.kuna_set_passthrough_claims(vec![c.clone()]);
    assert_eq!(claimed_result_trial(&data, op(5), &other, &at(RAX + 7), 1), -1, "a trial of another size at the address");
}

fn facts(reads: Vec<(int4, u64, int4)>) -> CalleeEntryDead {
    CalleeEntryDead::from_parts(REG, reads, vec![vec![]], true)
}

#[test]
fn the_width_is_what_the_callee_body_reads() {
    let sp = reg_space();
    let rdi = Address::new(Rc::clone(&sp), RDI);
    assert_eq!(facts(vec![(REG, RDI, 4)]).live_input_width(&rdi, 8), Some(4), "mov %edi,..: an int");
    assert_eq!(facts(vec![(REG, RDI, 8)]).live_input_width(&rdi, 8), Some(8), "movzbl (%rdi): a pointer");
    assert_eq!(
        facts(vec![(REG, RDI, 1), (REG, RDI, 4)]).live_input_width(&rdi, 8),
        Some(4),
        "the widest read decides"
    );
}

#[test]
fn no_width_without_a_low_justified_read() {
    let sp = reg_space();
    let rdi = Address::new(Rc::clone(&sp), RDI);
    assert_eq!(facts(vec![]).live_input_width(&rdi, 8), None, "nothing read");
    assert_eq!(facts(vec![(REG, 0x30, 8)]).live_input_width(&rdi, 8), None, "another register read");
    assert_eq!(facts(vec![(REG, RDI + 1, 1)]).live_input_width(&rdi, 8), None, "a read above the low byte");
    let incomplete = CalleeEntryDead::from_parts(REG, vec![(REG, RDI, 8)], vec![vec![]], false);
    assert_eq!(incomplete.live_input_width(&rdi, 8), None, "an incomplete walk proves nothing");
}

const RSI: u64 = 0x30;
const RDX: u64 = 0x10;

fn regs(sp: &Rc<AddrSpace>, offs: &[u64]) -> Vec<Address> {
    offs.iter().map(|&o| Address::new(Rc::clone(sp), o)).collect()
}

#[test]
fn an_empty_list_takes_the_forwarded_first_parameter() {
    let sp = reg_space();
    let got = extension(&[], &regs(&sp, &[RDI]), &regs(&sp, &[RDI]));
    assert_eq!(got, vec![0], "gzip_base_name: jmp last_component");
}

#[test]
fn a_settled_list_is_extended_along_the_stated_order() {
    let sp = reg_space();
    let stated = regs(&sp, &[RDI, RSI, RDX]);
    assert_eq!(extension(&regs(&sp, &[RDI]), &stated, &regs(&sp, &[RDX, RSI])), vec![1, 0]);
    assert_eq!(
        extension(&regs(&sp, &[RDI, RSI]), &stated, &regs(&sp, &[RDX])),
        vec![0],
        "only what follows the settled list"
    );
}

#[test]
fn the_extension_stops_at_the_first_register_not_forwarded() {
    let sp = reg_space();
    let stated = regs(&sp, &[RDI, RSI, RDX]);
    assert!(extension(&[], &stated, &regs(&sp, &[RSI])).is_empty(), "rdi is not forwarded: rsi would be misplaced");
    assert_eq!(extension(&[], &stated, &regs(&sp, &[RDI, RDX])), vec![0], "rsi is not forwarded: stop before rdx");
}

#[test]
fn a_list_that_already_covers_or_contradicts_the_stated_one_is_left_alone() {
    let sp = reg_space();
    let stated = regs(&sp, &[RDI, RSI]);
    assert!(extension(&regs(&sp, &[RDI, RSI]), &stated, &regs(&sp, &[RDI, RSI])).is_empty(), "sysinttostr after the sibling rescue");
    assert!(extension(&regs(&sp, &[RDI, RSI, RDX]), &stated, &regs(&sp, &[RDX])).is_empty(), "longer than stated");
    assert!(extension(&regs(&sp, &[RSI]), &stated, &regs(&sp, &[RSI])).is_empty(), "not a leading run");
}

const XMM0: u64 = 0x1200;
const XMM1: u64 = 0x1220;

fn file(k: &[u64], stated: &[u64]) -> Vec<Option<crate::dtype::type_class>> {
    use crate::dtype::type_class::{TYPECLASS_FLOAT, TYPECLASS_GENERAL};
    stated.iter().map(|o| Some(if k.contains(o) { TYPECLASS_FLOAT } else { TYPECLASS_GENERAL })).collect()
}

#[test]
fn an_unforwarded_float_register_does_not_stop_the_core_registers() {
    let sp = reg_space();
    let offs = [XMM0, RDI, RSI];
    let files = file(&[XMM0, XMM1], &offs);
    let got = extension_past_gaps(&[], &regs(&sp, &offs), &regs(&sp, &[RDI, RSI]), |k| files[k], |_| true);
    assert_eq!(got, vec![0, 1], "movq %xmm0,%rax in the callee: rdi and rsi are still where they were");
    let offs = [XMM0, XMM1, RDI];
    let files = file(&[XMM0, XMM1], &offs);
    let got = extension_past_gaps(&[], &regs(&sp, &offs), &regs(&sp, &[XMM1, RDI]), |k| files[k], |_| true);
    assert_eq!(got, vec![1], "xmm1 without xmm0 sits in the wrong register; rdi does not");
}

#[test]
fn a_gap_still_stops_its_own_register_file() {
    let sp = reg_space();
    let offs = [XMM0, RDI, RSI, RDX];
    let files = file(&[XMM0], &offs);
    let got = extension_past_gaps(&[], &regs(&sp, &offs), &regs(&sp, &[RDI, RDX]), |k| files[k], |_| true);
    assert_eq!(got, vec![0], "rsi is not forwarded: stop before rdx");
}

#[test]
fn a_register_the_model_would_place_elsewhere_is_not_taken() {
    let sp = reg_space();
    let offs = [XMM0, RDX];
    let files = file(&[XMM0], &offs);
    let got = extension_past_gaps(&[], &regs(&sp, &offs), &regs(&sp, &[RDX]), |k| files[k], |_| false);
    assert!(got.is_empty(), "Windows x64: without xmm0 the pointer would arrive in rcx");
    let got = extension_past_gaps(&[], &regs(&sp, &offs), &regs(&sp, &[RDX]), |k| files[k], |kept| kept != [1]);
    assert!(got.is_empty());
}

#[test]
fn a_settled_list_is_extended_past_a_float_gap_only_in_order() {
    let sp = reg_space();
    let offs = [XMM0, RDI, RSI];
    let files = file(&[XMM0], &offs);
    let stated = regs(&sp, &offs);
    let got = extension_past_gaps(&regs(&sp, &[RDI]), &stated, &regs(&sp, &[RSI]), |k| files[k], |_| true);
    assert_eq!(got, vec![0], "the caller's own rdi, then the forwarded rsi");
    let got = extension_past_gaps(&regs(&sp, &[RSI]), &stated, &regs(&sp, &[RDI]), |k| files[k], |_| true);
    assert!(got.is_empty(), "rdi cannot follow a settled rsi");
    let got = extension_past_gaps(&regs(&sp, &[RDI]), &stated, &regs(&sp, &[XMM0, RSI]), |k| files[k], |_| true);
    assert_eq!(got, vec![1], "xmm0 cannot follow a settled rdi; rsi still can");
}

#[test]
fn a_register_the_body_only_stores_in_a_pair_ends_its_run() {
    // gcc's AArch64 variadic save: x0 read, `stp x1, x2` .. `stp x5, x6`, then `str x7`.
    let sp = reg_space();
    let x: Vec<(Address, int4)> = (0..8).map(|i| (Address::new(Rc::clone(&sp), 0x4000 + 8 * i), 8)).collect();
    let mut dead = facts((0..8).map(|i| (REG, 0x4000 + 8 * i, 8)).collect());
    assert!(taken_run(&dead, None, &x, false).is_empty(), "a run of the whole file is no list");
    for i in 1..7 {
        dead = dead.with_paired_byte(0x4000 + 8 * i);
    }
    dead = dead.with_stored_byte(0x4000 + 56);
    assert_eq!(taken_run(&dead, None, &x, false), x[..1].to_vec());
    assert!(dead.reads_low_byte(&x[1].0, 8, false, true), "a pair is still a read to every other reader");
}

/// An input Varnode of `size` bytes at `RAX`, locked as `ActionPrototypeTypes`
/// locks a parameter when `locked`.
fn input_at_rax(data: &mut Funcdata, size: int4, locked: bool) -> VarnodeId {
    let vn = data.new_varnode(size, &Address::new(reg_space(), RAX), None);
    let vn = data.set_input_varnode(vn).unwrap();
    if locked {
        data.vbank_mut().get_mut(vn).unwrap().set_locked_input();
    }
    vn
}

/// `<opc> src` into `size` bytes at `off`, in a block of its own.
fn unary(data: &mut Funcdata, opc: OpCode, src: VarnodeId, off: u64, size: int4) -> VarnodeId {
    use crate::context::TypeOp;

    let root = data.bblocks_ref().root.unwrap();
    let block = data.bblocks_mut().new_block_basic(root);
    let pc = data.get_address().clone();
    let op = data.new_op(1, pc);
    data.op_set_opcode(op, TypeOp::new(opc, 0, "unary".to_string()));
    data.op_set_input(op, src, 0).unwrap();
    let out = data.new_varnode_out(size, &Address::new(reg_space(), off), op).unwrap();
    data.op_insert(op, block, None);
    out
}

/// [`touched_by_code`] at `RAX`, which [`touched_past_parameters`] must agree
/// with where no injected no-op is involved.
fn code_touches_rax(data: &Funcdata) -> bool {
    let rax = Address::new(reg_space(), RAX);
    let code = touched_by_code(data, &rax, 8);
    assert!(touched(data, &rax, 8), "every case has a Varnode on the register");
    assert_eq!(touched_past_parameters(data, &rax, 8), code);
    code
}

#[test]
fn a_locked_parameter_nothing_reads_is_not_the_functions_code() {
    let mut data = empty_function();
    input_at_rax(&mut data, 8, true);
    assert!(!code_touches_rax(&data));

    let mut data = empty_function();
    input_at_rax(&mut data, 8, false);
    assert!(code_touches_rax(&data), "an unread input nobody locked is still a touch");
}

#[test]
fn the_extension_of_a_locked_parameter_is_not_the_functions_code() {
    for opc in [OpCode::CPUI_INT_ZEXT, OpCode::CPUI_INT_SEXT] {
        let mut data = empty_function();
        let narrow = input_at_rax(&mut data, 4, true);
        unary(&mut data, opc, narrow, RAX, 8);
        assert!(!code_touches_rax(&data));
    }
}

#[test]
fn a_locked_parameter_the_body_reads_is_touched() {
    let mut data = empty_function();
    let whole = input_at_rax(&mut data, 8, true);
    unary(&mut data, OpCode::CPUI_COPY, whole, RDI, 8);
    assert!(code_touches_rax(&data), "the body copies the parameter");

    let mut data = empty_function();
    let narrow = input_at_rax(&mut data, 4, true);
    let wide = unary(&mut data, OpCode::CPUI_INT_ZEXT, narrow, RAX, 8);
    unary(&mut data, OpCode::CPUI_COPY, wide, RDI, 8);
    assert!(code_touches_rax(&data), "the body reads the extended register");

    let mut data = empty_function();
    let narrow = input_at_rax(&mut data, 4, true);
    unary(&mut data, OpCode::CPUI_INT_ZEXT, narrow, RAX, 8);
    unary(&mut data, OpCode::CPUI_COPY, narrow, RDI, 4);
    assert!(code_touches_rax(&data), "the body reads the parameter beside its extension");
}

#[test]
fn an_extension_of_anything_but_a_locked_parameter_is_touched() {
    let mut data = empty_function();
    let narrow = input_at_rax(&mut data, 4, false);
    unary(&mut data, OpCode::CPUI_INT_ZEXT, narrow, RAX, 8);
    assert!(code_touches_rax(&data), "the same op from an input nobody locked");

    let mut data = empty_function();
    let vn = data.new_varnode(8, &Address::new(reg_space(), RDI), None);
    let other = data.set_input_varnode(vn).unwrap();
    data.vbank_mut().get_mut(other).unwrap().set_locked_input();
    unary(&mut data, OpCode::CPUI_COPY, other, RAX, 8);
    assert!(code_touches_rax(&data), "a copy of a parameter locked elsewhere writes the register");
}

/// A prototype whose one parameter is `size` bytes at `RAX` of `reg`, type-locked or not.
fn prototype_at_rax(reg: &Rc<AddrSpace>, size: int4, locked: bool) -> Funcdata {
    use crate::dtype::{type_metatype, Datatype};
    use crate::fspec::{parameter_pieces_flags, ParameterPieces, ProtoStore, ProtoStoreInternal};

    let mut data = empty_function();
    let flags = if locked { parameter_pieces_flags::TYPELOCK } else { 0 };
    let ty = Rc::new(Datatype::new(size, type_metatype::TYPE_INT));
    let mut store = ProtoStoreInternal::new(Rc::new(Datatype::new(0, type_metatype::TYPE_VOID)));
    store.set_input(0, "a0", &ParameterPieces { addr: Address::new(Rc::clone(reg), RAX), type_: Some(ty), flags });
    data.get_func_proto_mut().set_store(Box::new(store));
    data
}

#[test]
fn a_register_a_locked_parameter_lies_inside_carries_that_argument() {
    let reg = reg_space();
    let rax = Address::new(Rc::clone(&reg), RAX);
    let data = prototype_at_rax(&reg, 1, true);
    assert!(holds_locked_parameter(data.get_func_proto(), &rax, 8), "a read of the whole register");
    assert!(holds_locked_parameter(data.get_func_proto(), &rax, 1), "a read of the parameter itself");
    assert!(!holds_locked_parameter(data.get_func_proto(), &Address::new(Rc::clone(&reg), RDI), 8), "another register");
    assert!(!holds_locked_parameter(data.get_func_proto(), &Address::new(Rc::clone(&reg), RAX + 1), 4), "bytes beside the parameter");

    let data = prototype_at_rax(&reg, 1, false);
    assert!(!holds_locked_parameter(data.get_func_proto(), &rax, 8), "a parameter nobody locked");
    assert!(!holds_locked_parameter(empty_function().get_func_proto(), &rax, 8), "no parameters");
}
