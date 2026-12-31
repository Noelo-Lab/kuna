//! Unit tests for the recovered-prototype converter and its acceptance policy.
//!
//! The end-to-end witness -- a callee's recovered prototype reaching its
//! caller's own signature, and a five-argument call to a one-parameter callee
//! surviving the park -- lives in `tests/cli/protoorder-*.json`, which drives
//! the whole `decompile-all` path the option actually changes.

use super::*;

use kuna_base::space::{spacetype, AddrSpace, AddrSpaceManager};
use kuna_base::types::uintb;

use crate::dtype::{type_metatype, Datatype};
use crate::fspec::{parameter_pieces_flags, ParameterPieces, ProtoModel};

fn reg_space() -> Rc<AddrSpace> {
    Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 8, 1, 1, 0, 0, 0))
}

fn stack_space() -> Rc<AddrSpace> {
    Rc::new(AddrSpace::new(spacetype::IPTR_SPACEBASE, "stack", false, 8, 1, 2, 0, 0, 0))
}

fn at(space: &Rc<AddrSpace>, off: uintb) -> Address {
    Address::new(Rc::clone(space), off)
}

fn int8() -> Rc<Datatype> {
    Rc::new(Datatype::new_with_align(8, 8, type_metatype::TYPE_INT))
}

fn voidt() -> Rc<Datatype> {
    Rc::new(Datatype::new(0, type_metatype::TYPE_VOID))
}

/// A proto with a model and an internal store: the shape recovery leaves behind
/// on a decompiled function.
fn recovered_proto(params: &[(Address, Rc<Datatype>)], out: Rc<Datatype>) -> FuncProto {
    let mgr = AddrSpaceManager::new();
    let model = Rc::new(ProtoModel::new(&mgr));
    let mut fp = FuncProto::new();
    fp.set_internal(model, voidt());
    for (i, (addr, ct)) in params.iter().enumerate() {
        let piece = ParameterPieces {
            addr: addr.clone(),
            type_: Some(Rc::clone(ct)),
            flags: 0,
        };
        fp.set_param(i as int4, &format!("a{i}"), &piece);
    }
    let out_piece = ParameterPieces {
        addr: Address::new_invalid(),
        type_: Some(out),
        flags: 0,
    };
    fp.set_output(&out_piece);
    fp
}

#[test]
fn converter_carries_types_names_and_storage() {
    let reg = reg_space();
    let fp = recovered_proto(&[(at(&reg, 0x38), int8()), (at(&reg, 0x30), int8())], int8());
    let (pieces, storage) = recovered_pieces(&fp, "sub_3700").expect("accepted");
    assert_eq!(pieces.name, "sub_3700");
    assert_eq!(pieces.intypes.len(), 2);
    assert_eq!(pieces.innames, vec!["a0".to_string(), "a1".to_string()]);
    // The parked list is OPEN past the recovered parameters: a caller that
    // passes more than the callee recovered still recovers the rest, because a
    // call spec whose prototype is locked AND variadic keeps active-input
    // recovery on (`ActionFuncLink::func_link_input`: `if !inputlocked ||
    // varargs`).  A closed list would delete those arguments outright.
    assert!(pieces.has_open_input_tail());
    assert_eq!(pieces.first_var_arg_slot, PrototypePieces::RECOVERED_INPUT_TAIL);
    assert_eq!(storage, vec![(at(&reg, 0x38), 8), (at(&reg, 0x30), 8)]);
}

#[test]
fn void_in_void_out_is_declined() {
    let fp = recovered_proto(&[], voidt());
    assert_eq!(recovered_pieces(&fp, "sub_1000").err(), Some(Decline::VoidVoid));
}

#[test]
fn void_in_with_a_return_type_is_kept() {
    let fp = recovered_proto(&[], int8());
    let (pieces, storage) = recovered_pieces(&fp, "sub_1000").expect("accepted");
    assert!(pieces.intypes.is_empty());
    assert!(storage.is_empty());
}

#[test]
fn variadic_is_declined() {
    let reg = reg_space();
    let mut fp = recovered_proto(&[(at(&reg, 0x38), int8())], int8());
    fp.set_dotdotdot(true);
    assert_eq!(recovered_pieces(&fp, "sub_2000").err(), Some(Decline::Variadic));
}

#[test]
fn a_prototype_with_no_store_is_declined() {
    let fp = FuncProto::new();
    assert_eq!(recovered_pieces(&fp, "sub_3000").err(), Some(Decline::NoRecovery));
}

#[test]
fn a_hidden_return_parameter_is_declined() {
    let reg = reg_space();
    let mgr = AddrSpaceManager::new();
    let model = Rc::new(ProtoModel::new(&mgr));
    let mut fp = FuncProto::new();
    fp.set_internal(model, voidt());
    let piece = ParameterPieces {
        addr: at(&reg, 0x38),
        type_: Some(int8()),
        flags: parameter_pieces_flags::HIDDENRETPARM,
    };
    fp.set_param(0, "a0", &piece);
    assert_eq!(recovered_pieces(&fp, "sub_5000").err(), Some(Decline::HiddenParam));
}

/// The recovered storage is reported alongside the types so the park can
/// compare it with the model's own assignment; a skipped argument register is
/// the shape that comparison exists to catch.
#[test]
fn a_skipped_register_is_visible_in_the_recovered_storage() {
    let reg = reg_space();
    let fp = recovered_proto(&[(at(&reg, 0x38), int8()), (at(&reg, 0x10), int8())], int8());
    let (_pieces, storage) = recovered_pieces(&fp, "sub_3700").expect("accepted");
    // What the model would say from the types alone is the first two argument
    // registers in canonical order; the second parameter is not there.
    let model = vec![(at(&reg, 0x38), 8), (at(&reg, 0x30), 8)];
    assert_ne!(storage, model);
}

/// A stack parameter the model would have put in a register: same comparison.
#[test]
fn a_stack_parameter_is_visible_in_the_recovered_storage() {
    let reg = reg_space();
    let stack =
        Rc::new(AddrSpace::new(spacetype::IPTR_SPACEBASE, "stack", false, 8, 1, 2, 0, 1, 1));
    let fp = recovered_proto(&[(at(&stack, 0x8), int8())], int8());
    let (_pieces, storage) = recovered_pieces(&fp, "sub_6000").expect("accepted");
    assert_eq!(storage, vec![(at(&stack, 0x8), 8)]);
    assert_ne!(storage, vec![(at(&reg, 0x38), 8)]);
}

/// The over-recovery trim: a trailing parameter the body never reads is not
/// stated, so no caller has to materialise it.  Here the third parameter's
/// register is written before every path terminator and never read -- the
/// register an earlier call left live.
#[test]
fn a_provably_dead_trailing_parameter_is_trimmed() {
    let reg = reg_space();
    let fp = recovered_proto(
        &[(at(&reg, 0x38), int8()), (at(&reg, 0x30), int8()), (at(&reg, 0x10), int8())],
        int8(),
    );
    let (mut pieces, mut storage) = recovered_pieces(&fp, "sub_7000").expect("accepted");
    let cuts = vec![(0x10..0x18).map(|b| (reg.get_index(), b)).collect::<Vec<_>>()];
    let facts = crate::kuna_calleedeadarg::CalleeEntryDead::from_parts(
        reg.get_index(),
        // The first two parameters' registers are read before they are written.
        vec![(reg.get_index(), 0x38, 8), (reg.get_index(), 0x30, 8)],
        cuts,
        true,
    );
    assert_eq!(trim_unjustified_tail(&mut pieces, &mut storage, &facts), 1);
    assert_eq!(pieces.intypes.len(), 2);
    assert_eq!(pieces.innames, vec!["a0".to_string(), "a1".to_string()]);
    assert_eq!(storage, vec![(at(&reg, 0x38), 8), (at(&reg, 0x30), 8)]);
}

/// The shape that deleted an argument at a caller before the tail carried the
/// burden of proof: `save_cwd` (`findutils/find -O2`, one parameter in the
/// DWARF) is recovered with three because a nested call reads `rdx` the body
/// never writes.  `rdx` is neither read nor provably dead, so it is only
/// "possible"; `rsi` is written before every terminator.  Both go.
#[test]
fn a_trailing_parameter_the_body_never_reads_is_trimmed() {
    let reg = reg_space();
    let fp = recovered_proto(
        &[(at(&reg, 0x38), int8()), (at(&reg, 0x30), int8()), (at(&reg, 0x10), int8())],
        int8(),
    );
    let (mut pieces, mut storage) = recovered_pieces(&fp, "sub_24230").expect("accepted");
    // One terminator, reached with only `rsi` written: `rdx` is untouched.
    let cuts = vec![(0x30..0x38).map(|b| (reg.get_index(), b)).collect::<Vec<_>>()];
    let facts = crate::kuna_calleedeadarg::CalleeEntryDead::from_parts(
        reg.get_index(),
        vec![(reg.get_index(), 0x38, 8)],
        cuts,
        true,
    );
    assert_eq!(trim_unjustified_tail(&mut pieces, &mut storage, &facts), 2);
    assert_eq!(pieces.intypes.len(), 1);
    assert_eq!(storage, vec![(at(&reg, 0x38), 8)]);
}

