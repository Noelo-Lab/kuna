//! Unit tests for the `passthrough` option surface and the decisions the module
//! makes without a function in front of it: which ranges a claim covers
//! ([`overlaps_claim`]), which forwarded registers extend a
//! settled argument list ([`extension`], [`positional_plan`]), and the width a callee's body says it
//! consumes ([`crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead::live_input_width`]).
//! The end-to-end behaviour is
//! `tests/cli/passthrough-gives-a-forwarding-function-its-parameter.json` and
//! its option-off arm.

use super::*;

use crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead;
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace};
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

/// The SysV x86-64 input list's fill order: the eight float registers, then
/// the six core ones.
fn rank(a: &Address) -> Option<usize> {
    [XMM0, XMM1, 0, 0, 0, 0, 0, 0, RDI, RSI, RDX].iter().position(|&o| o != 0 && o == a.get_offset())
}

fn plan(have: &[u64], stated: &[u64], offered: &[u64], placed: bool) -> Plan {
    let sp = reg_space();
    positional_plan(&regs(&sp, have), &regs(&sp, stated), &regs(&sp, offered), false, rank, |_| placed, |_| false, |_| true, |_| true)
}

#[test]
fn a_variadic_callees_named_parameters_go_first_and_the_rest_follow() {
    let sp = reg_space();
    let got = positional_plan(&regs(&sp, &[XMM0, RDI, RSI]), &regs(&sp, &[RDI, RSI]), &[], true, rank, |_| true, |_| false, |_| true, |_| true);
    assert_eq!(got.picks, vec![Pick::Have(1), Pick::Have(2), Pick::Have(0)], "err(tif,fmt,x): x follows the named ones");
    assert!(got.refused.is_empty());
    let got = positional_plan(&regs(&sp, &[XMM0, RDI]), &regs(&sp, &[RDI, RSI]), &[], true, rank, |_| true, |_| false, |_| true, |_| true);
    assert_eq!(got.picks, vec![Pick::Have(1)], "a named rsi the call does not pass ends the list");
    assert_eq!(got.refused, vec![0]);
}

#[test]
fn a_forwarded_float_goes_in_front_of_the_core_register_the_call_loads() {
    let got = plan(&[RDI], &[XMM0, RDI], &[XMM0], true);
    assert_eq!(got.picks, vec![Pick::Offered(0), Pick::Have(0)], "scale(x, 7): the 7 left first binds to the double");
    assert!(got.refused.is_empty());
}

#[test]
fn a_stated_register_the_call_does_not_pass_ends_the_list() {
    let got = plan(&[RDI, RSI], &[XMM0, RDI, RSI], &[], true);
    assert!(got.picks.is_empty());
    assert_eq!(got.refused, vec![0, 1], "movq %xmm0,%rax in the callee: rdi and rsi would bind to a0 and a1");
    let got = plan(&[XMM1, RDI], &[XMM0, XMM1, RDI], &[], true);
    assert_eq!(got.refused, vec![0, 1], "xmm1 without xmm0 binds to the first double");
}

#[test]
fn a_settled_list_is_bound_along_the_stated_order() {
    use Pick::{Have, Offered};
    let got = plan(&[RDI], &[XMM0, RDI, RSI], &[XMM0, RSI], true);
    assert_eq!(got.picks, vec![Offered(0), Have(0), Offered(1)], "xmm0 in front of the settled rdi, rsi after it");
    let got = plan(&[RSI], &[RDI, RSI], &[RDI], true);
    assert_eq!(got.picks, vec![Offered(0), Have(0)], "the forwarded rdi goes in front of a settled rsi");
    let got = plan(&[RDI], &[XMM0, RDI, RSI], &[RSI], true);
    assert!(got.picks.is_empty() && got.refused == [0], "no xmm0: rdi would bind to the double, rsi to the int");
}

#[test]
fn an_argument_the_callee_does_not_state_in_front_of_one_it_does_is_refused() {
    let got = plan(&[XMM0], &[RDI], &[RDI], true);
    assert_eq!(got.picks, vec![Pick::Offered(0)]);
    assert_eq!(got.refused, vec![0], "mix(a, 2.5) against int mix(int a0): 2.5 would bind to a0");
}

