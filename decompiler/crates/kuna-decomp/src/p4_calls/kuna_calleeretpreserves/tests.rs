//! Tests for the callee-body answer about a call's RETURN register.
//!
//! These pin the ways the predicate must fail closed on hand-built summaries,
//! and, on a reduced two-register model, the per-register answer for a
//! value-returning body (GH-878). The remaining gates that consult the
//! prototype MODEL -- the evidence write being a register the convention names
//! among them -- are pinned end to end, against a
//! real architecture and with an `endbr64; ret` negative control, by
//! `tests/stages/kuna-calleeretpreserves.xml`. The end-to-end witness -- an MSVC `/GS` `main` returning its cookie
//! check instead of the zero it set -- lives in
//! `tests/stages/kuna-calleeretpreserves.xml` and
//! `tests/cli/main-returns-invented-cookie.json`.

use super::*;

use std::rc::Rc;

use kuna_base::space::{
    addrspace_flags, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
};

use crate::context::{ArchContext, TypeOp};
use crate::dtype::{type_class, type_metatype, Datatype};
use crate::fspec::{effect_type, EffectRecord, ParamEntry, ProtoModel};
use crate::kuna_rustabi::CalleeReturnWrites;
use kuna_num::opcodes::OpCode;

/// The convention, reduced to what the rule reads: RAX (here 0x00) killed by
/// call, RBX (0x10) preserved.
fn with_convention(fd: &Funcdata, fc: &mut FuncCallSpecs) {
    let ram = space(fd, "ram");
    let mut model = ProtoModel::new(fd.get_arch().manage());
    model.build_param_list("standard").unwrap();
    let input = ParamEntry::seed(
        0,
        type_class::TYPECLASS_GENERAL,
        Rc::clone(&ram),
        0x20,
        8,
        1,
        0,
        0,
        true,
        false,
        &[],
        fd.get_arch().manage(),
    )
    .unwrap();
    model.input_mut().push_entry(input);
    model.input_mut().finish_decode();
    let output = ParamEntry::seed(
        0,
        type_class::TYPECLASS_GENERAL,
        Rc::clone(&ram),
        0x00,
        8,
        1,
        0,
        0,
        true,
        false,
        &[],
        fd.get_arch().manage(),
    )
    .unwrap();
    model.output_mut().push_entry(output);
    model.output_mut().finish_decode();
    for (off, ty) in [
        (0x00u64, effect_type::KILLEDBYCALL),
        (0x08, effect_type::KILLEDBYCALL),
        (0x10, effect_type::UNAFFECTED),
    ] {
        let mut vd = kuna_num::pcoderaw::VarnodeData::default();
        vd.space = Some(Rc::clone(&ram));
        vd.offset = off;
        vd.size = 8;
        model.push_effect(EffectRecord::from_varnode(vd, ty));
    }
    let void_ty = Rc::new(Datatype::new(0, type_metatype::TYPE_VOID));
    fc.proto_mut().set_internal(Rc::new(model), void_ty);
}

/// A minimal fixture: a `register` (processor) space, a `stack` spacebase, and
/// the option in the requested state.
fn build_fd() -> Funcdata {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    m.insert_space(Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "ram",
        false,
        8,
        1,
        2,
        addrspace_flags::hasphysical,
        1,
        1,
    )))
    .unwrap();
    m.insert_space(Rc::new(AddrSpace::new(
        spacetype::IPTR_SPACEBASE,
        "stack",
        false,
        8,
        1,
        3,
        0,
        1,
        1,
    )))
    .unwrap();
    let ctx = ArchContext::new(m);
    let glb = Rc::new(ctx);
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let addr = Address::new(ram, 0x1000);
    Funcdata::new("caller", "caller", glb, addr, 0x1000_0000, 0x40).unwrap()
}

fn space(fd: &Funcdata, name: &str) -> Rc<AddrSpace> {
    Rc::clone(fd.get_arch().manage().get_space_by_name(name).unwrap())
}