/// A parameter the entry walk cannot speak about -- one on the stack -- is not
/// evidence of itself, and the floor keeps the caller free to pass it anyway.
#[test]
fn a_stack_tail_parameter_is_trimmed() {
    let reg = reg_space();
    let stack =
        Rc::new(AddrSpace::new(spacetype::IPTR_SPACEBASE, "stack", false, 8, 1, 2, 0, 1, 1));
    let fp = recovered_proto(&[(at(&reg, 0x38), int8()), (at(&stack, 0x8), int8())], int8());
    let (mut pieces, mut storage) = recovered_pieces(&fp, "sub_7300").expect("accepted");
    let facts = crate::kuna_calleedeadarg::CalleeEntryDead::from_parts(
        reg.get_index(),
        vec![(reg.get_index(), 0x38, 8)],
        vec![Vec::new()],
        true,
    );
    assert_eq!(trim_unjustified_tail(&mut pieces, &mut storage, &facts), 1);
    assert_eq!(storage, vec![(at(&reg, 0x38), 8)]);
}

/// Only the tail is trimmed: removing an interior parameter would leave a hole
/// the convention re-packs, which silently re-binds every later type.
#[test]
fn an_interior_dead_parameter_is_left_alone() {
    let reg = reg_space();
    let fp = recovered_proto(&[(at(&reg, 0x38), int8()), (at(&reg, 0x30), int8())], int8());
    let (mut pieces, mut storage) = recovered_pieces(&fp, "sub_7100").expect("accepted");
    // The FIRST parameter's register is the provably dead one; the LAST is read.
    let cuts = vec![(0x38..0x40).map(|b| (reg.get_index(), b)).collect::<Vec<_>>()];
    let facts = crate::kuna_calleedeadarg::CalleeEntryDead::from_parts(
        reg.get_index(),
        vec![(reg.get_index(), 0x30, 8)],
        cuts,
        true,
    );
    assert_eq!(trim_unjustified_tail(&mut pieces, &mut storage, &facts), 0);
    assert_eq!(pieces.intypes.len(), 2);
}

/// An incomplete walk proves nothing, so nothing is trimmed and the recovered
/// list stands or falls on the rest of the policy.
#[test]
fn an_incomplete_walk_trims_nothing() {
    let reg = reg_space();
    let fp = recovered_proto(&[(at(&reg, 0x38), int8())], int8());
    let (mut pieces, mut storage) = recovered_pieces(&fp, "sub_7200").expect("accepted");
    let cuts = vec![(0x38..0x40).map(|b| (reg.get_index(), b)).collect::<Vec<_>>()];
    let facts = crate::kuna_calleedeadarg::CalleeEntryDead::from_parts(
        reg.get_index(),
        Vec::new(),
        cuts,
        false,
    );
    assert_eq!(trim_unjustified_tail(&mut pieces, &mut storage, &facts), 0);
    assert_eq!(pieces.intypes.len(), 1);
}

/// The under-recovery rule: the callee reads the register its NEXT argument
/// would arrive in, so its recovered list is short and must not be stated.
/// This is what a variadic's register-save prologue looks like from outside.
#[test]
fn a_read_of_the_next_argument_register_is_under_recovery() {
    let reg = reg_space();
    let facts = crate::kuna_calleedeadarg::CalleeEntryDead::from_parts(
        reg.get_index(),
        vec![(reg.get_index(), 0x30, 8)],
        vec![Vec::new()],
        true,
    );
    assert!(slot_is_read(Some((at(&reg, 0x30), 8)), &facts));
    assert!(!slot_is_read(Some((at(&reg, 0x10), 8)), &facts));
    // A storage the model cannot name says nothing either way.
    assert!(!slot_is_read(None, &facts));
}

/// The register-file rule: a recovered list whose last parameter sits in the
/// last argument register the convention has is declined, because the next slot
/// is a stack offset the entry walk cannot speak about -- and the population on
/// that boundary is dominated by the register-save prologue.
#[test]
fn a_list_that_fills_the_argument_registers_is_declined() {
    let reg = reg_space();
    let stack = stack_space();
    // Six integer registers recovered, the seventh slot on the stack: saturated.
    assert!(ends_at_the_register_boundary(Some(&(at(&reg, 0x48), 8)), Some((at(&stack, 8), 8))));
    // Room left in the register file: the body can still be asked about it.
    assert!(!ends_at_the_register_boundary(Some(&(at(&reg, 0x10), 8)), Some((at(&reg, 0x18), 8))));
    // A convention that passes everything on the stack never trips this.
    assert!(!ends_at_the_register_boundary(Some(&(at(&stack, 4), 4)), Some((at(&stack, 8), 4))));
    // Nothing recovered, or a slot the model cannot name: no decision.
    assert!(!ends_at_the_register_boundary(None, Some((at(&reg, 0x18), 8))));
    assert!(!ends_at_the_register_boundary(Some(&(at(&reg, 0x48), 8)), None));
}

#[test]
fn decline_tokens_are_stable() {
    assert_eq!(Decline::Scc.as_str(), "scc");
    assert_eq!(Decline::Declared.as_str(), "declared");
    assert_eq!(Decline::Variadic.as_str(), "variadic");
    assert_eq!(Decline::DecompileError.as_str(), "decompile-error");
    assert_eq!(Decline::NonCanonicalStorage.as_str(), "non-canonical-storage");
    assert_eq!(Decline::StorageUnderivable.as_str(), "storage-underivable");
    assert_eq!(Decline::UnderRecovered.as_str(), "under-recovered");
    assert_eq!(Decline::RegisterFileFull.as_str(), "register-file-full");
}

// --- `types`: the storage-and-position agreement the vote rests on -----------

fn ptr_to(ptrto: Rc<Datatype>) -> Rc<Datatype> {
    let mut p = Datatype::new(8, type_metatype::TYPE_PTR);
    p.submeta = crate::dtype::sub_metatype::SUB_PTR;
    p.kind = crate::dtype::DatatypeKind::Pointer { ptrto, spaceid: None, truncate: None, wordsize: 1 };
    Rc::new(p)
}

fn stated(params: &[(Address, int4, Rc<Datatype>)]) -> RecoveredTypes {
    RecoveredTypes {
        inputs: params.to_vec(),
        arguments: Vec::new(),
        arity_sound: false,
        takes_nothing: false,
        takes_nothing_else: false,
        no_stack_argument: false,
        output: None,
        result: None,
        vararg_tail: Vec::new(),
        reads: Vec::new(),
        passes: Vec::new(), spilled: Vec::new(), live: None, used: Vec::new(), cut_short: false, returning_leaf: false,
        priors: Vec::new(),
        made: Vec::new(),
    }
}

#[test]
fn option_parses_the_four_values() {
    assert_eq!(OptionProtoOrder.apply("off").unwrap().0, ProtoOrderMode::Off);
    assert_eq!(OptionProtoOrder.apply("types").unwrap().0, ProtoOrderMode::Types);
    assert_eq!(OptionProtoOrder.apply("cycles").unwrap().0, ProtoOrderMode::Cycles);
    assert_eq!(OptionProtoOrder.apply("lock").unwrap().0, ProtoOrderMode::Lock);
    // `on` was the round-3 spelling of what is now `lock`; accepting it as an
    // alias for either value would silently change what an old command means.
    assert!(OptionProtoOrder.apply("on").is_err());
    assert!(OptionProtoOrder.apply("").is_err());
    assert!(!ProtoOrderMode::Off.is_on());
    assert!(ProtoOrderMode::Types.is_on() && ProtoOrderMode::Lock.is_on());
    assert!(ProtoOrderMode::Cycles.is_on());
}

#[test]
fn only_cycles_states_inside_a_cycle_and_it_never_locks() {
    for mode in [ProtoOrderMode::Off, ProtoOrderMode::Types, ProtoOrderMode::Cycles, ProtoOrderMode::Lock] {
        assert_eq!(ProtoOrderMode::from_u8(mode.as_u8()), mode);
        assert_eq!(OptionProtoOrder.apply(mode.as_str()).unwrap().0, mode);
    }
    assert!(ProtoOrderMode::Cycles.states_in_cycles());
    assert!(!ProtoOrderMode::Types.states_in_cycles() && !ProtoOrderMode::Lock.states_in_cycles());
    assert!(ProtoOrderMode::Cycles.states_types_only() && ProtoOrderMode::Types.states_types_only());
    assert!(!ProtoOrderMode::Lock.states_types_only());
}

#[test]
fn a_matching_slot_takes_the_callees_type() {
    let reg = reg_space();
    let ct = ptr_to(int8());
    let st = stated(&[(at(&reg, 0x38), 8, Rc::clone(&ct))]);
    let got = st.param_type_at(0, &at(&reg, 0x38), 8).expect("stated");
    assert_eq!(got.get_metatype(), type_metatype::TYPE_PTR);
}

#[test]
fn a_different_storage_states_nothing() {
    let reg = reg_space();
    let st = stated(&[(at(&reg, 0x38), 8, ptr_to(int8()))]);
    // Same position, a different register: the two recoveries are not talking
    // about the same argument.
    assert!(st.param_type_at(0, &at(&reg, 0x30), 8).is_none());
    // Same register, a different width.
    assert!(st.param_type_at(0, &at(&reg, 0x38), 4).is_none());
    // The right storage at the WRONG position: a caller whose own recovery
    // ordered its arguments differently is not told anything either.
    assert!(st.param_type_at(1, &at(&reg, 0x38), 8).is_none());
    // Past the recovered list entirely.
    assert!(st.param_type_at(3, &at(&reg, 0x38), 8).is_none());
}