#[test]
fn an_argument_past_the_whole_stated_list_follows_it() {
    let got = plan(&[XMM0, RDI], &[XMM0], &[], true);
    assert_eq!(got.picks, vec![Pick::Have(0), Pick::Have(1)], "the stated double binds; the int is past every parameter");
    assert!(got.refused.is_empty());
}

#[test]
fn an_argument_past_the_whole_list_the_callee_never_reads_is_dropped() {
    let sp = reg_space();
    let got = positional_plan(&regs(&sp, &[XMM0, RDI, RSI]), &regs(&sp, &[XMM0]), &[], false, rank, |_| true, |h| h > 0, |_| true, |_| true);
    assert_eq!(got.picks, vec![Pick::Have(0)], "fscale(float): the rdi and esi gcc set for the next call are no arguments");
    assert_eq!(got.dropped, vec![1, 2]);
    assert!(got.refused.is_empty());
}

#[test]
fn an_unread_argument_a_kept_one_follows_holds_its_slot() {
    let sp = reg_space();
    let got = positional_plan(&regs(&sp, &[RDI, RSI, RDX]), &[], &[], false, rank, |_| true, |h| h == 0, |_| true, |_| true);
    assert_eq!(got.picks, vec![Pick::Have(0), Pick::Have(1), Pick::Have(2)], "count(seed, 2, id) never reads seed: count(2, id) binds 2 to it");
    assert!(got.dropped.is_empty() && got.refused.is_empty());
    let got = positional_plan(&regs(&sp, &[RDI, RSI, RDX]), &[], &[], false, rank, |_| true, |h| h != 1, |_| true, |_| true);
    assert_eq!(got.picks, vec![Pick::Have(0), Pick::Have(1)], "only the trailing unread rdx goes");
    assert_eq!(got.dropped, vec![2]);
}

#[test]
fn a_leading_run_of_the_stated_list_is_already_bound() {
    let got = plan(&[RDI], &[RDI, RSI], &[], true);
    assert_eq!(got.picks, vec![Pick::Have(0)]);
    assert!(got.refused.is_empty());
}

#[test]
fn a_big_endian_parameter_inside_its_register_binds_to_the_call_trial() {
    let sp = reg_space();
    // PowerPC64 ELFv1: `int audit_export(int)` states its `int` at r3 + 4, the
    // low half of the big-endian r3 at 0x18, and the call's trial is all of r3.
    let rank = |a: &Address| (0x18..0x20).contains(&a.get_offset()).then_some(0);
    let got = positional_plan(&regs(&sp, &[0x18]), &regs(&sp, &[0x1c]), &[], false, rank, |_| true, |_| false, |_| true, |_| true);
    assert_eq!(got.picks, vec![Pick::Have(0)], "audit_export(a0), not audit_export() with a warning");
    assert!(got.refused.is_empty());
}