/// A direct CALL and the call spec that names its callee entry.
fn build_call(fd: &mut Funcdata, entry_off: u64) -> (FuncCallSpecs, Address) {
    let ram = space(fd, "ram");
    let root = fd.bblocks_root_pub();
    let bl = fd.bblocks_mut().new_block_basic(root);
    fd.bblocks_mut().set_start_block(root, bl);
    let call = fd.new_op(1, Address::new(Rc::clone(&ram), 0x1010));
    fd.obank_mut()
        .change_opcode(call, TypeOp::new(OpCode::CPUI_CALL, 0, "CPUI_CALL".to_string()));
    let entry = Address::new(Rc::clone(&ram), entry_off);
    let target = fd.new_code_ref(&entry);
    let _ = fd.op_set_input(call, target, 0);
    fd.op_insert(call, bl, None);
    let mut fc = FuncCallSpecs::new(call, entry.clone());
    with_convention(fd, &mut fc);
    (fc, entry)
}

/// Record the cookie checker's shape: it rolls a scratch register and sets the
/// flags, and never touches the return register.
fn cookie_checker(fd: &Funcdata) -> Rc<CalleeReturnWrites> {
    let ram = space(fd, "ram").get_index();
    // RCX (0x20) plus a flag byte (0x200), and the stack pointer every RET writes.
    Rc::new(CalleeReturnWrites::from_parts(
        vec![(ram, 0x20, 8), (ram, 0x200, 1), (ram, 0x80, 8)],
        Vec::new(),
        true,
    ))
}

#[test]
fn an_incomplete_or_missing_probe_narrows_nothing() {
    let mut fd = build_fd();
    let (fc, entry) = build_call(&mut fd, 0x2000);
    let rax = Address::new(space(&fd, "ram"), 0x00);
    assert!(!callee_never_writes(&fd, &fc, &rax, 8), "no probe recorded");
    let ram = space(&fd, "ram").get_index();
    fd.kuna_set_callee_ret_writes(
        &entry,
        Rc::new(CalleeReturnWrites::from_parts(vec![(ram, 0x20, 8)], Vec::new(), false)),
    );
    assert!(!callee_never_writes(&fd, &fc, &rax, 8), "an incomplete walk proves nothing");
}

#[test]
fn a_locked_void_declaration_keeps_the_abi_return_storage_available_to_the_body_proof() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    fc.proto_mut().set_output_lock(true);
    fd.kuna_set_callee_ret_writes(&entry, cookie_checker(&fd));
    let rax = Address::new(space(&fd, "ram"), 0x00);
    assert!(callee_preserves_return_storage(&fd, &fc, &rax, 8));
}

#[test]
fn a_scratch_register_outside_the_abi_output_is_not_globally_preserved() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    fc.proto_mut().set_output_lock(true);
    fd.kuna_set_callee_ret_writes(&entry, cookie_checker(&fd));
    let scratch = Address::new(space(&fd, "ram"), 0x08);
    assert!(!callee_preserves_return_storage(&fd, &fc, &scratch, 8));
}

#[test]
fn a_wide_killed_range_resolves_only_the_exact_locked_void_output_slice() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    fc.proto_mut().set_output_lock(true);
    fd.kuna_set_callee_ret_writes(&entry, cookie_checker(&fd));

    let whole_xmm = Address::new(space(&fd, "ram"), 0x00);
    let refined_high_half = Address::new(space(&fd, "ram"), 0x04);
    let upper_scratch = Address::new(space(&fd, "ram"), 0x08);
    assert_eq!(
        characterize_preserved_output(&fc, &whole_xmm, 16),
        Containment::ContainedBy
    );
    assert!(callee_preserves_return_storage(&fd, &fc, &whole_xmm, 8));
    assert!(!callee_preserves_return_storage(&fd, &fc, &whole_xmm, 16));
    assert!(exact_cookie_preserves_return_storage(&fd, &fc, &whole_xmm, 8));
    assert!(!exact_cookie_preserves_return_storage(&fd, &fc, &whole_xmm, 16));
    assert_eq!(
        characterize_preserved_output(&fc, &refined_high_half, 4),
        Containment::ContainsUnjustified
    );
    assert!(
        !callee_preserves_return_storage(&fd, &fc, &refined_high_half, 4),
        "the generic complete-body proof remains justified-storage only"
    );
    assert!(exact_cookie_preserves_unjustified_return_slice(
        &fd,
        &fc,
        &refined_high_half,
        4,
    ));
    assert!(!exact_cookie_preserves_return_storage(&fd, &fc, &upper_scratch, 8));
    assert!(!exact_cookie_preserves_unjustified_return_slice(
        &fd,
        &fc,
        &upper_scratch,
        8,
    ));

    let generic = callee_preserved_output_within(&fd, &fc, &whole_xmm, 16)
        .expect("the complete body proof resolves the exact output slice");
    assert_eq!(generic.offset, 0x00);
    assert_eq!(generic.size, 8);
    let exact = exact_cookie_preserved_output_within(&fd, &fc, &whole_xmm, 16)
        .expect("the 8-byte ABI output inside the 16-byte machine register");
    assert_eq!(exact.offset, 0x00);
    assert_eq!(exact.size, 8);
}