#[test]
fn a_stack_slot_is_matched_like_a_register() {
    let stack = stack_space();
    let st = stated(&[(at(&stack, 8), 8, int8())]);
    assert!(st.param_type_at(0, &at(&stack, 8), 8).is_some());
    assert!(st.param_type_at(0, &at(&stack, 0x10), 8).is_none());
}

#[test]
fn a_recovered_void_return_is_never_stated() {
    // `recovered_pieces` drops a void return before anything is stated, so the
    // types table can never carry one: an output lock would DELETE the caller's
    // use of the return register.
    let reg = reg_space();
    let fp = recovered_proto(&[(at(&reg, 0x38), int8())], voidt());
    let (pieces, _) = recovered_pieces(&fp, "sub_1000").expect("accepted");
    assert!(pieces.outtype.is_none());
}

#[test]
fn a_vote_is_classed_as_pointer_integer_or_float() {
    assert!(class_of(&ptr_to(int8())) == Some(Class::Pointer));
    assert!(class_of(&int8()) == Some(Class::Integer));
    assert!(class_of(&Datatype::new(4, type_metatype::TYPE_FLOAT)) == Some(Class::Float));
    // An unknown or void type says nothing a call argument does not already
    // default to, so it is never offered as a vote.
    assert!(class_of(&Datatype::new(8, type_metatype::TYPE_UNKNOWN)).is_none());
    assert!(class_of(&voidt()).is_none());
}

#[test]
fn float_and_integer_evidence_come_from_the_ops_that_touch_the_value() {
    use kuna_num::opcodes::OpCode;
    assert!(produced_class(OpCode::CPUI_FLOAT_MULT) == Some(Class::Float));
    assert!(produced_class(OpCode::CPUI_FLOAT_TRUNC) == Some(Class::Integer));
    assert!(read_class(OpCode::CPUI_FLOAT_TRUNC) == Some(Class::Float));
    assert!(read_class(OpCode::CPUI_FLOAT_INT2FLOAT) == Some(Class::Integer));
    assert!(produced_class(OpCode::CPUI_INT_SREM) == Some(Class::Integer));
    // Addition is pointer arithmetic as often as it is integer arithmetic, and a
    // copy says nothing at all.
    assert!(read_class(OpCode::CPUI_INT_ADD).is_none());
    assert!(produced_class(OpCode::CPUI_COPY).is_none());
}

#[test]
fn integer_arithmetic_comparison_and_bit_extraction_are_neutral_to_a_pointer_but_not_to_a_float() {
    use kuna_num::opcodes::OpCode;
    for code in [
        OpCode::CPUI_INT_ADD,
        OpCode::CPUI_INT_SUB,
        OpCode::CPUI_INT_EQUAL,
        OpCode::CPUI_INT_NOTEQUAL,
        OpCode::CPUI_INT_LESS,
        OpCode::CPUI_INT_SLESS,
        OpCode::CPUI_INT_LESSEQUAL,
        OpCode::CPUI_INT_SLESSEQUAL,
        OpCode::CPUI_INT_CARRY,
        OpCode::CPUI_INT_SCARRY,
        OpCode::CPUI_INT_SBORROW,
        OpCode::CPUI_INT_ZEXT,
        OpCode::CPUI_INT_SEXT,
        OpCode::CPUI_SUBPIECE,
        OpCode::CPUI_PIECE,
    ] {
        assert!(read_class(code).is_none() && produced_class(code).is_none(), "{code:?}");
        assert!(integer_but_pointer_neutral(code), "{code:?}");
    }
    for code in [OpCode::CPUI_COPY, OpCode::CPUI_LOAD, OpCode::CPUI_FLOAT_ADD, OpCode::CPUI_INT_MULT] {
        assert!(!integer_but_pointer_neutral(code), "{code:?}");
    }
}

// --- pointer votes: what the caller does through the pointer -----------------

fn prim(size: int4, meta: type_metatype) -> Rc<Datatype> {
    Rc::new(Datatype::new_with_align(size, size, meta))
}

/// `struct M { int i; float f; double d; char s[4]; }`, 20 bytes.
fn struct_m() -> Rc<Datatype> {
    let mut chars = Datatype::new(4, type_metatype::TYPE_ARRAY);
    chars.kind = crate::dtype::DatatypeKind::Array { arrayof: prim(1, type_metatype::TYPE_INT), arraysize: 4 };
    let field = vec![
        crate::dtype::TypeField::new(0, 0, "i", prim(4, type_metatype::TYPE_INT)),
        crate::dtype::TypeField::new(1, 4, "f", prim(4, type_metatype::TYPE_FLOAT)),
        crate::dtype::TypeField::new(2, 8, "d", prim(8, type_metatype::TYPE_FLOAT)),
        crate::dtype::TypeField::new(3, 16, "s", Rc::new(chars)),
    ];
    let mut s = Datatype::new(20, type_metatype::TYPE_STRUCT);
    s.kind = crate::dtype::DatatypeKind::Struct { field, bitfield: Vec::new() };
    Rc::new(s)
}

#[test]
fn an_access_lands_on_one_member_or_is_split() {
    let m = struct_m();
    let meta = |r: Member| match r {
        Member::Exact(t) => Some((t.get_metatype(), t.get_size())),
        _ => None,
    };
    assert_eq!(meta(member_at(&m, 4, 4)), Some((type_metatype::TYPE_FLOAT, 4)));
    assert_eq!(meta(member_at(&m, 8, 8)), Some((type_metatype::TYPE_FLOAT, 8)));
    assert_eq!(meta(member_at(&m, 17, 1)), Some((type_metatype::TYPE_INT, 1)));
    // An 8-byte copy over `i` and `f`, the low half of `d`, and a word over the
    // byte array are what the split rules print piece by piece.
    assert!(matches!(member_at(&m, 0, 8), Member::Split));
    assert!(matches!(member_at(&m, 8, 4), Member::Split));
    assert!(matches!(member_at(&m, 16, 4), Member::Split));
    assert!(matches!(member_at(&prim(8, type_metatype::TYPE_FLOAT), 0, 4), Member::Split));
    let mut sparse = Datatype::new(24, type_metatype::TYPE_STRUCT);
    sparse.kind = crate::dtype::DatatypeKind::Struct {
        field: vec![
            crate::dtype::TypeField::new(0, 0, "a", prim(8, type_metatype::TYPE_INT)),
            crate::dtype::TypeField::new(1, 16, "c", prim(8, type_metatype::TYPE_INT)),
        ],
        bitfield: Vec::new(),
    };
    assert!(matches!(member_at(&Rc::new(sparse), 8, 4), Member::Gap));
}

#[test]
fn strides_combine_by_their_common_divisor() {
    assert_eq!(gcd(0, 16), 16);
    assert_eq!(gcd(24, 16), 8);
    assert_eq!(gcd(-8, 12), 4);
    assert_eq!(gcd(0, 0), 0);
}