#[test]
fn an_insertion_the_model_would_place_elsewhere_is_not_made() {
    let got = plan(&[RDX], &[XMM0, RDX], &[XMM0], false);
    assert!(got.picks.is_empty(), "Windows x64: with xmm0 in front, the model puts the pointer elsewhere");
    assert_eq!(got.refused, vec![0], "and without it rdx binds to the double");
    let got = plan(&[], &[XMM0, RDX], &[XMM0, RDX], false);
    assert_eq!(got.picks, vec![Pick::Offered(0), Pick::Offered(1)], "no argument of the call's own moves");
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

fn stack_space() -> Rc<AddrSpace> {
    Rc::new(AddrSpace::new(spacetype::IPTR_SPACEBASE, "stack", false, 8, 1, 4, 0, 0, 0))
}

/// The registers `regs`, then the stack slots at `stack`, eight bytes each.
fn sized(regs: &[u64], stack: &[u64]) -> Vec<(Address, int4)> {
    let (r, st) = (reg_space(), stack_space());
    regs.iter()
        .map(|&o| (Address::new(Rc::clone(&r), o), 8))
        .chain(stack.iter().map(|&o| (Address::new(Rc::clone(&st), o), 8)))
        .collect()
}

fn stack_plan(have: (&[u64], &[u64]), stated: (&[u64], &[u64]), offered: &[u64], open: bool) -> Plan {
    let sp = reg_space();
    bound_plan(&sized(have.0, have.1), &sized(stated.0, stated.1), &regs(&sp, offered), open, rank, |_| true, |_| false, |_| true, |_| true)
        .expect("registers, then stack slots")
}

#[test]
fn a_stack_argument_in_its_stated_slot_stays_bound() {
    let got = stack_plan((&[RDI], &[8]), (&[RDI], &[8]), &[], false);
    assert_eq!(got.picks, vec![Pick::Have(0), Pick::Have(1)]);
    assert!(got.refused.is_empty());
}

#[test]
fn a_missing_leading_float_refuses_the_stack_arguments_behind_it() {
    let got = stack_plan((&[RDI], &[8]), (&[XMM0, RDI], &[8]), &[], false);
    assert!(got.picks.is_empty());
    assert_eq!(got.refused, vec![0, 1], "sc(7, 8): the 7 would bind to the double and the 8 to the int");
}

#[test]
fn a_forwarded_float_goes_in_front_of_a_list_with_stack_arguments() {
    let got = stack_plan((&[RDI], &[8]), (&[XMM0, RDI], &[8]), &[XMM0], false);
    assert_eq!(got.picks, vec![Pick::Offered(0), Pick::Have(0), Pick::Have(1)], "sc(x, 7, 8)");
    assert!(got.refused.is_empty());
}

#[test]
fn an_unstated_float_in_front_of_stack_arguments_is_refused() {
    let got = stack_plan((&[XMM0, RDI], &[8]), (&[RDI], &[8]), &[], false);
    assert_eq!(got.picks, vec![Pick::Have(1), Pick::Have(2)], "mix(1, 9) without the 2.5 mix does not take");
    assert_eq!(got.refused, vec![0]);
}

#[test]
fn a_register_past_the_stated_registers_does_not_take_a_stated_stack_slot() {
    let got = stack_plan((&[RDI, RSI], &[8]), (&[RDI], &[8]), &[], false);
    assert_eq!(got.picks, vec![Pick::Have(0), Pick::Have(2)]);
    assert_eq!(got.refused, vec![1], "rsi would bind to the stack parameter");
}

#[test]
fn a_stack_argument_in_another_slot_than_stated_is_refused_with_those_after_it() {
    let got = stack_plan((&[RDI], &[0x10, 0x18]), (&[RDI], &[8, 0x10]), &[], false);
    assert_eq!(got.picks, vec![Pick::Have(0)]);
    assert_eq!(got.refused, vec![1, 2]);
}

#[test]
fn a_narrower_stated_stack_parameter_is_the_slot_the_call_fills() {
    let st = stack_space();
    let mut stated = sized(&[RDI], &[]);
    stated.push((Address::new(Rc::clone(&st), 8), 4));
    let got = bound_plan(&sized(&[RDI], &[8]), &stated, &[], false, rank, |_| true, |_| false, |_| true, |_| true).unwrap();
    assert_eq!(got.picks, vec![Pick::Have(0), Pick::Have(1)], "a uint32 at stack:8 the call passes as eight bytes");
    assert!(got.refused.is_empty());
}

#[test]
fn a_list_that_is_no_arity_claim_removes_no_argument_it_names() {
    let sp = reg_space();
    let proto = crate::fspec::FuncProto::new();
    let (have, stated) = (regs(&sp, &[RDI, RSI]), regs(&sp, &[XMM0, RDI, RSI]));
    let lost = plan(&[RDI, RSI], &[XMM0, RDI, RSI], &[], true);
    assert_eq!(lost.refused, vec![0, 1]);
    assert!(refuses_stated(&proto, &lost, &have, &stated), "error_set(e, l) against (double, e, l)");
    let (have, stated) = (regs(&sp, &[XMM0, RDI]), regs(&sp, &[RDI]));
    let extra = plan(&[XMM0, RDI], &[RDI], &[], true);
    assert_eq!(extra.refused, vec![0]);
    assert!(!refuses_stated(&proto, &extra, &have, &stated), "the list never named xmm0");
}

#[test]
fn a_stack_double_the_callee_reads_as_two_words_holds_both() {
    let st = stack_space();
    let at = |o: u64, n: int4| (Address::new(Rc::clone(&st), o), n);
    let (have, stated) = ([at(4, 8), at(12, 4)], [at(4, 4), at(8, 4), at(12, 4)]);
    let got = bound_plan(&have, &stated, &[], false, rank, |_| true, |_| false, |_| true, |_| true).unwrap();
    assert_eq!(got.picks, vec![Pick::Have(0), Pick::Have(1)], "take(d, 1): take states two words for d");
    assert!(got.refused.is_empty());
    let got = bound_plan(&stated, &have, &[], false, rank, |_| true, |_| false, |_| true, |_| true).unwrap();
    assert_eq!(got.picks, vec![Pick::Have(0), Pick::Have(1), Pick::Have(2)], "take(lo, hi, 1): take states the double");
    let got = bound_plan(&[at(4, 8), at(16, 4)], &[at(4, 4), at(8, 4), at(12, 4), at(16, 4)], &[], false, rank, |_| true, |_| false, |_| true, |_| true);
    assert_eq!(got.unwrap().refused, vec![1], "the word at stack:12 is not passed");
}

#[test]
fn stack_arguments_past_the_whole_stated_list_follow_it() {
    let got = stack_plan((&[RDI, RSI], &[8]), (&[RDI], &[]), &[], false);
    assert_eq!(got.picks, vec![Pick::Have(0), Pick::Have(1), Pick::Have(2)]);
    let got = stack_plan((&[XMM0, RDI], &[8]), (&[RDI], &[]), &[], true);
    assert_eq!(got.picks, vec![Pick::Have(1), Pick::Have(0), Pick::Have(2)], "err(fmt, x, y): x and y are variadic");
    assert!(got.refused.is_empty());
}

#[test]
fn a_list_with_a_register_after_a_stack_slot_is_not_planned() {
    let (st, r) = (stack_space(), reg_space());
    let have = vec![(Address::new(Rc::clone(&st), 8), 8), (Address::new(Rc::clone(&r), RDI), 8)];
    assert!(bound_plan(&have, &sized(&[RDI], &[]), &[], false, rank, |_| true, |_| false, |_| true, |_| true).is_none());
}

#[test]
fn a_failed_relink_puts_the_old_inputs_back() {
    use crate::context::TypeOp;

    let reg = reg_space();
    let mut data = empty_function();
    let root = data.bblocks_ref().root.unwrap();
    let block = data.bblocks_mut().new_block_basic(root);
    let pc = data.get_address().clone();
    let call = data.new_op(2, pc.clone());
    data.op_set_opcode(call, TypeOp::new(OpCode::CPUI_CALL, 0, "call".to_string()));
    let target = data.new_constant(8, 0x2000);
    data.op_set_input(call, target, 0).unwrap();
    let rdi = data.new_varnode(8, &Address::new(Rc::clone(&reg), RDI), None);
    data.op_set_input(call, rdi, 1).unwrap();
    data.op_insert(call, block, None);
    // A free Varnode another op already reads takes no second reader.
    let rsi = data.new_varnode(8, &Address::new(Rc::clone(&reg), RSI), None);
    let other = data.new_op(1, pc);
    data.op_set_opcode(other, TypeOp::new(OpCode::CPUI_COPY, 0, "copy".to_string()));
    data.op_set_input(other, rsi, 0).unwrap();

    assert!(set_inputs_or_restore(&mut data, call, &[target, rdi], &[target, rdi, rsi]).is_err());
    let o = data.obank().get(call).unwrap();
    assert_eq!(o.num_input(), 2, "the call keeps its old list");
    assert_eq!(o.get_in(1), Some(rdi));
    assert_eq!(data.vbank().get(rdi).unwrap().descend_iter().filter(|&d| d == call).count(), 1);
    assert_eq!(data.vbank().get(rsi).unwrap().descend_iter().filter(|&d| d == call).count(), 0);
}

#[test]
fn a_call_whose_inputs_do_not_relink_is_listed_with_every_input_refused_and_none_bound() {
    use crate::context::TypeOp;

    let reg = reg_space();
    let mut data = empty_function();
    let root = data.bblocks_ref().root.unwrap();
    let block = data.bblocks_mut().new_block_basic(root);
    let pc = data.get_address().clone();
    let call = data.new_op(3, pc.clone());
    data.op_set_opcode(call, TypeOp::new(OpCode::CPUI_CALL, 0, "call".to_string()));
    let target = data.new_constant(8, 0x2000);
    data.op_set_input(call, target, 0).unwrap();
    let (rdi_at, rdx_at) = (Address::new(Rc::clone(&reg), RDI), Address::new(Rc::clone(&reg), RDX));
    let rdi = data.new_varnode(8, &rdi_at, None);
    let rdx = data.new_varnode(8, &rdx_at, None);
    data.op_set_input(call, rdi, 1).unwrap();
    data.op_set_input(call, rdx, 2).unwrap();
    data.op_insert(call, block, None);
    // The plan would pass rsi in rdx's place; rsi is free and read elsewhere,
    // so the relink fails part way.
    let rsi = data.new_varnode(8, &Address::new(Rc::clone(&reg), RSI), None);
    let other = data.new_op(1, pc);
    data.op_set_opcode(other, TypeOp::new(OpCode::CPUI_COPY, 0, "copy".to_string()));
    data.op_set_input(other, rsi, 0).unwrap();

    let current = vec![(rdi_at.clone(), 8), (rdx_at.clone(), 8)];
    assert!(!rebind_op(&mut data, call, "callee", &[target, rdi, rdx], &[target, rdi, rsi], &current));
    let o = data.obank().get(call).unwrap();
    assert_eq!((o.num_input(), o.get_in(1), o.get_in(2)), (3, Some(rdi), Some(rdx)), "the old inputs are back");
    assert_eq!(data.kuna_unbound_calls(), &[call]);
    assert_eq!(data.kuna_bound_arguments(call), Some(0), "no input is bound");
    let refused: Vec<(Address, int4)> =
        data.kuna_refused_arguments().iter().filter(|r| r.0 == call).map(|r| (r.1.clone(), r.2)).collect();
    assert_eq!(refused, current, "every old input is refused");
    let warned = data.drain_pending_comments();
    assert!(
        warned.iter().any(|(_, _, text)| text.contains("arguments not bound to callee's recovered parameters")),
        "{warned:?}"
    );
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

/// `<opc> src` into the `size`-byte register at `off`, in a block of its own.
fn unary(data: &mut Funcdata, opc: OpCode, src: VarnodeId, off: u64, size: int4) -> VarnodeId {
    unary_at(data, opc, src, &Address::new(reg_space(), off), size)
}

/// [`unary`] into any storage.
fn unary_at(data: &mut Funcdata, opc: OpCode, src: VarnodeId, to: &Address, size: int4) -> VarnodeId {
    use crate::context::TypeOp;

    let root = data.bblocks_ref().root.unwrap();
    let block = data.bblocks_mut().new_block_basic(root);
    let pc = data.get_address().clone();
    let op = data.new_op(1, pc);
    data.op_set_opcode(op, TypeOp::new(opc, 0, "unary".to_string()));
    data.op_set_input(op, src, 0).unwrap();
    let out = data.new_varnode_out(size, to, op).unwrap();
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

/// [`positional_plan`] where the callee's body reads the stated registers
/// `read` and may read every other.
fn plan_reading(have: &[u64], stated: &[u64], read: &[u64]) -> Plan {
    let sp = reg_space();
    let taken = |k: usize| read.contains(&stated[k]);
    positional_plan(&regs(&sp, have), &regs(&sp, stated), &[], false, rank, |_| true, |_| false, taken, |_| false)
}

#[test]
fn a_stated_register_the_body_never_reads_refuses_nothing() {
    let got = plan_reading(&[RSI], &[XMM0, RSI], &[RSI]);
    assert_eq!(got.picks, vec![Pick::Have(0)], "jsY_next(J) against a list with a phantom float in front of J");
    assert!(got.left_out().next().is_none() && got.complete);
    assert_eq!(got.bound, 0, "J does not stand where the list has it");
    let got = plan_reading(&[RSI], &[XMM0, RSI], &[XMM0, RSI]);
    assert_eq!((got.refused, got.complete), (vec![0], false), "one the body reads is a hole");
}

#[test]
fn an_argument_the_list_lacks_goes_behind_the_ones_it_names() {
    let got = plan_reading(&[XMM1, RDI], &[RDI], &[RDI]);
    assert_eq!(got.picks, vec![Pick::Have(1), Pick::Have(0)], "nothing shows the callee ignores xmm1");
    assert_eq!((got.bound, got.refused), (2, Vec::new()), "rdi binds to its parameter");
}

#[test]
fn an_argument_past_the_list_is_named_when_it_is_left_out() {
    let sp = reg_space();
    let got = positional_plan(&regs(&sp, &[RDI, RSI]), &regs(&sp, &[RDI]), &[], false, rank, |_| true, |h| h == 1, |_| true, |_| true);
    assert_eq!((got.dropped.as_slice(), got.refused.is_empty()), ([1].as_slice(), true));
    assert_eq!(got.left_out().collect::<Vec<_>>(), vec![1], "a warning names what is dropped, as what is refused");
}

/// [`unproven_plan`] where the callee's body reads the stated registers `read`,
/// never those in `never`, and `behind` are floats the list does not name.
fn unproven(have: &[u64], offered: &[u64], read: &[u64], never: &[u64], behind: &[u64]) -> Plan {
    let sp = reg_space();
    let stated = [XMM0, RDI, RSI];
    unproven_plan(
        &regs(&sp, have),
        &regs(&sp, &stated),
        &regs(&sp, offered),
        |a, b| a == b,
        rank,
        |k| read.contains(&stated[k]),
        |h| never.contains(&have[h]),
        |h| 2 * u8::from(behind.contains(&have[h])),
    )
}

#[test]
fn a_list_in_doubt_keeps_the_calls_own_arguments() {
    use Pick::{Have, Offered};
    let got = unproven(&[RDI, RDX], &[], &[RDI], &[], &[]);
    assert_eq!((got.picks, got.refused), (vec![Have(0), Have(1)], Vec::new()));
    let got = unproven(&[RSI], &[RDI], &[RDI], &[], &[]);
    assert_eq!(got.picks, vec![Offered(0), Have(0)], "a register the body reads goes in front");
    let got = unproven(&[RSI], &[RDI], &[], &[], &[]);
    assert_eq!(got.picks, vec![Have(0)], "one it only states does not");
    let got = unproven(&[RDI, RDX], &[], &[RDI], &[RDX], &[]);
    assert_eq!((got.picks, got.refused), (vec![Have(0)], vec![1]), "nothing keeps what the callee never reads");
    let got = unproven(&[XMM1, RDI, RDX], &[], &[RDI], &[], &[XMM1]);
    assert_eq!(got.picks, vec![Have(1), Have(2), Have(0)], "logf(fmt, n, x): x is behind the named ones");
}

#[test]
fn a_register_only_copied_into_the_frame_is_a_save() {
    let save = |out: Rc<AddrSpace>, then: Option<OpCode>| {
        let mut data = empty_function();
        let vn = data.new_varnode(8, &Address::new(reg_space(), RDX), None);
        let vn = data.set_input_varnode(vn).unwrap();
        let slot = unary_at(&mut data, OpCode::CPUI_COPY, vn, &Address::new(out, 0x40), 8);
        if let Some(opc) = then {
            unary(&mut data, opc, slot, RAX, 8);
        }
        let saved = spilled_inputs(&data, &[(Address::new(reg_space(), RDX), 8), (Address::new(reg_space(), RDI), 8)]);
        saved.iter().map(|a| a.get_offset()).collect::<Vec<_>>()
    };
    assert_eq!(save(stack_space(), None), vec![RDX], "a variadic prologue's store; rdi is no input at all");
    assert!(save(reg_space(), None).is_empty(), "a copy into another register is no save");
    assert!(save(stack_space(), Some(OpCode::CPUI_INT_NEGATE)).is_empty(), "an -O0 parameter is read back by name");
}

#[test]
fn a_register_the_function_computes_with_is_used_and_one_it_moves_is_not() {
    let used = |then: Option<OpCode>| {
        let mut data = empty_function();
        let vn = data.new_varnode(8, &Address::new(reg_space(), RDX), None);
        let vn = data.set_input_varnode(vn).unwrap();
        let moved = unary(&mut data, OpCode::CPUI_COPY, vn, RAX, 8);
        if let Some(opc) = then {
            unary(&mut data, opc, moved, RAX, 8);
        }
        crate::kuna_entryreads::used_inputs(&data).iter().map(|(a, n)| (a.get_offset(), *n)).collect::<Vec<_>>()
    };
    assert!(used(None).is_empty());
    assert!(used(Some(OpCode::CPUI_COPY)).is_empty(), "a register it only hands on");
    assert!(used(Some(OpCode::CPUI_MULTIEQUAL)).is_empty(), "one a join may never take");
    assert_eq!(used(Some(OpCode::CPUI_INT_NEGATE)), vec![(RDX, 8)]);
}

#[test]
fn a_parameter_is_the_low_bytes_of_its_register() {
    let space = |flags: u32| {
        let kind = spacetype::IPTR_PROCESSOR;
        Rc::new(AddrSpace::new(kind, "register", flags & addrspace_flags::big_endian != 0, 8, 1, 3, flags, 1, 1))
    };
    let little = space(addrspace_flags::hasphysical);
    let at = |sp: &Rc<AddrSpace>, off: u64| Address::new(Rc::clone(sp), off);
    assert!(in_low_bytes(&at(&little, RDX), 4, &at(&little, RDX), 8), "ldexp(double, int): edx of rdx");
    assert!(in_low_bytes(&at(&little, RDX), 8, &at(&little, RDX), 8));
    assert!(!in_low_bytes(&at(&little, RDX + 4), 4, &at(&little, RDX), 8), "the high half");
    assert!(!in_low_bytes(&at(&little, RDX), 8, &at(&little, RDX), 4), "a parameter wider than the trial");
    let big = space(addrspace_flags::hasphysical | addrspace_flags::big_endian);
    assert!(in_low_bytes(&at(&big, 0x18 + 4), 4, &at(&big, 0x18), 8), "PowerPC64 int of r3");
    assert!(!in_low_bytes(&at(&big, 0x18), 4, &at(&big, 0x18), 8));
}

/// A callee's stack parameters count as filled only when an active trial fills
/// each one and no other slot in front of the last is open.
#[test]
fn stack_parameters_are_filled_only_without_another_open_slot() {
    let (reg, stack) = (reg_space(), stack_space());
    let slot = |off: u64| Address::new(Rc::clone(&stack), off);
    let stated = [(Address::new(reg, RDI), 8, ()), (slot(8), 8, ()), (slot(24), 8, ())];
    let trials = |slots: &[(u64, int4)]| {
        let mut active = crate::fspec::ParamActive::new(true);
        for &(off, size) in slots {
            active.register_trial(&slot(off), size);
        }
        for i in 0..active.get_num_trials() {
            active.get_trial_mut(i).mark_active();
        }
        active
    };
    let filled = Some(vec![slot(8), slot(24)]);
    assert_eq!(filled_stack(&stated, &trials(&[(8, 8), (24, 8)])), filled);
    // A slot past the last parameter is the caller's own business.
    assert_eq!(filled_stack(&stated, &trials(&[(8, 8), (24, 8), (32, 8)])), filled);
    // A parameter the call omits, leaves unproven or fills in part.
    assert_eq!(filled_stack(&stated, &trials(&[(24, 8)])), None);
    assert_eq!(filled_stack(&stated, &trials(&[(8, 8), (24, 4)])), None);
    let mut unproven = trials(&[(8, 8), (24, 8)]);
    unproven.get_trial_mut(0).mark_inactive();
    assert_eq!(filled_stack(&stated, &unproven), None);
    // A scratch slot between the parameters, active or not, and once ruled out.
    let mut scratch = trials(&[(8, 8), (16, 8), (24, 8)]);
    assert_eq!(filled_stack(&stated, &scratch), None);
    scratch.get_trial_mut(1).mark_inactive();
    assert_eq!(filled_stack(&stated, &scratch), None);
    scratch.get_trial_mut(1).mark_no_use();
    assert_eq!(filled_stack(&stated, &scratch), filled);
    // The last parameter is in a register, or in neither.
    assert_eq!(filled_stack(&stated[..1], &trials(&[(8, 8)])), None);
    let join = Rc::new(AddrSpace::new(spacetype::IPTR_JOIN, "join", false, 8, 1, 6, 0, 0, 0));
    assert_eq!(filled_stack(&[(slot(8), 8, ()), (Address::new(join, 0), 16, ())], &trials(&[(8, 8)])), None);
}