#[test]
fn a_body_write_to_the_abi_return_storage_wins() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    fc.proto_mut().set_output_lock(true);
    let ram = space(&fd, "ram").get_index();
    fd.kuna_set_callee_ret_writes(
        &entry,
        Rc::new(CalleeReturnWrites::from_parts(
            vec![(ram, 0x00, 8), (ram, 0x20, 8)],
            Vec::new(),
            true,
        )),
    );
    let rax = Address::new(space(&fd, "ram"), 0x00);
    assert!(!callee_preserves_return_storage(&fd, &fc, &rax, 8));
}

#[test]
fn an_exact_cookie_marker_does_not_override_a_known_return_storage_write() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    fc.proto_mut().set_output_lock(true);
    let ram = space(&fd, "ram").get_index();
    fd.kuna_set_callee_ret_writes(
        &entry,
        Rc::new(CalleeReturnWrites::from_parts(
            vec![(ram, 0x00, 8), (ram, 0x20, 8)],
            Vec::new(),
            false,
        )),
    );
    let rax = Address::new(space(&fd, "ram"), 0x00);
    assert!(!exact_cookie_preserves_return_storage(&fd, &fc, &rax, 8));
    let refined_high_half = Address::new(space(&fd, "ram"), 0x04);
    assert!(!exact_cookie_preserves_unjustified_return_slice(
        &fd,
        &fc,
        &refined_high_half,
        4,
    ));
}

#[test]
fn an_exact_cookie_marker_yields_to_an_incomplete_output_space_store() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    fc.proto_mut().set_output_lock(true);
    let ram = space(&fd, "ram");
    let summary = Rc::new(CalleeReturnWrites::from_parts(
        Vec::new(),
        vec![ram.get_index()],
        false,
    ));
    assert!(summary.written_ranges().is_empty());
    assert_eq!(summary.store_spaces(), &[ram.get_index()]);
    assert!(!summary.is_complete());
    fd.kuna_set_callee_ret_writes(&entry, summary);

    let rax = Address::new(ram, 0x00);
    assert!(!exact_cookie_preserves_return_storage(&fd, &fc, &rax, 8));
}

#[test]
fn an_incomplete_store_outside_the_output_processor_space_is_not_a_write_veto() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    fc.proto_mut().set_output_lock(true);
    let stack = space(&fd, "stack");
    fd.kuna_set_callee_ret_writes(
        &entry,
        Rc::new(CalleeReturnWrites::from_parts(
            Vec::new(),
            vec![stack.get_index()],
            false,
        )),
    );

    let rax = Address::new(space(&fd, "ram"), 0x00);
    assert!(exact_cookie_preserves_return_storage(&fd, &fc, &rax, 8));
}

/// A prototype carrying its own effect override has had a deliberate statement
/// made about the call, so the inferred body proof cannot replace it.
#[test]
fn an_explicit_effect_override_wins_over_the_body_proof() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    fc.proto_mut().set_output_lock(true);
    fd.kuna_set_callee_ret_writes(&entry, cookie_checker(&fd));
    let mut vd = kuna_num::pcoderaw::VarnodeData::default();
    vd.space = Some(space(&fd, "ram"));
    vd.offset = 0x00;
    vd.size = 8;
    fc.proto_mut()
        .push_effect_override(EffectRecord::from_varnode(vd, effect_type::KILLEDBYCALL));
    let rax = Address::new(space(&fd, "ram"), 0x00);
    assert!(!callee_preserves_return_storage(&fd, &fc, &rax, 8));
}