#[test]
fn mutable_byte_cursors_refuse_wider_votes_without_retyping_word_views_or_copies() {
    use kuna_base::space::{addrspace_flags, ConstantSpace, UniqueSpace};
    use crate::context::{ArchContext, TypeOp};

    fn operation(fd: &mut Funcdata, code: OpCode, inputs: &[VarnodeId], off: u64, size: int4) -> Option<VarnodeId> {
        let ram = Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap());
        let op = fd.new_op(inputs.len() as int4, Address::new(Rc::clone(&ram), off));
        fd.op_set_opcode(op, TypeOp::new(code, 0, format!("{code:?}")));
        for (slot, &input) in inputs.iter().enumerate() {
            fd.op_set_input(op, input, slot as int4).unwrap();
        }
        let root = fd.bblocks_ref().root.unwrap();
        let block = if fd.bblocks_ref().block(root).get_size() == 0 {
            fd.bblocks_mut().new_block_basic(root)
        } else {
            fd.bblocks_ref().block(root).get_block(0)
        };
        fd.op_insert(op, block, None);
        (size != 0).then(|| fd.new_varnode_out(size, &Address::new(ram, off + 0x1000), op).unwrap())
    }
    #[derive(Clone, Copy, Debug)]
    enum Shape { Plain, Distributed, WrappedFactor, WrappedDisplacement, Negated, UnknownScale }
    fn indexed(fd: &mut Funcdata, iteration: VarnodeId, other: VarnodeId, stride: int4, form: OpCode, shape: Shape, off: u64) -> VarnodeId {
        let iteration = if form == OpCode::CPUI_MULTIEQUAL {
            operation(fd, OpCode::CPUI_MULTIEQUAL, &[iteration, other], off + 6, 8).unwrap()
        } else { iteration };
        let step = fd.new_constant(8, stride as u64);
        let step = if matches!(shape, Shape::WrappedFactor) {
            operation(fd, OpCode::CPUI_COPY, &[step], off, 8).unwrap()
        } else { step };
        let inputs = if form == OpCode::CPUI_INT_MULT { [step, iteration] } else { [iteration, step] };
        let mut index = operation(fd, OpCode::CPUI_INT_MULT, &inputs, off + 1, 8).unwrap();
        if matches!(shape, Shape::Distributed) {
            let second = operation(fd, OpCode::CPUI_INT_MULT, &[other, step], off + 2, 8).unwrap();
            index = operation(fd, OpCode::CPUI_INT_ADD, &[index, second], off + 3, 8).unwrap();
        }
        if matches!(shape, Shape::Negated) {
            index = operation(fd, OpCode::CPUI_INT_2COMP, &[index], off + 4, 8).unwrap();
        }
        if matches!(form, OpCode::CPUI_COPY | OpCode::CPUI_CAST) {
            index = operation(fd, form, &[index], off + 5, 8).unwrap();
        }
        index
    }

    for pointee in [prim(2, type_metatype::TYPE_UINT), prim(4, type_metatype::TYPE_UINT), ptr_to(int8())] {
        let width = pointee.get_size();
        for ((label, read, write, whole, stride, refuse), (form, inside, shape)) in [
            ("mutable bytes", true, true, None, 1, true),
            ("read-only byte view", true, false, None, 1, false),
            ("write-only byte copy", false, true, None, 1, false),
            ("whole element and mutable bytes", true, true, Some((0i64, 0, width)), 1, false),
            ("one byte per element", true, true, None, width, false),
            ("whole-element cursor", true, true, Some((0, width, width)), 1, false),
            ("word-sized byte cursor", true, true, Some((0, 1, width)), 1, true),
            ("misaligned word", true, true, Some((1, 0, width)), 1, true),
            ("negative misaligned word", true, true, Some((-1, 0, width)), 1, true),
            ("positive whole-element offset", true, true, Some((i64::from(width), 0, width)), 1, false),
            ("negative whole-element offset", true, true, Some((-i64::from(width), 0, width)), 1, false),
            ("two-element copy", true, true, Some((0, 2 * width, 2 * width)), 1, false),
            ("two-element fixed copy", true, true, Some((0, 0, 2 * width)), 1, false),
            ("two-element sliding copy", true, true, Some((0, width, 2 * width)), 1, false),
            ("misaligned two-element copy", true, true, Some((1, 2 * width, 2 * width)), 1, true),
            ("off-grid two-element copy", true, true, Some((0, 1, 2 * width)), 1, true),
            ("odd wider access", true, true, Some((0, 0, width + 1)), 1, true),
        ].into_iter().flat_map(|case| {
            [(OpCode::CPUI_INT_ADD, 0i64), (OpCode::CPUI_COPY, 0), (OpCode::CPUI_CAST, 0),
             (OpCode::CPUI_INT_MULT, 0), (OpCode::CPUI_INT_SUB, 0), (OpCode::CPUI_PTRSUB, 0),
             (OpCode::CPUI_INT_ADD, 1), (OpCode::CPUI_INT_SUB, 1), (OpCode::CPUI_PTRSUB, 1)]
                .into_iter().map(|(form, inside)| (form, inside, Shape::Plain))
                .chain([
                    (OpCode::CPUI_INT_ADD, 0, Shape::Distributed),
                    (OpCode::CPUI_INT_ADD, 1, Shape::Distributed),
                    (OpCode::CPUI_INT_MULT, 0, Shape::WrappedFactor),
                    (OpCode::CPUI_INT_ADD, 1, Shape::WrappedDisplacement),
                    (OpCode::CPUI_INT_ADD, 0, Shape::Negated),
                    (OpCode::CPUI_MULTIEQUAL, 0, Shape::Plain),
                    (OpCode::CPUI_PTRADD, 0, Shape::UnknownScale),
                ]).map(move |form| (case, form))
        }) {
            let mut manager = AddrSpaceManager::new();
            manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
            manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
            let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1));
            manager.insert_space(Rc::clone(&ram)).unwrap();
            let context = Rc::new(ArchContext::new(manager));
            let mut fd = Funcdata::new("cursor", "cursor", context, Address::new(Rc::clone(&ram), 0x1000), 0x1000_0000, 0x40).unwrap();
            let base = fd.new_varnode(8, &Address::new(Rc::clone(&ram), 0x10), None);
            let base = fd.set_input_varnode(base).unwrap();
            let index = fd.new_varnode(8, &Address::new(Rc::clone(&ram), 0x20), None);
            let iteration = fd.set_input_varnode(index).unwrap();
            let other = fd.new_varnode(8, &Address::new(ram, 0x28), None);
            let other = fd.set_input_varnode(other).unwrap();
            let mut index = indexed(&mut fd, iteration, other, stride, form, shape, 0x1020);
            if inside != 0 {
                let offset = if matches!(shape, Shape::WrappedDisplacement) {
                    let literal = fd.new_constant(4, inside as u64);
                    operation(&mut fd, OpCode::CPUI_INT_ZEXT, &[literal], 0x1030, 8).unwrap()
                } else { fd.new_constant(8, inside as u64) };
                index = operation(&mut fd, OpCode::CPUI_INT_ADD, &[index, offset], 0x1003, 8).unwrap();
            }
            let code = if matches!(form, OpCode::CPUI_INT_SUB | OpCode::CPUI_PTRSUB) { form } else { OpCode::CPUI_INT_ADD };
            let address = if matches!(shape, Shape::UnknownScale) {
                operation(&mut fd, OpCode::CPUI_PTRADD, &[base, index, other], 0x1004, 8).unwrap()
            } else {
                operation(&mut fd, code, &[base, index], 0x1004, 8).unwrap()
            };
            let space = fd.new_constant(8, 2);
            let mut value = fd.new_constant(1, 0x20);
            if read {
                value = operation(&mut fd, OpCode::CPUI_LOAD, &[space, address], 0x1008, 1).unwrap();
            }
            if write {
                operation(&mut fd, OpCode::CPUI_STORE, &[space, address, value], 0x100c, 0);
            }
            if let Some((offset, stride, whole_width)) = whole {
                let mut index = indexed(&mut fd, other, iteration, stride, form, shape, 0x1040);
                if inside != 0 {
                    let offset = if matches!(shape, Shape::WrappedDisplacement) {
                        let literal = fd.new_constant(4, inside as u64);
                        operation(&mut fd, OpCode::CPUI_INT_ZEXT, &[literal], 0x1050, 8).unwrap()
                    } else { fd.new_constant(8, inside as u64) };
                    index = operation(&mut fd, OpCode::CPUI_INT_ADD, &[index, offset], 0x1013, 8).unwrap();
                }
                let code = if matches!(form, OpCode::CPUI_INT_SUB | OpCode::CPUI_PTRSUB) { form } else { OpCode::CPUI_INT_ADD };
                let address = operation(&mut fd, code, &[base, index], 0x1014, 8).unwrap();
                let offset = if code == OpCode::CPUI_INT_SUB { offset + inside } else { offset - inside };
                let offset = fd.new_constant(8, offset as u64);
                let address = operation(&mut fd, OpCode::CPUI_INT_ADD, &[address, offset], 0x1018, 8).unwrap();
                operation(&mut fd, OpCode::CPUI_LOAD, &[space, address], 0x101c, whole_width);
            }
            let merged_word_step = form == OpCode::CPUI_MULTIEQUAL && whole.is_some_and(|(_, stride, _)| stride == 1);
            let refuse = refuse && !matches!(shape, Shape::UnknownScale) && !merged_word_step;
            let candidate = ptr_to(Rc::clone(&pointee));
            assert_eq!(input_refuses(&fd, base, &candidate), refuse, "{label}, element width {width}, index form {form:?}, inner offset {inside}, shape {shape:?}");
            assert_eq!(input_refuses_declared(&fd, base, &candidate), refuse, "declared vote: {label}, element width {width}, index form {form:?}, inner offset {inside}, shape {shape:?}");
        }
    }
    // The proposed element spans four bytes. A cursor through both halves
    // of it rules out that vote; stepping a full element does not.
    for (unit, stride, refuse) in [(1, 1, true), (2, 1, true), (2, 2, false), (4, 1, false)] {
        let mut manager = AddrSpaceManager::new();
        manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, unit, 2, addrspace_flags::hasphysical, 1, 1));
        manager.insert_space(Rc::clone(&ram)).unwrap();
        let context = Rc::new(ArchContext::new(manager));
        let mut fd = Funcdata::new("walk", "walk", context, Address::new(Rc::clone(&ram), 0x1000), 0x1000_0000, 0x40).unwrap();
        let base = fd.new_varnode(8, &Address::new(Rc::clone(&ram), 0x10), None);
        let base = fd.set_input_varnode(base).unwrap();
        let index = fd.new_varnode(8, &Address::new(ram, 0x20), None);
        let index = fd.set_input_varnode(index).unwrap();
        let step = fd.new_constant(8, stride);
        let index = operation(&mut fd, OpCode::CPUI_INT_MULT, &[index, step], 0x1000, 8).unwrap();
        let address = operation(&mut fd, OpCode::CPUI_INT_ADD, &[base, index], 0x1008, 8).unwrap();
        let space = fd.new_constant(8, 2);
        let value = operation(&mut fd, OpCode::CPUI_LOAD, &[space, address], 0x100c, unit as int4).unwrap();
        operation(&mut fd, OpCode::CPUI_STORE, &[space, address, value], 0x1010, 0);
        let pointee = prim(4, type_metatype::TYPE_UINT);
        assert_eq!(input_refuses(&fd, base, &ptr_to(pointee)), refuse, "unit {unit} step {stride}");
    }
    for (label, index_bytes, step, code, refuse) in [
        ("narrow offset wraps inside a record", 4, 12u64, OpCode::CPUI_INT_MULT, true),
        ("native record stride", 8, 12, OpCode::CPUI_INT_MULT, false),
        ("high-bit stride is not a record walk", 8, 1u64 << 63, OpCode::CPUI_INT_MULT, true),
        ("unmodeled aligned index keeps the word vote", 8, !3u64, OpCode::CPUI_INT_AND, false),
    ] {
        let mut manager = AddrSpaceManager::new();
        manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1));
        manager.insert_space(Rc::clone(&ram)).unwrap();
        let context = Rc::new(ArchContext::new(manager));
        let mut fd = Funcdata::new("records", "records", context, Address::new(Rc::clone(&ram), 0x1000), 0x1000_0000, 0x40).unwrap();
        let base = fd.new_varnode(8, &Address::new(Rc::clone(&ram), 0x10), None);
        let base = fd.set_input_varnode(base).unwrap();
        let index = fd.new_varnode(index_bytes, &Address::new(ram, 0x20), None);
        let index = fd.set_input_varnode(index).unwrap();
        let step = fd.new_constant(index_bytes, step);
        let index = operation(&mut fd, code, &[index, step], 0x1000, index_bytes).unwrap();
        let index = if index_bytes == 8 { index } else {
            operation(&mut fd, OpCode::CPUI_INT_ZEXT, &[index], 0x1004, 8).unwrap()
        };
        let address = operation(&mut fd, OpCode::CPUI_INT_ADD, &[base, index], 0x1008, 8).unwrap();
        let space = fd.new_constant(8, 2);
        let value = operation(&mut fd, OpCode::CPUI_LOAD, &[space, address], 0x100c, 1).unwrap();
        operation(&mut fd, OpCode::CPUI_STORE, &[space, address, value], 0x1010, 0);
        let pointee = if code == OpCode::CPUI_INT_AND { prim(4, type_metatype::TYPE_UINT) }
            else { Rc::new(Datatype::new(12, type_metatype::TYPE_STRUCT)) };
        assert_eq!(input_refuses(&fd, base, &ptr_to(pointee)), refuse, "{label}");
    }
}

#[test]
fn a_word_walk_over_a_merged_offset_keeps_the_vote_beside_a_byte_cursor() {
    use kuna_base::space::{addrspace_flags, ConstantSpace, UniqueSpace};
    use crate::context::{ArchContext, TypeOp};

    fn operation(fd: &mut Funcdata, code: OpCode, inputs: &[VarnodeId], off: u64, size: int4) -> Option<VarnodeId> {
        let ram = Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap());
        let op = fd.new_op(inputs.len() as int4, Address::new(Rc::clone(&ram), off));
        fd.op_set_opcode(op, TypeOp::new(code, 0, format!("{code:?}")));
        for (slot, &input) in inputs.iter().enumerate() {
            fd.op_set_input(op, input, slot as int4).unwrap();
        }
        let root = fd.bblocks_ref().root.unwrap();
        let block = if fd.bblocks_ref().block(root).get_size() == 0 {
            fd.bblocks_mut().new_block_basic(root)
        } else {
            fd.bblocks_ref().block(root).get_block(0)
        };
        fd.op_insert(op, block, None);
        (size != 0).then(|| fd.new_varnode_out(size, &Address::new(ram, off + 0x1000), op).unwrap())
    }

    for (label, merged, refuse) in [
        ("an offset stepped around a loop", true, false),
        ("an unconstrained word cursor", false, true),
    ] {
        let mut manager = AddrSpaceManager::new();
        manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1));
        manager.insert_space(Rc::clone(&ram)).unwrap();
        let context = Rc::new(ArchContext::new(manager));
        let mut fd = Funcdata::new("walk", "walk", context, Address::new(Rc::clone(&ram), 0x1000), 0x1000_0000, 0x40).unwrap();
        let input = |fd: &mut Funcdata, at: u64| {
            let v = fd.new_varnode(8, &Address::new(Rc::clone(&ram), at), None);
            fd.set_input_varnode(v).unwrap()
        };
        let base = input(&mut fd, 0x10);
        let byte = input(&mut fd, 0x20);
        let start = input(&mut fd, 0x28);
        let space = fd.new_constant(8, 2);
        let offset = if merged {
            let offset = operation(&mut fd, OpCode::CPUI_MULTIEQUAL, &[start, start], 0x1000, 8).unwrap();
            let step = fd.new_constant(8, 8);
            let next = operation(&mut fd, OpCode::CPUI_INT_ADD, &[offset, step], 0x1004, 8).unwrap();
            let phi = fd.vbank().get(offset).unwrap().get_def().unwrap();
            fd.op_set_input(phi, next, 1).unwrap();
            offset
        } else {
            start
        };
        let word = operation(&mut fd, OpCode::CPUI_INT_ADD, &[base, offset], 0x1008, 8).unwrap();
        let value = operation(&mut fd, OpCode::CPUI_LOAD, &[space, word], 0x100c, 8).unwrap();
        operation(&mut fd, OpCode::CPUI_STORE, &[space, word, value], 0x1010, 0);
        let address = operation(&mut fd, OpCode::CPUI_INT_ADD, &[base, byte], 0x1014, 8).unwrap();
        let value = operation(&mut fd, OpCode::CPUI_LOAD, &[space, address], 0x1018, 1).unwrap();
        operation(&mut fd, OpCode::CPUI_STORE, &[space, address, value], 0x101c, 0);
        assert_eq!(input_refuses(&fd, base, &ptr_to(prim(4, type_metatype::TYPE_UINT))), refuse, "{label}");
    }
}

fn named_struct(name: &str) -> Rc<Datatype> {
    let mut t = Datatype::new(0x28, type_metatype::TYPE_STRUCT);
    t.name = name.to_string();
    Rc::new(t)
}

/// The convergence sweep forgets a statement that names a superseded structure
/// at any pointer depth, and nothing else: `struct_1` does not answer for
/// `struct_10`.
#[test]
fn a_statement_naming_a_superseded_structure_is_recognised_through_pointers() {
    let stale = vec!["struct_1".to_string()];
    assert!(names_type(&ptr_to(named_struct("struct_1")), &stale));
    assert!(names_type(&ptr_to(ptr_to(named_struct("struct_1"))), &stale));
    assert!(!names_type(&ptr_to(named_struct("struct_10")), &stale));
    assert!(!names_type(&int8(), &stale));
    assert!(!names_type(&ptr_to(named_struct("struct_1")), &[]));
}

#[test]
fn overflowing_pointee_access_is_not_a_one_object_access() {
    use kuna_base::space::{addrspace_flags, ConstantSpace, UniqueSpace};
    use crate::context::{ArchContext, TypeOp};

    fn operation(fd: &mut Funcdata, code: OpCode, inputs: &[VarnodeId], off: u64, size: int4) -> VarnodeId {
        let ram = Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap());
        let op = fd.new_op(inputs.len() as int4, Address::new(Rc::clone(&ram), off));
        fd.op_set_opcode(op, TypeOp::new(code, 0, format!("{code:?}")));
        fd.op_set_all_input(op, inputs).unwrap();
        let root = fd.bblocks_ref().root.unwrap();
        let block = if fd.bblocks_ref().block(root).get_size() == 0 {
            fd.bblocks_mut().new_block_basic(root)
        } else {
            fd.bblocks_ref().block(root).get_block(0)
        };
        fd.op_insert(op, block, None);
        fd.new_varnode_out(size, &Address::new(ram, off + 0x1000), op).unwrap()
    }

    for (offset, size, outside) in [
        (0, 8, false), (4, 4, false), (7, 1, false), (7, 8, true),
        (-4, 8, true), (0, 16, true), (i64::MAX, 8, true),
    ] {
        let mut manager = AddrSpaceManager::new();
        manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1));
        manager.insert_space(Rc::clone(&ram)).unwrap();
        let context = Rc::new(ArchContext::new(manager));
        let mut fd = Funcdata::new("bounds", "bounds", context, Address::new(Rc::clone(&ram), 0x1000), 0x1000_0000, 0x40).unwrap();
        let base = fd.new_varnode(8, &Address::new(ram, 0x10), None);
        let base = fd.set_input_varnode(base).unwrap();
        let offset_node = fd.new_constant(8, offset as u64);
        let address = operation(&mut fd, OpCode::CPUI_INT_ADD, &[base, offset_node], 0x1004, 8);
        let space = fd.new_constant(8, 2);
        operation(&mut fd, OpCode::CPUI_LOAD, &[space, address], 0x1008, size);
        let record = ptr_to(Rc::new(Datatype::new(8, type_metatype::TYPE_STRUCT)));
        assert_eq!(input_refuses(&fd, base, &record), outside, "record, offset={offset}");
        assert_eq!(reaches_past_the_pointee(&fd, base, &ptr_to(int8())), outside, "single pointee, offset={offset}");
    }
}