#[test]
fn an_exact_cookie_marker_does_not_override_an_explicit_effect() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    fc.proto_mut().set_output_lock(true);
    fd.kuna_set_callee_ret_writes(&entry, cookie_checker(&fd));
    let mut vd = kuna_num::pcoderaw::VarnodeData::default();
    vd.space = Some(space(&fd, "ram"));
    vd.offset = 0x00;
    vd.size = 8;
    fc.proto_mut()
        .push_effect_override(EffectRecord::from_varnode(vd, effect_type::KILLEDBYCALL));
    let rax = Address::new(space(&fd, "ram"), 0x00);
    assert!(!exact_cookie_preserves_return_storage(&fd, &fc, &rax, 8));
    let refined_high_half = Address::new(space(&fd, "ram"), 0x04);
    assert!(!exact_cookie_preserves_unjustified_return_slice(
        &fd,
        &fc,
        &refined_high_half,
        4,
    ));
}

/// The load-bearing half. A body that writes only the stack pointer is what a
/// stub, a placeholder and an entry decoded at the wrong address all look like,
#[test]
fn a_stack_range_is_never_narrowed() {
    let mut fd = build_fd();
    let (fc, entry) = build_call(&mut fd, 0x2000);
    let w = cookie_checker(&fd);
    fd.kuna_set_callee_ret_writes(&entry, w);
    let slot = Address::new(space(&fd, "stack"), 0xffffffffffffffe0);
    assert!(!callee_never_writes(&fd, &fc, &slot, 8));
}

/// An indirect call has no entry address to decode, so it is never narrowed.
#[test]
fn an_indirect_call_is_never_narrowed() {
    let mut fd = build_fd();
    let (fc, _) = build_call(&mut fd, 0x2000);
    let indirect = FuncCallSpecs::new(fc.get_op(), Address::default());
    let rax = Address::new(space(&fd, "ram"), 0x00);
    assert!(!callee_never_writes(&fd, &indirect, &rax, 8));
}

/// The convention of [`with_convention`] with a second return register beside
/// RAX at `second`: 0x08 is no argument register (MIPS `$v1`), 0x20 is the
/// first argument register (ARM `r1` is both).
fn with_two_return_registers(fd: &Funcdata, fc: &mut FuncCallSpecs, second: u64) {
    let ram = space(fd, "ram");
    let entry = |base: u64, grp: int4, prev: &[ParamEntry]| {
        ParamEntry::seed(
            grp,
            type_class::TYPECLASS_GENERAL,
            Rc::clone(&ram),
            base,
            8,
            1,
            0,
            0,
            true,
            false,
            prev,
            fd.get_arch().manage(),
        )
        .unwrap()
    };
    let mut model = ProtoModel::new(fd.get_arch().manage());
    model.build_param_list("standard").unwrap();
    model.input_mut().push_entry(entry(0x20, 0, &[]));
    model.input_mut().finish_decode();
    let first = entry(0x00, 0, &[]);
    let pair = entry(second, 1, std::slice::from_ref(&first));
    model.output_mut().push_entry(first);
    model.output_mut().push_entry(pair);
    model.output_mut().finish_decode();
    for (off, ty) in [
        (0x00u64, effect_type::KILLEDBYCALL),
        (0x08, effect_type::KILLEDBYCALL),
        (0x20, effect_type::KILLEDBYCALL),
        (0x10, effect_type::UNAFFECTED),
    ] {
        let mut vd = kuna_num::pcoderaw::VarnodeData::default();
        vd.space = Some(Rc::clone(&ram));
        vd.offset = off;
        vd.size = 8;
        model.push_effect(EffectRecord::from_varnode(vd, ty));
    }
    fc.proto_mut().set_model(Some(Rc::new(model)));
}

/// GH-878: a callee that returns its value in the first register and never
/// touches the second leaves the caller's own value there, as gcc's
/// `-fipa-ra` relies on with `$v1`; the register it does write stays killed.
#[test]
fn a_second_return_register_the_body_never_writes_keeps_the_callers_value() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    with_two_return_registers(&fd, &mut fc, 0x08);
    let ram = space(&fd, "ram").get_index();
    fd.kuna_set_callee_ret_writes(
        &entry,
        Rc::new(CalleeReturnWrites::from_parts(vec![(ram, 0x00, 8), (ram, 0x80, 8)], Vec::new(), true)),
    );
    let second = Address::new(space(&fd, "ram"), 0x08);
    let first = Address::new(space(&fd, "ram"), 0x00);
    assert!(callee_preserves_return_storage(&fd, &fc, &second, 8));
    assert!(!callee_preserves_return_storage(&fd, &fc, &first, 8));
}

/// The same body answers nothing for a second return register the convention
/// also passes arguments in: kept across the call, a value placed for an
/// earlier call would reach the next one as an extra argument.
#[test]
fn a_second_return_register_that_carries_arguments_stays_killed() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    with_two_return_registers(&fd, &mut fc, 0x20);
    let ram = space(&fd, "ram").get_index();
    fd.kuna_set_callee_ret_writes(
        &entry,
        Rc::new(CalleeReturnWrites::from_parts(vec![(ram, 0x00, 8), (ram, 0x80, 8)], Vec::new(), true)),
    );
    let second = Address::new(space(&fd, "ram"), 0x20);
    assert!(!callee_preserves_return_storage(&fd, &fc, &second, 8));
}

/// The written return register is itself the evidence that the body did work,
/// so the one-instruction body a MIPS `jr ra` with its delay slot decodes to
/// (`jr ra; addiu v0,a0,1`) still answers for `$v1`.
#[test]
fn a_one_instruction_value_returning_body_still_answers_for_the_second_register() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    with_two_return_registers(&fd, &mut fc, 0x08);
    let ram = space(&fd, "ram");
    fd.kuna_set_callee_ret_writes(
        &entry,
        Rc::new(
            CalleeReturnWrites::from_parts_sized(vec![(ram.get_index(), 0x00, 8)], Vec::new(), true, 1)
                .through_a_mode_switch(),
        ),
    );
    assert!(callee_preserves_return_storage(&fd, &fc, &Address::new(Rc::clone(&ram), 0x08), 8));
}

/// A walk that only finished by reading through an ARM or MIPS `setISAMode`
/// keeps a void helper's answer for return storage no argument travels in, and
/// gives none for a register that is both.
#[test]
fn a_mode_switched_void_body_answers_only_for_non_argument_return_storage() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    with_two_return_registers(&fd, &mut fc, 0x20);
    let ram = space(&fd, "ram");
    let body = || CalleeReturnWrites::from_parts(vec![(ram.get_index(), 0x10, 8)], Vec::new(), true);
    let argument = Address::new(Rc::clone(&ram), 0x20);
    let first = Address::new(Rc::clone(&ram), 0x00);
    fd.kuna_set_callee_ret_writes(&entry, Rc::new(body()));
    assert!(callee_preserves_return_storage(&fd, &fc, &argument, 8), "a walk that needed no switch");
    fd.kuna_set_callee_ret_writes(&entry, Rc::new(body().through_a_mode_switch()));
    assert!(!callee_preserves_return_storage(&fd, &fc, &argument, 8));
    assert!(callee_preserves_return_storage(&fd, &fc, &first, 8));
}

/// A locked `int` declaration (DWARF's `int hk(int)`) names only the first
/// return register. The second is scratch for that call, and the value-returning
/// arm still answers for it; a body that writes no return register at all does
/// not get the void helper's answer for it.
#[test]
fn a_locked_int_declaration_leaves_the_second_register_to_the_value_arm() {
    let mut fd = build_fd();
    let (mut fc, entry) = build_call(&mut fd, 0x2000);
    with_two_return_registers(&fd, &mut fc, 0x08);
    let ram = space(&fd, "ram");
    fc.proto_mut().set_output(&crate::fspec::ParameterPieces {
        addr: Address::new(Rc::clone(&ram), 0x00),
        type_: Some(Rc::new(Datatype::new(8, type_metatype::TYPE_INT))),
        flags: 0,
    });
    fc.proto_mut().set_output_lock(true);
    let second = Address::new(Rc::clone(&ram), 0x08);
    assert_eq!(characterize_preserved_output(&fc, &second, 8), Containment::NoContainment);
    fd.kuna_set_callee_ret_writes(
        &entry,
        Rc::new(CalleeReturnWrites::from_parts(vec![(ram.get_index(), 0x00, 8)], Vec::new(), true)),
    );
    assert!(callee_preserves_return_storage(&fd, &fc, &second, 8));
    fd.kuna_set_callee_ret_writes(
        &entry,
        Rc::new(CalleeReturnWrites::from_parts(vec![(ram.get_index(), 0x10, 8)], Vec::new(), true)),
    );
    assert!(!callee_preserves_return_storage(&fd, &fc, &second, 8));
}