/// [`addresses_a_frame_object`] as it was first written: the reference the
/// cheaper walk is held to.
fn frame_walk_old(data: &Funcdata, vn: VarnodeId) -> bool {
    use kuna_num::opcodes::OpCode;
    let mut work = vec![vn];
    let mut seen: Vec<VarnodeId> = Vec::new();
    while let Some(v) = work.pop() {
        if seen.contains(&v) || seen.len() >= 32 {
            continue;
        }
        seen.push(v);
        let Some(node) = data.vbank().get(v) else { continue };
        if node.is_spacebase() && !node.is_constant() {
            return true;
        }
        let Some(o) = node.get_def().and_then(|d| data.obank().get(d)) else { continue };
        let inputs: &[int4] = match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_PTRSUB | OpCode::CPUI_PTRADD
            | OpCode::CPUI_INT_SUB => &[0],
            OpCode::CPUI_INT_ADD => &[0, 1],
            OpCode::CPUI_MULTIEQUAL => &[0, 1, 2, 3],
            _ => &[],
        };
        work.extend(inputs.iter().filter_map(|&i| o.get_in(i)));
    }
    false
}

/// [`value_family`] as it was first written: the reference the cheaper walk is
/// held to.
fn family_walk_old(data: &Funcdata, vn: VarnodeId) -> Vec<VarnodeId> {
    use kuna_num::opcodes::OpCode;
    let joins = |o: &crate::op::PcodeOp| {
        matches!(
            o.code(),
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT
        )
    };
    let mut family = vec![vn];
    let mut seen: crate::kuna_fasthash::FxHashSet<VarnodeId> = crate::kuna_fasthash::FxHashSet::from_iter([vn]);
    let mut at = 0;
    while at < family.len() && family.len() < 128 {
        let Some(node) = data.vbank().get(family[at]) else { break };
        at += 1;
        let mut next: Vec<VarnodeId> = Vec::new();
        if let Some(o) = node.get_def().and_then(|d| data.obank().get(d)).filter(|o| joins(o)) {
            let n = if o.code() == OpCode::CPUI_INDIRECT { 1 } else { o.num_input() };
            next.extend((0..n).filter_map(|i| o.get_in(i)));
        }
        for r in node.descend_iter() {
            if let Some(out) = data.obank().get(r).filter(|o| joins(o)).and_then(|o| o.get_out()) {
                next.push(out);
            }
        }
        for v in next {
            if data.vbank().get(v).is_none_or(|n| n.is_constant()) || !seen.insert(v) {
                continue;
            }
            family.push(v);
        }
    }
    family
}

/// A random function body for [`value_walks_agree_with_the_reference_walks`]:
/// inputs (some of them stack pointers), constants, and ops whose inputs are
/// drawn from every varnode, so loops and self-references are common.
fn random_body(next: &mut impl FnMut(u64) -> u64, ops: u64) -> (Funcdata, Vec<VarnodeId>) {
    use kuna_base::space::{addrspace_flags, ConstantSpace, UniqueSpace};
    use kuna_num::opcodes::OpCode;
    use crate::context::{ArchContext, TypeOp};
    let mut manager = AddrSpaceManager::new();
    manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1));
    manager.insert_space(Rc::clone(&ram)).unwrap();
    let context = Rc::new(ArchContext::new(manager));
    let mut fd = Funcdata::new("walks", "walks", context, Address::new(Rc::clone(&ram), 0x1000), 0x1000_0000, 0x40).unwrap();
    let root = fd.bblocks_ref().root.unwrap();
    let block = fd.bblocks_mut().new_block_basic(root);
    let mut pool = Vec::new();
    for i in 0..2 + next(6) {
        let v = fd.new_varnode(8, &Address::new(Rc::clone(&ram), 0x10 + 8 * i), None);
        let v = fd.set_input_varnode(v).unwrap();
        if next(4) == 0 {
            fd.vbank_mut().get_mut(v).unwrap().set_spacebase();
        }
        pool.push(v);
    }
    for _ in 0..next(4) {
        let c = fd.new_constant(8, next(64));
        pool.push(c);
    }
    let codes = [
        OpCode::CPUI_COPY, OpCode::CPUI_CAST, OpCode::CPUI_MULTIEQUAL, OpCode::CPUI_MULTIEQUAL, OpCode::CPUI_INDIRECT,
        OpCode::CPUI_INT_ADD, OpCode::CPUI_INT_SUB, OpCode::CPUI_PTRSUB, OpCode::CPUI_PTRADD, OpCode::CPUI_LOAD,
        OpCode::CPUI_INT_MULT,
    ];
    let mut made = Vec::new();
    for k in 0..ops {
        let code = codes[next(codes.len() as u64) as usize];
        let inputs = match code {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => 1,
            OpCode::CPUI_MULTIEQUAL => 2 + next(5) as int4,
            OpCode::CPUI_PTRADD => 3,
            _ => 2,
        };
        let op = fd.new_op(inputs, Address::new(Rc::clone(&ram), 0x1000 + 4 * k));
        fd.op_set_opcode(op, TypeOp::new(code, 0, format!("{code:?}")));
        fd.op_insert(op, block, None);
        let out = fd.new_varnode_out(8, &Address::new(Rc::clone(&ram), 0x10_0000 + 8 * k), op).unwrap();
        if next(16) == 0 {
            fd.vbank_mut().get_mut(out).unwrap().set_spacebase();
        }
        pool.push(out);
        made.push((op, inputs));
    }
    for (op, inputs) in made {
        for slot in 0..inputs {
            let v = pool[next(pool.len() as u64) as usize];
            fd.op_set_input(op, v, slot).unwrap();
        }
    }
    (fd, pool)
}

/// Does a stack pointer reach `vn` over the edges [`addresses_a_frame_object`]
/// follows, with no limit on the walk?
fn reaches_a_frame_object(data: &Funcdata, vn: VarnodeId) -> bool {
    use kuna_num::opcodes::OpCode;
    let mut work = vec![vn];
    let mut seen = std::collections::HashSet::new();
    while let Some(v) = work.pop() {
        if !seen.insert(v) {
            continue;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        if node.is_spacebase() && !node.is_constant() {
            return true;
        }
        let Some(o) = node.get_def().and_then(|d| data.obank().get(d)) else { continue };
        let inputs: &[int4] = match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_PTRSUB | OpCode::CPUI_PTRADD
            | OpCode::CPUI_INT_SUB => &[0],
            OpCode::CPUI_INT_ADD => &[0, 1],
            OpCode::CPUI_MULTIEQUAL => &[0, 1, 2, 3],
            _ => &[],
        };
        work.extend(inputs.iter().filter_map(|&i| o.get_in(i)));
    }
    false
}

#[test]
fn value_walks_agree_with_the_reference_walks() {
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n.max(1)
    };
    let (mut framed, mut cut_short, mut full_families, mut memo_hits) = (0, 0, 0, 0);
    for round in 0..240u64 {
        let ops = 4 + next(if round % 3 == 0 { 400 } else { 48 });
        let (mut fd, pool) = random_body(&mut next, ops);
        for &v in &pool {
            let frame = addresses_a_frame_object(&fd, v);
            assert_eq!(frame, frame_walk_old(&fd, v), "frame walk, round {round}, {v:?}");
            framed += frame as u32;
            cut_short += (!frame && reaches_a_frame_object(&fd, v)) as u32;
            let family = value_family(&fd, v);
            assert_eq!(family, family_walk_old(&fd, v), "value family, round {round}, {v:?}");
            full_families += (family.len() >= 128) as u32;
        }
        let (other, other_pool) = random_body(&mut next, 24);
        let pass = crate::kuna_votememo::begin(&fd);
        for _ in 0..2 {
            for &v in &pool {
                assert_eq!(addresses_a_frame_object(&fd, v), frame_walk_old(&fd, v), "memo frame, round {round}");
                assert_eq!(value_family(&fd, v), family_walk_old(&fd, v), "memo family, round {round}");
            }
            for &v in &other_pool {
                assert_eq!(value_family(&other, v), family_walk_old(&other, v), "other function, round {round}");
            }
        }
        memo_hits += pool.len() as u32;
        drop(pass);
        let (Some(&first), Some(&last)) = (pool.first(), pool.last()) else { continue };
        let Some(def) = fd.vbank().get(last).and_then(|n| n.get_def()) else { continue };
        fd.op_set_input(def, first, 0).unwrap();
        for &v in &pool {
            assert_eq!(value_family(&fd, v), family_walk_old(&fd, v), "after the pass, round {round}");
            assert_eq!(addresses_a_frame_object(&fd, v), frame_walk_old(&fd, v), "after the pass, round {round}");
        }
    }
    assert!(framed > 100 && cut_short > 10 && full_families > 10 && memo_hits > 1000, "{framed} {cut_short} {full_families} {memo_hits}");
}

/// Each table of statements holds what the decompile the run keeps stated, or
/// nothing: a park that declines takes an earlier decompile's statement off
/// ([`declined`]), and a redo the run discards is undone by putting back every
/// statement [`Statements::of`] read before it ([`Statements::restore`]).
mod kept_statement {
    use super::*;

    use kuna_base::error::{KunaError, KunaResult};
    use kuna_base::space::{addrspace_flags, ConstantSpace, UniqueSpace};
    use kuna_sleigh::globalcontext::ContextInternal;
    use kuna_sleigh::loadimage::LoadImage;
    use kuna_sleigh::sleigh::Sleigh;

    use crate::context::ArchContext;
    use crate::kuna_callrettype::StatedReturn;
    use crate::kuna_gottailcall::Callee;
    use crate::kuna_narrowret::NarrowReturn;
    use crate::kuna_voidret::Returns;

    struct NoImage;
    impl LoadImage for NoImage {
        fn get_file_name(&self) -> &str {
            "none"
        }
        fn load_fill(&mut self, _ptr: &mut [u8], _addr: &Address) -> KunaResult<()> {
            Err(KunaError::data_unavail("none"))
        }
        fn get_arch_type(&self) -> Vec<u8> {
            Vec::new()
        }
        fn adjust_vma(&mut self, _adjust: i64) {}
    }

    /// A program with nothing declared, and `passthrough` off so a park states
    /// the recovered types alone.
    fn program() -> Architecture {
        let mut arch = Architecture::new("test:LE:32", Sleigh::new(Box::new(NoImage), Box::new(ContextInternal::new())));
        arch.pass_through = false;
        arch
    }

    /// A function at 0x1000, and the key its statements are filed under.
    fn function() -> (Funcdata, Address, (int4, uintb)) {
        let mut manager = AddrSpaceManager::new();
        manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1));
        manager.insert_space(ram.clone()).unwrap();
        let entry = Address::new(ram, 0x1000);
        let fd = Funcdata::new("f", "f", Rc::new(ArchContext::new(manager)), entry.clone(), 0x10000000, 0x40).unwrap();
        let key = stated_key(&entry).unwrap();
        (fd, entry, key)
    }

    /// `int f(int)`, `int f(int, int)`: what a decompile that states recovers.
    fn takes(n: usize) -> FuncProto {
        let reg = reg_space();
        let params: Vec<(Address, Rc<Datatype>)> = (0..n).map(|i| (at(&reg, 0x38 - 8 * i as uintb), int8())).collect();
        recovered_proto(&params, int8())
    }

    const HELD: crate::kuna_voidret::Held =
        crate::kuna_voidret::Held { pointer: true, float: false, arithmetic: false, signed: false };

    fn park(arch: &mut Architecture, fd: &Funcdata, entry: &Address, proto: &FuncProto, mode: ProtoOrderMode) -> Result<Recovered, Decline> {
        park_recovered(arch, entry, "f", fd, proto, mode)
    }

    /// What a decompile writes under its own key beside its park, as
    /// `kuna-console`'s park step and the run's recorders do after
    /// [`park_recovered`]: its return (`callrettype`), its narrow return
    /// (`narrowret`), whether it returns and where, each parameter's class, a float
    /// return's bits and sources, a zero-extended word, and what it holds and hands
    /// on of a callee's return (`voidret`), its element pointers (`elemptr`),
    /// whether a tail call to it loses nothing (`gottailcall`), and what a round
    /// reads of its body (`structflow`, `callbacktype`, `calleereginputs`). `set`
    /// picks one of two different sets.
    fn record_the_rest(arch: &mut Architecture, k: (int4, uintb), set: bool) {
        let eax = at(&reg_space(), 0);
        let other = (k.0, k.1 + 0x100);
        if set {
            crate::kuna_callrettype::restore(arch, k, Some(Rc::new(StatedReturn { addr: eax.clone(), size: 8, ct: int8(), made: false })));
            crate::kuna_narrowret::restore(arch, k, Some(Rc::new(NarrowReturn { addr: eax.clone(), size: 1, ct: None })));
            crate::kuna_voidret::restore(arch, k, Some(Returns::Float), Some((eax.clone(), 8)));
            arch.kuna_voidret.params.insert(k, vec![Some(false), Some(true)]);
            arch.kuna_voidret.float_bits.insert(k);
            arch.kuna_voidret.own_float.insert(k);
            arch.kuna_voidret.float_sources.insert(k, [other].into_iter().collect());
            arch.kuna_voidret.words.insert(k, (eax.clone(), 4, true));
            arch.kuna_voidret.handed.insert(k, [other].into_iter().collect());
            arch.kuna_voidret.held.insert((k, other), HELD);
            crate::kuna_elemptr::restore(arch, k, Some(Rc::new(crate::kuna_elemptr::Stated { params: vec![(eax.clone(), 8)], ret: true })));
            arch.kuna_gottailcall.callable.insert(k, Callee { stated: true, returns: true });
            arch.kuna_structflow.summaries.insert(k, crate::kuna_structflow::Summary::default());
            arch.kuna_callbacktype.by_caller.insert(k, crate::kuna_callbacktype::CallerFacts::default());
            arch.kuna_custom_reg_reads.insert(k.1, 1);
        } else {
            crate::kuna_callrettype::restore(arch, k, None);
            crate::kuna_narrowret::restore(arch, k, None);
            crate::kuna_voidret::restore(arch, k, Some(Returns::Void), None);
            arch.kuna_voidret.params.insert(k, vec![Some(false)]);
            arch.kuna_voidret.float_bits.remove(&k);
            arch.kuna_voidret.own_float.remove(&k);
            arch.kuna_voidret.float_sources.remove(&k);
            arch.kuna_voidret.words.remove(&k);
            arch.kuna_voidret.handed.remove(&k);
            arch.kuna_voidret.held.remove(&(k, other));
            crate::kuna_elemptr::restore(arch, k, None);
            arch.kuna_gottailcall.callable.insert(k, Callee { stated: false, returns: false });
            arch.kuna_structflow.summaries.remove(&k);
            arch.kuna_callbacktype.by_caller.remove(&k);
            arch.kuna_custom_reg_reads.remove(&k.1);
        }
    }

    /// After a put-back the function's return is due to be settled again and
    /// no forced decompile displaces it (`kuna_voidret::restore`).
    fn settles_again(arch: &Architecture, k: (int4, uintb)) -> bool {
        arch.kuna_voidret.unsettled.contains(&k) && !arch.kuna_voidret.displacing.contains(&k)
    }

    fn same<T: ?Sized>(a: &Option<Rc<T>>, b: &Option<Rc<T>>) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    /// Does every table hold what `expected` read: the same statements, not equal
    /// copies, and rows that print alike?
    fn holds(arch: &Architecture, entry: &Address, expected: &Statements) -> bool {
        let now = Statements::of(arch, entry);
        let print = |s: &Statements| {
            format!("{:?} {:?} {:?} {:?} {:?} {:?}", s.voidret, s.elemptr, s.callable, s.flows, s.callbacks, s.custom_reads)
        };
        now.key == expected.key
            && same(&now.parked, &expected.parked)
            && same(&now.returned, &expected.returned)
            && same(&now.narrow, &expected.narrow)
            && print(&now) == print(expected)
    }

    /// A superseded structure takes the type off a stated parameter, never the
    /// parameter: a caller decompiled again before its callee (mujs
    /// `jsV_tointeger`, in one cycle with `jsV_tonumber`) still passes it.
    #[test]
    fn a_superseded_structure_leaves_the_stated_registers() {
        let (mut arch, (_, _, k)) = (program(), function());
        let f = arch.types_impl();
        f.set_default_alignment_map();
        f.set_core_type("undefined", 1, type_metatype::TYPE_UNKNOWN, false).unwrap();
        f.set_core_type("undefined8", 8, type_metatype::TYPE_UNKNOWN, false).unwrap();
        f.set_core_type("char", 1, type_metatype::TYPE_INT, true).unwrap();
        f.set_core_type("int8", 8, type_metatype::TYPE_INT, false).unwrap();
        f.set_core_type("code", 1, type_metatype::TYPE_CODE, false).unwrap();
        f.cache_core_types().unwrap();
        let reg = reg_space();
        let list = [(at(&reg, 0x38), 8, ptr_to(named_struct("struct_1"))), (at(&reg, 0x30), 8, int8())];
        let mut held = stated(&list);
        held.output = Some((at(&reg, 0), 8, ptr_to(named_struct("struct_1"))));
        let output = held.output.clone();
        arch.kuna_protoorder_types.insert(k, Rc::new(held));
        let named = NamedParams { params: list.to_vec(), named_general: Some(2), named_vector: None, stack_named: false, output };
        arch.kuna_protoorder_variadic.insert(k, Rc::new(named));
        forget_statements_naming(&mut arch, &["struct_1".to_string()]);
        let now = statement(&arch, k).expect("the statement stands");
        let storage: Vec<_> = now.inputs.iter().map(|(a, n, _)| (a.get_offset(), *n)).collect();
        assert_eq!(storage, vec![(0x38, 8), (0x30, 8)]);
        assert_eq!(now.inputs[0].2.get_metatype(), type_metatype::TYPE_UNKNOWN);
        assert_eq!(now.inputs[1].2.get_metatype(), type_metatype::TYPE_INT);
        assert!(now.output.is_none(), "the return names the superseded structure");
        let named = &arch.kuna_protoorder_variadic[&k];
        assert_eq!(named.params[0].2.get_metatype(), type_metatype::TYPE_UNKNOWN);
        assert_eq!((named.params.len(), named.output.is_none()), (2, true));
    }

    #[test]
    fn a_decompile_that_recovers_nothing_takes_the_earlier_statement_off() {
        let (mut arch, (fd, entry, k)) = (program(), function());
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("int f(int) is stated");
        assert!(statement(&arch, k).is_some());
        // `void f(void)`: declined while the pieces are read.
        let why = park(&mut arch, &fd, &entry, &recovered_proto(&[], voidt()), ProtoOrderMode::Types).err();
        assert_eq!(why, Some(Decline::VoidVoid));
        assert!(statement(&arch, k).is_none(), "an earlier decompile's int f(int) outlived a void f(void) redo");
    }

    #[test]
    fn a_decompile_whose_statement_says_nothing_takes_the_earlier_statement_off() {
        let (mut arch, (fd, entry, k)) = (program(), function());
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Cycles).expect("int f(int) is stated");
        // No parameter, and a return nothing states (`passthrough` off):
        // declined when the statement is made.
        let why = park(&mut arch, &fd, &entry, &recovered_proto(&[], int8()), ProtoOrderMode::Cycles).err();
        assert_eq!(why, Some(Decline::VoidVoid));
        assert!(statement(&arch, k).is_none());
    }

    #[test]
    fn a_variadic_redo_takes_the_earlier_statement_off() {
        let (mut arch, (fd, entry, k)) = (program(), function());
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("int f(int) is stated");
        let mut variadic = takes(1);
        variadic.set_dotdotdot(true);
        assert_eq!(park(&mut arch, &fd, &entry, &variadic, ProtoOrderMode::Types).err(), Some(Decline::Variadic));
        assert!(statement(&arch, k).is_none());
    }

    #[test]
    fn lock_takes_nothing_off_the_table() {
        let (mut arch, (fd, entry, k)) = (program(), function());
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("int f(int) is stated");
        let kept = statement(&arch, k);
        let why = park(&mut arch, &fd, &entry, &recovered_proto(&[], voidt()), ProtoOrderMode::Lock).err();
        assert_eq!(why, Some(Decline::VoidVoid));
        assert!(same(&statement(&arch, k), &kept));
    }

    /// `calleevote` and the caller-argument round drop a redo that moved the arity.
    #[test]
    fn a_redo_dropped_for_its_arity_leaves_every_table_of_the_kept_decompile() {
        let (mut arch, (fd, entry, k)) = (program(), function());
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("the kept decompile states int f(int)");
        record_the_rest(&mut arch, k, true);
        let (before, expected) = (Statements::of(&arch, &entry), Statements::of(&arch, &entry));
        // The redo states int f(int, int) and writes the other set, and the run drops it.
        park(&mut arch, &fd, &entry, &takes(2), ProtoOrderMode::Types).expect("the redo states int f(int, int)");
        record_the_rest(&mut arch, k, false);
        assert_eq!(statement(&arch, k).map(|s| s.inputs.len()), Some(2));
        assert!(!holds(&arch, &entry, &expected));
        before.restore(&mut arch);
        assert!(holds(&arch, &entry, &expected), "a table the dropped redo wrote outlived it");
        assert_eq!(statement(&arch, k).map(|s| s.inputs.len()), Some(1));
    }

    /// `voidret` hands every later caller its callee's parameter classes and float-bits return
    /// (`kuna_voidret::seed`): a redo dropped for its arity leaves the kept decompile's.
    #[test]
    fn a_redo_dropped_for_its_arity_leaves_the_kept_parameter_classes() {
        let (mut arch, (fd, entry, k)) = (program(), function());
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("the kept decompile states int f(int)");
        arch.kuna_voidret.params.insert(k, vec![Some(false)]);
        let before = Statements::of(&arch, &entry);
        park(&mut arch, &fd, &entry, &takes(2), ProtoOrderMode::Types).expect("the redo states int f(int, int)");
        arch.kuna_voidret.params.insert(k, vec![Some(false), Some(true)]);
        arch.kuna_voidret.float_bits.insert(k);
        before.restore(&mut arch);
        assert_eq!(statement(&arch, k).map(|s| s.inputs.len()), Some(1));
        assert_eq!(arch.kuna_voidret.params.get(&k), Some(&vec![Some(false)]), "the dropped redo's parameter classes outlived it");
        assert!(!arch.kuna_voidret.float_bits.contains(&k), "the dropped redo's float-bits return outlived it");
    }

    /// The element-global convergence, the `structsynth` sweep and the vote
    /// round drop a redo that moved the narrow return, the arity kept.
    #[test]
    fn a_redo_dropped_for_its_narrow_return_leaves_every_table_of_the_kept_decompile() {
        let (mut arch, (fd, entry, k)) = (program(), function());
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("the kept decompile states int f(int)");
        record_the_rest(&mut arch, k, false);
        let (before, expected) = (Statements::of(&arch, &entry), Statements::of(&arch, &entry));
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("the redo states int f(int) again");
        record_the_rest(&mut arch, k, true);
        assert!(crate::kuna_narrowret::statement(&arch, k).is_some() && before.narrow().is_none(), "the redo moved the narrow return");
        before.restore(&mut arch);
        assert!(holds(&arch, &entry, &expected), "a table of the redo dropped for its narrow return outlived it");
        assert!(crate::kuna_narrowret::statement(&arch, k).is_none());
    }

    /// A round drops a redo whose C failed after the redo parked: the render ran
    /// past its budget or panicked, after every table was written.
    #[test]
    fn a_redo_whose_c_failed_after_it_parked_leaves_every_table_of_the_kept_decompile() {
        let (mut arch, (fd, entry, k)) = (program(), function());
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("the kept decompile states int f(int)");
        record_the_rest(&mut arch, k, false);
        let (before, expected) = (Statements::of(&arch, &entry), Statements::of(&arch, &entry));
        // The same arity, stated anew, with the other set beside it; then its C fails.
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("the redo states int f(int) again");
        record_the_rest(&mut arch, k, true);
        assert!(!same(&statement(&arch, k), &expected.parked), "the redo parked a statement of its own");
        before.restore(&mut arch);
        assert!(holds(&arch, &entry, &expected), "a table of the failed redo outlived it");
    }

    /// A redo whose park declined took the statement off; dropping the redo puts
    /// the kept decompile's back, with every other table.
    #[test]
    fn a_redo_dropped_after_its_park_declined_leaves_every_table_of_the_kept_decompile() {
        let (mut arch, (fd, entry, k)) = (program(), function());
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("the kept decompile states int f(int)");
        record_the_rest(&mut arch, k, true);
        let (before, expected) = (Statements::of(&arch, &entry), Statements::of(&arch, &entry));
        assert!(park(&mut arch, &fd, &entry, &recovered_proto(&[], voidt()), ProtoOrderMode::Types).is_err());
        record_the_rest(&mut arch, k, false);
        assert!(statement(&arch, k).is_none());
        before.restore(&mut arch);
        assert!(holds(&arch, &entry, &expected));
    }

    /// The round that settles returns marks a function displacing before it
    /// forces a decompile of it (`kuna_voidret::due`); dropping that decompile
    /// ends the displacing and leaves the return to be settled again.
    #[test]
    fn a_dropped_redo_of_a_function_that_stated_nothing_leaves_nothing() {
        let (mut arch, (fd, entry, k)) = (program(), function());
        arch.kuna_voidret.displacing.insert(k);
        let (before, expected) = (Statements::of(&arch, &entry), Statements::of(&arch, &entry));
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("the redo states int f(int)");
        record_the_rest(&mut arch, k, true);
        assert!(!holds(&arch, &entry, &expected));
        before.restore(&mut arch);
        assert!(holds(&arch, &entry, &expected), "a table the dropped redo wrote outlived it");
        assert!(statement(&arch, k).is_none() && !arch.kuna_voidret.params.contains_key(&k));
        assert!(settles_again(&arch, k));
    }

    /// The `usercall` round restores a body after other decompiles ran: the
    /// function's own rows go back, and what the later decompiles wrote stays.
    #[test]
    fn a_body_restored_after_other_decompiles_takes_back_its_own_rows() {
        let (mut arch, (fd, entry, k)) = (program(), function());
        let other = (k.0, k.1 + 0x100);
        park(&mut arch, &fd, &entry, &takes(1), ProtoOrderMode::Types).expect("the kept decompile states int f(int)");
        record_the_rest(&mut arch, k, true);
        let before = Statements::of(&arch, &entry);
        park(&mut arch, &fd, &entry, &takes(2), ProtoOrderMode::Types).expect("the redo states int f(int, int)");
        record_the_rest(&mut arch, k, false);
        // A later decompile of another function.
        arch.kuna_voidret.params.insert(other, vec![Some(true)]);
        before.restore(&mut arch);
        assert_eq!(statement(&arch, k).map(|s| s.inputs.len()), Some(1));
        assert!(same(&crate::kuna_callrettype::statement(&arch, k), &before.returned));
        assert!(same(&crate::kuna_narrowret::statement(&arch, k), &before.narrow));
        assert_eq!(arch.kuna_voidret.params.get(&k), Some(&vec![Some(false), Some(true)]));
        assert!(arch.kuna_voidret.float_bits.contains(&k) && arch.kuna_voidret.own_float.contains(&k));
        assert_eq!(arch.kuna_gottailcall.callable.get(&k), Some(&Callee { stated: true, returns: true }));
        assert_eq!(arch.kuna_voidret.params.get(&other), Some(&vec![Some(true)]), "a later decompile's row was undone");
    }
}