/// gcc's `void work(int v) { sink += v; }` writes memory and the flags, no
/// register the convention names. The memory write is the body evidence; the
/// same body without it is still refused.
#[test]
fn a_body_that_writes_only_memory_and_flags_keeps_the_callers_value() {
    let mut fd = build_fd();
    let (fc, entry) = build_call(&mut fd, 0x2000);
    let ram = space(&fd, "ram").get_index();
    let stack = space(&fd, "stack").get_index();
    let rax = Address::new(space(&fd, "ram"), 0x00);
    let flags = vec![(ram, 0x200, 1), (ram, 0x80, 8)];
    fd.kuna_set_callee_ret_writes(&entry, Rc::new(CalleeReturnWrites::from_parts(flags.clone(), Vec::new(), true)));
    assert!(!callee_preserves_return_storage(&fd, &fc, &rax, 8), "flags alone are no evidence");
    fd.kuna_set_callee_ret_writes(&entry, Rc::new(CalleeReturnWrites::from_parts(flags, vec![stack], true)));
    assert!(callee_preserves_return_storage(&fd, &fc, &rax, 8));
}

/// A callee whose own walk stopped at a returning call answers from its call
/// tree: a complete tree that never writes the return storage keeps the
/// caller's value, and a tree that writes it, or is incomplete, does not.
#[test]
fn a_call_tree_answers_for_a_callee_whose_walk_stopped_at_a_call() {
    let mut fd = build_fd();
    let (fc, entry) = build_call(&mut fd, 0x2000);
    let ram = space(&fd, "ram").get_index();
    let stack = space(&fd, "stack").get_index();
    let rax = Address::new(space(&fd, "ram"), 0x00);
    fd.kuna_set_callee_ret_writes(&entry, Rc::new(CalleeReturnWrites::from_parts(Vec::new(), vec![stack], false)));
    assert!(!callee_preserves_return_storage(&fd, &fc, &rax, 8), "no tree was read");
    let tree = |writes, complete| Rc::new(CalleeReturnWrites::from_parts(writes, vec![stack], complete));
    fd.kuna_set_callee_tree_writes(&entry, tree(vec![(ram, 0x200, 1)], true));
    assert!(callee_preserves_return_storage(&fd, &fc, &rax, 8));
    fd.kuna_set_callee_tree_writes(&entry, tree(vec![(ram, 0x200, 1), (ram, 0x00, 4)], true));
    assert!(!callee_preserves_return_storage(&fd, &fc, &rax, 8), "a nested body writes EAX");
    fd.kuna_set_callee_tree_writes(&entry, tree(vec![(ram, 0x200, 1)], false));
    assert!(!callee_preserves_return_storage(&fd, &fc, &rax, 8), "an incomplete tree proves nothing");
}

/// A tail call returns the callee's result or nothing, so the same body keeps
/// no value across a call followed by a return planted at its own address.
#[test]
fn a_tail_call_keeps_no_value_for_the_callers_return() {
    let mut fd = build_fd();
    let (fc, entry) = build_call(&mut fd, 0x2000);
    let ram = space(&fd, "ram").get_index();
    let stack = space(&fd, "stack").get_index();
    let rax = Address::new(space(&fd, "ram"), 0x00);
    fd.kuna_set_callee_ret_writes(
        &entry,
        Rc::new(CalleeReturnWrites::from_parts(vec![(ram, 0x200, 1)], vec![stack], true)),
    );
    assert!(callee_preserves_return_storage(&fd, &fc, &rax, 8));
    let bl = fd.obank().get(fc.get_op()).and_then(|op| op.get_parent()).unwrap();
    let ret = fd.new_op(1, Address::new(space(&fd, "ram"), 0x1010));
    fd.obank_mut().change_opcode(ret, TypeOp::new(OpCode::CPUI_RETURN, 0, "CPUI_RETURN".to_string()));
    fd.op_insert(ret, bl, None);
    assert!(!callee_preserves_return_storage(&fd, &fc, &rax, 8), "the jump's own return");
}
