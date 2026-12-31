//! Tests for the Rust two-register return classification.
//!
//! These pin the classifier on hand-built shapes: what counts as a
//! discriminant, that the concatenation is still found after the rule pool
//! reshapes it, and that the gate fails closed. The end-to-end witness -- a
//! rustc `Result<u32,u32>` producer and the `match` that consumes it -- lives in
//! `tests/stages/kuna-rustabi.xml` and
//! `kuna-console/tests/verify_rustabi_pair.rs`.

use super::*;

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, JoinSpace, UniqueSpace,
};
use kuna_base::types::int4;

use crate::context::{ArchContext, TypeOp};

/// A fixture with a `join` space, so the return-recovery concatenation storage
/// can be built, and `rustabi` forced on (`Always`, since a hand-built fixture
/// has no loader verdict to detect).
fn build_fd(mode: RustAbiMode) -> Funcdata {
    build_fd_lang(mode, true)
}

/// As [`build_fd`], with the loader's source-language verdict spelled out.
fn build_fd_lang(mode: RustAbiMode, is_rust: bool) -> Funcdata {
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
    m.insert_space(Rc::new(JoinSpace::new(3, false))).unwrap();
    let mut ctx = ArchContext::new(m);
    ctx.rust_abi = mode.as_u8();
    ctx.source_lang = if is_rust {
        crate::kuna_sourcelang::SourceLang::Rust
    } else {
        crate::kuna_sourcelang::SourceLang::Unknown
    };
    let glb = Rc::new(ctx);
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let addr = Address::new(ram, 0x1000);
    Funcdata::new("func", "func", glb, addr, 0x1000_0000, 0x40).unwrap()
}

fn space(fd: &Funcdata, name: &str) -> Rc<AddrSpace> {
    Rc::clone(fd.get_arch().manage().get_space_by_name(name).unwrap())
}

/// An unwritten Varnode at a ram address.
fn unwritten(fd: &mut Funcdata, off: u64, sz: int4) -> VarnodeId {
    let r = space(fd, "ram");
    fd.new_varnode(sz, &Address::new(r, off), None)
}

/// Build `out = <opc>(inputs...)`, placing `out` in `out_space` at `out_off`.
fn mk_def(
    fd: &mut Funcdata,
    opc: OpCode,
    inputs: &[VarnodeId],
    out_space: &str,
    out_off: u64,
    out_size: int4,
) -> VarnodeId {
    let r = space(fd, "ram");
    let o = space(fd, out_space);
    let op = fd.new_op(inputs.len() as int4, Address::new(r, 0x2000 + out_off));
    fd.obank_mut().change_opcode(op, TypeOp::new(opc, 0, format!("{opc:?}")));
    for (i, &vn) in inputs.iter().enumerate() {
        let _ = fd.op_set_input(op, vn, i as int4);
    }
    fd.new_varnode_out(out_size, &Address::new(o, out_off), op).expect("varnode out")
}

// -- the option parse ------------------------------------------------------

#[test]
fn the_three_modes_parse_and_round_trip() {
    for (tok, want) in [
        ("off", RustAbiMode::Off),
        ("auto", RustAbiMode::Auto),
        ("always", RustAbiMode::Always),
    ] {
        let (mode, msg) = parse_rust_abi_mode(tok).expect("token parses");
        assert_eq!(mode, want, "`{tok}` parses to {want:?}");
        assert!(msg.contains(tok), "the confirmation names the mode: {msg}");
        assert_eq!(mode.as_str(), tok);
        assert_eq!(RustAbiMode::from_u8(mode.as_u8()), mode, "wire encoding round-trips");
    }
    assert!(parse_rust_abi_mode("pair").is_err(), "an unknown token is a parse error");
}

/// `on` is accepted as a spelling of `auto` so the habitual `option X on` works.
#[test]
fn on_is_a_spelling_of_auto() {
    assert_eq!(parse_rust_abi_mode("on").expect("parses").0, RustAbiMode::Auto);
}

// -- the discriminant shape ------------------------------------------------

#[test]
fn a_small_constant_is_discriminant_shaped() {
    let mut fd = build_fd(RustAbiMode::Always);
    let k = fd.new_constant(8, 1);
    assert!(is_discriminant_shaped(&fd, k), "a variant tag is a small constant");
}

#[test]
fn a_wide_constant_is_not_discriminant_shaped() {
    let mut fd = build_fd(RustAbiMode::Always);
    let k = fd.new_constant(8, 0x1234_5678);
    assert!(
        !is_discriminant_shaped(&fd, k),
        "a value too wide to be a tag is payload, not a discriminant",
    );
}

/// The branchless rustc shape: `xor %eax,%eax; setb %al` leaves a Varnode whose
/// known non-zero bits are a single bit, with no constant anywhere.
#[test]
fn a_one_bit_nonzero_mask_is_discriminant_shaped() {
    let mut fd = build_fd(RustAbiMode::Always);
    let a = unwritten(&mut fd, 0x3000, 8);
    let b = unwritten(&mut fd, 0x3100, 8);
    let flag = mk_def(&mut fd, OpCode::CPUI_INT_LESS, &[a, b], "ram", 0x10, 1);
    let wide = mk_def(&mut fd, OpCode::CPUI_INT_ZEXT, &[flag], "ram", 0x20, 8);
    fd.vbank_mut().get_mut(wide).expect("wide").set_nz_mask(1);
    assert!(
        is_discriminant_shaped(&fd, wide),
        "a zero-extended flag is exactly how rustc materializes a two-variant tag",
    );
}

#[test]
fn a_wide_nonzero_mask_is_not_discriminant_shaped() {
    let mut fd = build_fd(RustAbiMode::Always);
    let a = unwritten(&mut fd, 0x3000, 8);
    let payload = mk_def(&mut fd, OpCode::CPUI_INT_ADD, &[a, a], "ram", 0x30, 8);
    fd.vbank_mut().get_mut(payload).expect("payload").set_nz_mask(0xffff_ffff);
    assert!(!is_discriminant_shaped(&fd, payload), "a 32-bit value is a payload");
}

// -- the pair classification ----------------------------------------------

#[test]
fn a_small_low_half_classifies_as_a_scalar_pair() {
    let mut fd = build_fd(RustAbiMode::Always);
    let tag = fd.new_constant(8, 1);
    let a = unwritten(&mut fd, 0x3000, 8);
    let payload = mk_def(&mut fd, OpCode::CPUI_INT_ADD, &[a, a], "ram", 0x40, 8);
    fd.vbank_mut().get_mut(payload).expect("payload").set_nz_mask(0xffff_ffff);
    assert_eq!(classify_return_pair(&fd, payload, tag), ReturnRepr::ScalarPair);
}

/// A narrow low half is not enough: the payload register has to hold something
/// the function put there. An untouched register is exactly the leftover shape
/// the uncomputed-half repair exists to drop.
#[test]
fn a_leftover_payload_half_is_not_a_scalar_pair() {
    let mut fd = build_fd(RustAbiMode::Always);
    let tag = fd.new_constant(8, 1);
    let untouched = unwritten(&mut fd, 0x3200, 8);
    assert_eq!(
        classify_return_pair(&fd, untouched, tag),
        ReturnRepr::Scalar,
        "a register the function never wrote is not a payload",
    );
}

#[test]
fn two_wide_halves_are_not_a_scalar_pair() {
    let mut fd = build_fd(RustAbiMode::Always);
    let a = unwritten(&mut fd, 0x3000, 8);
    let lo = mk_def(&mut fd, OpCode::CPUI_INT_ADD, &[a, a], "ram", 0x50, 8);
    let hi = mk_def(&mut fd, OpCode::CPUI_INT_MULT, &[a, a], "ram", 0x60, 8);
    for v in [lo, hi] {
        fd.vbank_mut().get_mut(v).expect("half").set_nz_mask(0xffff_ffff);
    }
    assert_eq!(
        classify_return_pair(&fd, hi, lo),
        ReturnRepr::Scalar,
        "a genuine two-word struct return keeps today's answer",
    );
}

// -- finding the concatenation --------------------------------------------

/// The shape `buildReturnOutput` leaves behind.
#[test]
fn a_bare_piece_in_join_space_holds_the_pair() {
    let mut fd = build_fd(RustAbiMode::Always);
    let tag = fd.new_constant(8, 1);
    let a = unwritten(&mut fd, 0x3000, 8);
    let payload = mk_def(&mut fd, OpCode::CPUI_INT_ADD, &[a, a], "ram", 0x70, 8);
    fd.vbank_mut().get_mut(payload).expect("payload").set_nz_mask(0xffff_ffff);
    let whole = mk_def(&mut fd, OpCode::CPUI_PIECE, &[payload, tag], "join", 0x0, 16);
    assert!(holds_scalar_pair(&fd, whole));
}

/// `RuleConcatZext` rewrites `PIECE(ZEXT(V), W)` as `ZEXT(PIECE(V, W))` the
/// moment the payload register is written 32-bit, which is the common rustc
/// case. The pair is still there, one reshaping deep.
#[test]
fn the_pair_is_found_through_the_pools_zero_extension() {
    let mut fd = build_fd(RustAbiMode::Always);
    let tag = fd.new_constant(8, 1);
    let a = unwritten(&mut fd, 0x3000, 4);
    let payload = mk_def(&mut fd, OpCode::CPUI_INT_ADD, &[a, a], "ram", 0x80, 4);
    fd.vbank_mut().get_mut(payload).expect("payload").set_nz_mask(0xffff_ffff);
    let narrow = mk_def(&mut fd, OpCode::CPUI_PIECE, &[payload, tag], "unique", 0x100, 12);
    let whole = mk_def(&mut fd, OpCode::CPUI_INT_ZEXT, &[narrow], "join", 0x0, 16);
    assert!(
        holds_scalar_pair(&fd, whole),
        "matching only a bare PIECE would miss the overwhelmingly common shape",
    );
}

/// Storage is half the signature: a concatenation that is not the recovered
/// return storage is somebody else's op.
#[test]
fn a_concatenation_outside_join_space_is_not_the_recovered_return() {
    let mut fd = build_fd(RustAbiMode::Always);
    let tag = fd.new_constant(8, 1);
    let a = unwritten(&mut fd, 0x3000, 8);
    let payload = mk_def(&mut fd, OpCode::CPUI_INT_ADD, &[a, a], "ram", 0x90, 8);
    fd.vbank_mut().get_mut(payload).expect("payload").set_nz_mask(0xffff_ffff);
    let whole = mk_def(&mut fd, OpCode::CPUI_PIECE, &[payload, tag], "unique", 0x200, 16);
    assert!(!holds_scalar_pair(&fd, whole));
}

// -- the gate --------------------------------------------------------------

#[test]
fn the_gate_fails_closed_when_the_option_is_off() {
    let mut fd = build_fd(RustAbiMode::Off);
    let tag = fd.new_constant(8, 1);
    let a = unwritten(&mut fd, 0x3000, 8);
    let payload = mk_def(&mut fd, OpCode::CPUI_INT_ADD, &[a, a], "ram", 0xa0, 8);
    fd.vbank_mut().get_mut(payload).expect("payload").set_nz_mask(0xffff_ffff);
    let whole = mk_def(&mut fd, OpCode::CPUI_PIECE, &[payload, tag], "join", 0x0, 16);
    assert!(!holds_scalar_pair(&fd, whole), "`off` must be byte-identical to the pre-fix engine");
    assert!(!live(&fd));
}

/// `auto` asks the loader's verdict; a non-Rust image can never reach the rules.
#[test]
fn auto_is_inert_when_the_image_is_not_rust() {
    assert!(live(&build_fd_lang(RustAbiMode::Auto, true)), "a rustc image reaches the rules");
    assert!(
        !live(&build_fd_lang(RustAbiMode::Auto, false)),
        "`auto` on a non-Rust image is exactly `off`",
    );
    assert!(
        live(&build_fd_lang(RustAbiMode::Always, false)),
        "`always` drops the language test",
    );
}

/// A model-less fixture cannot claim any storage is parameter storage, so the
/// sret veto is inert -- the fail-closed direction.
#[test]
fn without_a_prototype_model_nothing_is_an_incoming_pointer() {
    let mut fd = build_fd(RustAbiMode::Always);
    let vn = unwritten(&mut fd, 0x3000, 8);
    assert!(!traces_to_incoming_pointer(&fd, vn, 0));
}

// =========================================================================
// The consumer seam
// =========================================================================

/// A fixture whose manager carries a register lookup, so
/// `construct_join_address` can build the pair storage the CALL output needs.
fn build_call_fd(mode: RustAbiMode) -> Funcdata {
    build_call_fd_gates(mode, true)
}

/// `build_call_fd` with the language fact spelled out.
fn build_call_fd_gates(mode: RustAbiMode, is_rust: bool) -> Funcdata {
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
    m.insert_space(Rc::new(JoinSpace::new(3, false))).unwrap();
    m.set_register_lookup(Rc::new(NamelessRegisters));
    let mut ctx = ArchContext::new(m);
    ctx.rust_abi = mode.as_u8();
    ctx.source_lang = if is_rust {
        crate::kuna_sourcelang::SourceLang::Rust
    } else {
        crate::kuna_sourcelang::SourceLang::Unknown
    };
    let glb = Rc::new(ctx);
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let addr = Address::new(ram, 0x1000);
    Funcdata::new("caller", "caller", glb, addr, 0x1000_0000, 0x40).unwrap()
}

/// A [`kuna_base::space::RegisterLookup`] that knows no register names, which is
/// what forces `construct_join_address` down the formal-JoinRecord path (no
/// parent register covers the two halves).
struct NamelessRegisters;

impl kuna_base::space::RegisterLookup for NamelessRegisters {
    fn get_register(&self, _nm: &str) -> kuna_base::error::KunaResult<kuna_base::space::VarnodeStorage> {
        Err(kuna_base::error::KunaError::lowlevel("no registers"))
    }
    fn get_register_name(&self, _b: &Rc<AddrSpace>, _o: u64, _s: i32) -> String {
        String::new()
    }
    fn get_exact_register_name(&self, _b: &Rc<AddrSpace>, _o: u64, _s: i32) -> String {
        String::new()
    }
}

/// A CALL in a basic block, plus the two register INDIRECT creations the
/// output trials would be — `lo` at `ram:0x00` and `hi` at `ram:0x40`, each read
/// once so the payload half has a descendant. Returns `(callop, lo, hi)`.
fn build_call_with_pair(fd: &mut Funcdata, hi_read: bool) -> (OpId, VarnodeId, VarnodeId) {
    let ram = space(fd, "ram");
    let root = fd.bblocks_root_pub();
    let bl = fd.bblocks_mut().new_block_basic(root);
    fd.bblocks_mut().set_start_block(root, bl);

    let call = fd.new_op(1, Address::new(Rc::clone(&ram), 0x1010));
    fd.obank_mut()
        .change_opcode(call, TypeOp::new(OpCode::CPUI_CALL, 0, "CPUI_CALL".to_string()));
    let target = fd.new_code_ref(&Address::new(Rc::clone(&ram), 0x2000));
    let _ = fd.op_set_input(call, target, 0);

    let mk_half = |fd: &mut Funcdata, off: u64| -> VarnodeId {
        let ind = fd.new_op(2, Address::new(Rc::clone(&ram), 0x1010));
        fd.obank_mut()
            .change_opcode(ind, TypeOp::new(OpCode::CPUI_INDIRECT, 0, "CPUI_INDIRECT".to_string()));
        let c0 = fd.new_constant(8, 0);
        let c1 = fd.new_constant(8, 0);
        let _ = fd.op_set_input(ind, c0, 0);
        let _ = fd.op_set_input(ind, c1, 1);
        let out = fd
            .new_varnode_out(8, &Address::new(Rc::clone(&ram), off), ind)
            .expect("half varnode");
        fd.op_insert(ind, bl, None);
        fd.mark_indirect_creation(ind, false).expect("indirect creation");
        out
    };
    let lo = mk_half(fd, 0x00);
    let hi = mk_half(fd, 0x40);
    fd.op_insert(call, bl, None);

    // A read of each half after the call, so both are live values.
    for (half, off) in [(Some(lo), 0x100u64), (if hi_read { Some(hi) } else { None }, 0x108)] {
        let Some(h) = half else { continue };
        let use_op = fd.new_op(1, Address::new(Rc::clone(&ram), 0x1020 + off));
        fd.obank_mut()
            .change_opcode(use_op, TypeOp::new(OpCode::CPUI_COPY, 0, "CPUI_COPY".to_string()));
        let _ = fd.op_set_input(use_op, h, 0);
        let _ = fd.new_varnode_out(8, &Address::new(Rc::clone(&ram), 0x200 + off), use_op);
        fd.op_insert(use_op, bl, None);
    }
    (call, lo, hi)
}

/// A summary that proves the callee wrote nothing at all.
fn proves_nothing_written() -> CalleeReturnWrites {
    CalleeReturnWrites { writes: Vec::new(), store_spaces: Vec::new(), complete: true, instructions: 2, call_facts: Vec::new(), return_targets: Vec::new(), through_mode_switch: false, reads_nonreturn_memory: false, reads_offstack_memory: false, writes_stack_outside_return: false, stopped_short: false }
}

/// A summary the probe could not complete: it proves nothing.
fn proves_nothing() -> CalleeReturnWrites {
    CalleeReturnWrites { writes: Vec::new(), store_spaces: Vec::new(), complete: false, instructions: 2, call_facts: Vec::new(), return_targets: Vec::new(), through_mode_switch: false, reads_nonreturn_memory: false, reads_offstack_memory: false, writes_stack_outside_return: false, stopped_short: false }
}

fn callee_entry(fd: &Funcdata) -> Address {
    Address::new(space(fd, "ram"), 0x2000)
}

#[test]
fn the_call_seam_builds_the_pair_the_model_asked_for() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let (call, lo, hi) = build_call_with_pair(&mut fd, true);
    let entry = callee_entry(&fd);
    assert_eq!(
        classify_call_output_pair(&fd, None, &[lo, hi], Some(&entry)),
        CallPairRepr::ScalarPair,
        "an unprobed callee leaves the model rule and the caller's reads standing",
    );
    assert!(build_call_output_pair(call, &mut fd, None, &[lo, hi], Some(&entry), (0, 1)));

    let out = fd.obank().get(call).and_then(|o| o.get_out()).expect("the CALL gained an output");
    let outvn = fd.vbank().get(out).expect("output varnode");
    assert!(outvn.get_addr().is_join(), "the pair lands in join space");
    assert_eq!(outvn.get_size(), 16, "both registers are covered");
    for half in [lo, hi] {
        let def = fd.vbank().get(half).and_then(|v| v.get_def()).expect("half still defined");
        assert_eq!(
            fd.obank().get(def).expect("def").code(),
            OpCode::CPUI_SUBPIECE,
            "each half is now a SUBPIECE of the whole, not an INDIRECT creation",
        );
    }
}

/// A big-endian ABI (r3:r4, v0:v1, o0:o1) returns the high word in the FIRST
/// register, and the output rule says so by consuming the most significant
/// piece first. The pair must then join the first register as the high half:
/// its SUBPIECE reads the whole at the second register's width, and the join
/// record lists it as the most significant piece.
#[test]
fn a_most_significant_first_pair_joins_the_first_register_high() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let (call, first, second) = build_call_with_pair(&mut fd, true);
    let entry = callee_entry(&fd);
    assert!(build_call_output_pair(call, &mut fd, None, &[first, second], Some(&entry), (1, 0)));

    let out = fd.obank().get(call).and_then(|o| o.get_out()).expect("the CALL gained an output");
    let join = fd.vbank().get(out).expect("output varnode").get_addr().clone();
    let rec = fd.get_arch().manage.find_join(join.get_offset()).expect("a join record");
    let first_addr = fd.vbank().get(first).expect("first").get_addr().clone();
    assert_eq!(rec.get_piece(0).offset, first_addr.get_offset(), "the first register is the high piece");
    let subpiece_offset = |half: VarnodeId| -> u64 {
        let def = fd.vbank().get(half).and_then(|v| v.get_def()).expect("half defined");
        let c = fd.obank().get(def).and_then(|o| o.get_in(1)).expect("offset input");
        fd.vbank().get(c).expect("constant").get_offset()
    };
    assert_eq!(subpiece_offset(first), 8, "the first register holds the high eight bytes");
    assert_eq!(subpiece_offset(second), 0, "the second register holds the low eight bytes");
}

/// The refutation this seam exists to answer. `one_scalar_callee` is
/// `movq %rdi,%rax; addq $7,%rax; ret` -- it provably never writes the second
/// return register -- and its caller reads that register twice anyway. Nothing
/// on the caller's side distinguishes that from a real `ScalarPair` consumer,
/// so the veto has to come from the callee.
#[test]
fn a_callee_proven_not_to_write_the_payload_is_not_paired() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let (call, lo, hi) = build_call_with_pair(&mut fd, true);
    let entry = callee_entry(&fd);
    fd.kuna_set_callee_ret_writes(&entry, Rc::new(proves_nothing_written()));
    assert_eq!(
        classify_call_output_pair(&fd, None, &[lo, hi], Some(&entry)),
        CallPairRepr::CalleeScalar,
    );
    assert!(
        !build_call_output_pair(call, &mut fd, None, &[lo, hi], Some(&entry), (0, 1)),
        "the callee refutes the pair",
    );
    assert!(fd.obank().get(call).and_then(|o| o.get_out()).is_none(), "the CALL is untouched");
    for half in [lo, hi] {
        let def = fd.vbank().get(half).and_then(|v| v.get_def()).expect("half still defined");
        assert!(
            fd.obank().get(def).expect("def").is_indirect_creation(),
            "the INDIRECT creations survive exactly as they did with the option off",
        );
    }
}

/// A callee that writes the first register and leaves the second alone returns the first
/// by itself. One that writes neither, or whose body is not known, returns nothing here.
#[test]
fn a_callee_that_leaves_the_second_register_alone_returns_the_first() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let (_, lo, hi) = build_call_with_pair(&mut fd, true);
    let entry = callee_entry(&fd);
    let first = fd.vbank().get(lo).expect("first").get_addr().clone();
    let write = (first.get_space().unwrap().get_index(), first.get_offset(), 8);
    for (summary, alone) in [
        (CalleeReturnWrites { writes: vec![write], ..proves_nothing_written() }, true),
        (proves_nothing_written(), false),
        (proves_nothing(), false),
    ] {
        fd.kuna_set_callee_ret_writes(&entry, Rc::new(summary));
        assert_eq!(returns_first_alone(&fd, None, &[lo, hi], &entry), alone);
    }
}

/// The veto is one-sided: a probe that could not finish proves nothing, and the
/// seam must not read "no recorded write" as "never written".
#[test]
fn an_incomplete_probe_vetoes_nothing() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let (call, lo, hi) = build_call_with_pair(&mut fd, true);
    let entry = callee_entry(&fd);
    fd.kuna_set_callee_ret_writes(&entry, Rc::new(proves_nothing()));
    assert_eq!(
        classify_call_output_pair(&fd, None, &[lo, hi], Some(&entry)),
        CallPairRepr::ScalarPair,
    );
    assert!(build_call_output_pair(call, &mut fd, None, &[lo, hi], Some(&entry), (0, 1)));
}

/// A summary that records the payload register as written is a real `ScalarPair`
/// producer -- the rustc `prod` shape -- and must still pair.
#[test]
fn a_callee_that_writes_the_payload_still_pairs() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let (call, lo, hi) = build_call_with_pair(&mut fd, true);
    let entry = callee_entry(&fd);
    let ram_index = space(&fd, "ram").get_index();
    let written = CalleeReturnWrites { writes: vec![(ram_index, 0x40, 8)], store_spaces: Vec::new(), complete: true, instructions: 2, call_facts: Vec::new(), return_targets: Vec::new(), through_mode_switch: false, reads_nonreturn_memory: false, reads_offstack_memory: false, writes_stack_outside_return: false, stopped_short: false };
    assert!(!written.proves_untouched(&Address::new(space(&fd, "ram"), 0x40), 8));
    fd.kuna_set_callee_ret_writes(&entry, Rc::new(written));
    assert_eq!(
        classify_call_output_pair(&fd, None, &[lo, hi], Some(&entry)),
        CallPairRepr::ScalarPair,
    );
    assert!(build_call_output_pair(call, &mut fd, None, &[lo, hi], Some(&entry), (0, 1)));
}

/// A write that only *overlaps* the payload half still refutes "untouched".
#[test]
fn a_partial_write_of_the_payload_register_counts() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let ram = space(&fd, "ram");
    let w = CalleeReturnWrites { writes: vec![(ram.get_index(), 0x40, 4)], store_spaces: Vec::new(), complete: true, instructions: 2, call_facts: Vec::new(), return_targets: Vec::new(), through_mode_switch: false, reads_nonreturn_memory: false, reads_offstack_memory: false, writes_stack_outside_return: false, stopped_short: false };
    assert!(
        !w.proves_untouched(&Address::new(Rc::clone(&ram), 0x40), 8),
        "`lea 0x7(%rdi),%edx` writes four bytes of an eight-byte half",
    );
    assert!(
        w.proves_untouched(&Address::new(ram, 0x80), 8),
        "a register the walk never wrote is still proven untouched",
    );
    let _ = &mut fd;
}

/// `callretpair` opens the same arm with the language test dropped, which is how
/// a `gcc`-built image reaches it: `rustabi` is off and `source_is_rust` is
/// irrelevant.
#[test]
fn the_call_seam_builds_the_pair_on_callretpair_alone() {
    let mut fd = build_call_fd_gates(RustAbiMode::Off, false);
    let (call, lo, hi) = build_call_with_pair(&mut fd, true);
    let entry = callee_entry(&fd);
    assert!(build_call_output_pair(call, &mut fd, None, &[lo, hi], Some(&entry), (0, 1)));
    let out = fd.obank().get(call).and_then(|o| o.get_out()).expect("the CALL gained an output");
    assert!(fd.vbank().get(out).expect("output varnode").get_addr().is_join());
}

/// The callee veto is the same one, so `callretpair` refuses the pair exactly
/// where `rustabi` does.
#[test]
fn callretpair_honours_the_callee_veto() {
    let mut fd = build_call_fd_gates(RustAbiMode::Off, false);
    let (call, lo, hi) = build_call_with_pair(&mut fd, true);
    let entry = callee_entry(&fd);
    fd.kuna_set_callee_ret_writes(&entry, Rc::new(proves_nothing_written()));
    assert!(!build_call_output_pair(call, &mut fd, None, &[lo, hi], Some(&entry), (0, 1)));
    assert!(fd.obank().get(call).and_then(|o| o.get_out()).is_none());
}

#[test]
fn a_payload_half_nothing_reads_is_not_paired() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let (call, lo, hi) = build_call_with_pair(&mut fd, false);
    let entry = callee_entry(&fd);
    assert_eq!(classify_call_output_pair(&fd, None, &[lo, hi], Some(&entry)), CallPairRepr::Scalar);
    assert!(!build_call_output_pair(call, &mut fd, None, &[lo, hi], Some(&entry), (0, 1)));
}

#[test]
fn overlapping_halves_are_not_two_halves_of_one_value() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let (call, lo, _hi) = build_call_with_pair(&mut fd, true);
    let entry = callee_entry(&fd);
    assert_eq!(classify_call_output_pair(&fd, None, &[lo, lo], Some(&entry)), CallPairRepr::Scalar);
    assert!(!build_call_output_pair(call, &mut fd, None, &[lo, lo], Some(&entry), (0, 1)));
}

#[test]
fn a_single_trial_is_not_a_pair() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let (call, lo, _hi) = build_call_with_pair(&mut fd, true);
    let entry = callee_entry(&fd);
    assert_eq!(classify_call_output_pair(&fd, None, &[lo], Some(&entry)), CallPairRepr::Scalar);
    assert!(!build_call_output_pair(call, &mut fd, None, &[lo], Some(&entry), (0, 1)));
}

/// A half that is not a register INDIRECT creation is somebody else's Varnode.
#[test]
fn a_half_that_is_not_an_indirect_creation_is_not_a_pair() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let (call, lo, _hi) = build_call_with_pair(&mut fd, true);
    let plain = unwritten(&mut fd, 0x4000, 8);
    let entry = callee_entry(&fd);
    assert_eq!(classify_call_output_pair(&fd, None, &[lo, plain], Some(&entry)), CallPairRepr::Scalar);
    assert!(!build_call_output_pair(call, &mut fd, None, &[lo, plain], Some(&entry), (0, 1)));
}

/// With no resolved callee there is nothing to probe, so the seam falls back on
/// the model rule and the caller's reads -- and says so.
#[test]
fn an_unresolved_callee_leaves_the_model_rule_standing() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let (_call, lo, hi) = build_call_with_pair(&mut fd, true);
    assert_eq!(classify_call_output_pair(&fd, None, &[lo, hi], None), CallPairRepr::ScalarPair);
}

/// A STORE's address is a runtime value, so a body that stores into a space
/// proves nothing about any location in it.
#[test]
fn a_store_into_the_space_defeats_the_proof() {
    let mut fd = build_call_fd(RustAbiMode::Always);
    let ram = space(&fd, "ram");
    let w = CalleeReturnWrites {
        writes: Vec::new(),
        store_spaces: vec![ram.get_index()],
        complete: true,
        call_facts: Vec::new(),
        instructions: 2,
        return_targets: Vec::new(),
        through_mode_switch: false,
        reads_nonreturn_memory: false,
        reads_offstack_memory: false,
        writes_stack_outside_return: false,
        stopped_short: false,
    };
    assert!(!w.proves_untouched(&Address::new(Rc::clone(&ram), 0x40), 8));
    let _ = &mut fd;
}

#[test]
fn write_probe_only_stops_at_unconditional_known_terminal_calls() {
    use kuna_sleigh::translate::PcodeEmit;
    use kuna_num::pcoderaw::VarnodeData;
    let fd = build_fd(RustAbiMode::Always);
    let at = Address::new(space(&fd, "ram"), 0x1000);
    let target = VarnodeData { space: Some(space(&fd, "ram")), offset: 0x2000, size: 8 };
    let branch = VarnodeData { space: Some(space(&fd, "const")), offset: 2, size: 8 };
    for (known, conditional) in [(true, false), (false, false), (true, true)] {
        let mut emit = ProbeEmit::default();
        if conditional {
            emit.dump(&at, OpCode::CPUI_CBRANCH, None, &[branch.clone()]);
        }
        emit.dump(&at, OpCode::CPUI_CALL, None, &[target.clone()]);
        let facts = emit.resolve_calls(&|_| known);
        assert_eq!(facts, vec![(Address::new(space(&fd, "ram"), 0x2000), known)]);
        assert_eq!(emit.ends_flow, known && !conditional);
        assert_eq!(emit.unresolved, conditional);
        assert_eq!(emit.returning_calls.is_empty(), known || conditional, "a returning call is read past or stops the walk");
    }
    let mut relative = ProbeEmit::default();
    relative.dump(&at, OpCode::CPUI_CALL, None, &[branch]);
    assert!(relative.unresolved);
    assert!(relative.resolve_calls(&|_| true).is_empty());
}

/// A conditional exit lifts as a branch over the jump or the return. The walk goes on with
/// the next instruction, unless a later op of the same instruction ends the path anyway.
#[test]
fn write_probe_goes_on_where_an_exit_can_be_skipped() {
    use kuna_num::pcoderaw::VarnodeData;
    use kuna_sleigh::translate::PcodeEmit;
    let fd = build_fd(RustAbiMode::Always);
    let at = Address::new(space(&fd, "ram"), 0x1000);
    let target = VarnodeData { space: Some(space(&fd, "ram")), offset: 0x2000, size: 8 };
    let over = |ops: u64| VarnodeData { space: Some(space(&fd, "const")), offset: ops, size: 4 };
    for exit in [OpCode::CPUI_BRANCH, OpCode::CPUI_RETURN] {
        let mut skipped = ProbeEmit::default();
        skipped.dump(&at, OpCode::CPUI_CBRANCH, None, &[over(2)]);
        skipped.dump(&at, exit, None, &[target.clone()]);
        assert!(!skipped.ends_flow, "{exit:?}");
        skipped.dump(&at, exit, None, &[target.clone()]);
        assert!(skipped.ends_flow, "{exit:?}");

        let mut reached = ProbeEmit::default();
        reached.dump(&at, OpCode::CPUI_CBRANCH, None, &[over(1)]);
        reached.dump(&at, exit, None, &[target.clone()]);
        assert!(reached.ends_flow, "{exit:?}");

        let mut backward = ProbeEmit::default();
        backward.dump(&at, OpCode::CPUI_COPY, None, &[target.clone()]);
        backward.dump(&at, OpCode::CPUI_CBRANCH, None, &[over(0xffff_ffff)]);
        backward.dump(&at, exit, None, &[target.clone()]);
        assert!(backward.ends_flow, "{exit:?}");
    }
}

/// ARM's `bx lr` and MIPS's `jr ra` run `setISAMode` on their way to the
/// `RETURN`: reading through it lets the walk finish, any other user op still
/// stops it, and the program counter the return wrote is remembered as such.
#[test]
fn write_probe_reads_through_the_mode_switch_of_a_return() {
    use kuna_num::pcoderaw::VarnodeData;
    use kuna_sleigh::translate::PcodeEmit;
    let fd = build_fd(RustAbiMode::Always);
    let ram = space(&fd, "ram");
    let at = Address::new(Rc::clone(&ram), 0x1000);
    let konst = |v: u64| VarnodeData { space: Some(space(&fd, "const")), offset: v, size: 4 };
    let pc = VarnodeData { space: Some(Rc::clone(&ram)), offset: 0x80, size: 4 };
    let lr = VarnodeData { space: Some(Rc::clone(&ram)), offset: 0x78, size: 4 };
    let tb = VarnodeData { space: Some(Rc::clone(&ram)), offset: 0x60, size: 1 };

    let mut ret = ProbeEmit { mode_switch: Some(7), ..ProbeEmit::default() };
    ret.dump(&at, OpCode::CPUI_CALLOTHER, None, &[konst(7), tb.clone()]);
    ret.dump(&at, OpCode::CPUI_COPY, Some(&pc), &[lr.clone()]);
    ret.dump(&at, OpCode::CPUI_RETURN, None, &[pc.clone()]);
    assert!(!ret.unresolved && ret.ends_flow && ret.mode_switched);
    assert_eq!(ret.return_targets, vec![(ram.get_index(), 0x80, 4)]);

    let mut other = ProbeEmit { mode_switch: Some(7), ..ProbeEmit::default() };
    other.dump(&at, OpCode::CPUI_CALLOTHER, None, &[konst(8)]);
    assert!(other.unresolved, "a user op that is not the mode switch still proves nothing");

    let mut with_output = ProbeEmit { mode_switch: Some(7), ..ProbeEmit::default() };
    with_output.dump(&at, OpCode::CPUI_CALLOTHER, Some(&tb), &[konst(7)]);
    assert!(with_output.unresolved, "a user op with an output is not the mode switch");

    let mut unknown = ProbeEmit::default();
    unknown.dump(&at, OpCode::CPUI_CALLOTHER, None, &[konst(7), tb]);
    assert!(unknown.unresolved, "without a mode-switch user op every CALLOTHER stops the walk");

    let mut through_lr = ProbeEmit::default();
    through_lr.dump(&at, OpCode::CPUI_RETURN, None, &[lr]);
    assert!(through_lr.return_targets.is_empty(), "a return through a register it did not write names no pc");
}

/// A walk that finished only by reading through a mode switch answers for no
/// register the convention passes arguments in; any other complete walk keeps
/// its answer, and without a model the switched walk answers for nothing.
#[test]
fn a_mode_switched_walk_does_not_answer_for_argument_registers() {
    use crate::dtype::type_class;
    use crate::fspec::{ParamEntry, ProtoModel};
    let fd = build_fd(RustAbiMode::Always);
    let ram = space(&fd, "ram");
    let mut model = ProtoModel::new(fd.get_arch().manage());
    model.build_param_list("standard").unwrap();
    let arg = ParamEntry::seed(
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
    model.input_mut().push_entry(arg);
    model.input_mut().finish_decode();
    let argument = Address::new(Rc::clone(&ram), 0x20);
    let scratch = Address::new(Rc::clone(&ram), 0x08);
    let plain = proves_nothing_written();
    let switched = proves_nothing_written().through_a_mode_switch();
    assert!(plain.proves_untouched_for(Some(&model), &argument, 8));
    assert!(!switched.proves_untouched_for(Some(&model), &argument, 8));
    assert!(switched.proves_untouched_for(Some(&model), &scratch, 8));
    assert!(!switched.proves_untouched_for(None, &scratch, 8));
    assert!(passes_arguments_in(Some(&model), &Address::new(Rc::clone(&ram), 0x24), 4));
    assert!(!passes_arguments_in(Some(&model), &scratch, 8));
}

#[test]
fn memory_probe_distinguishes_return_fetches_observers_and_stack_pivots() {
    use kuna_sleigh::translate::PcodeEmit;
    use kuna_num::pcoderaw::VarnodeData;
    let fd = build_fd(RustAbiMode::Always);
    let ram = space(&fd, "ram");
    let constant = space(&fd, "const");
    let reg = |offset| VarnodeData { space: Some(Rc::clone(&ram)), offset, size: 4 };
    let value = |offset| VarnodeData { space: Some(Rc::clone(&constant)), offset, size: 4 };
    let sp = reg(0x100);
    let pc = reg(0x104);
    let ax = reg(0x108);
    let at = Address::new(Rc::clone(&ram),0x1000);
    let mut ret = ProbeEmit::default();
    ret.dump(&at,OpCode::CPUI_LOAD,Some(&pc),&[value(ram.get_index() as u64),sp.clone()]);
    ret.dump(&at,OpCode::CPUI_INT_ADD,Some(&sp),&[sp.clone(),value(4)]);
    ret.dump(&at,OpCode::CPUI_RETURN,None,std::slice::from_ref(&pc));
    assert!(ret.return_only_memory_reads(std::slice::from_ref(&sp)));
    assert!(!ret.changes_stack_outside_return(std::slice::from_ref(&sp)));
    let mut observer = ProbeEmit::default();
    observer.dump(&at,OpCode::CPUI_LOAD,Some(&ax),&[value(ram.get_index() as u64),sp.clone()]);
    observer.dump(&at,OpCode::CPUI_RETURN,None,std::slice::from_ref(&pc));
    assert!(!observer.return_only_memory_reads(std::slice::from_ref(&sp)));
    let mut pivot = ProbeEmit::default();
    pivot.dump(&at,OpCode::CPUI_INT_ADD,Some(&sp),&[sp.clone(),value(8)]);
    assert!(pivot.changes_stack_outside_return(std::slice::from_ref(&sp)));
}

/// A slot near the top of its space is no range the callee summary measures:
/// asked about it, the summary proves nothing, where `offset + size`
/// overflowed (a debug build panicked, a release build measured a wrapped
/// range). A write whose end would pass the top reaches every byte above its
/// start, so it is not missed by a range below the top either.
#[test]
fn a_range_past_the_top_of_its_space_proves_nothing() {
    let stack = Rc::new(AddrSpace::new(spacetype::IPTR_SPACEBASE, "stack", false, 8, 1, 5, 0, 1, 1));
    let at = |off: u64| Address::new(Rc::clone(&stack), off);
    let nothing = CalleeReturnWrites { complete: true, ..CalleeReturnWrites::default() };
    assert!(!nothing.proves_untouched(&at(u64::MAX - 3), 8), "offset + size passes the top");
    assert!(nothing.proves_untouched(&at(u64::MAX - 15), 8), "a range below the top still answers");
    let wraps = CalleeReturnWrites { complete: true, writes: vec![(5, u64::MAX - 5, 8)], ..CalleeReturnWrites::default() };
    assert!(!wraps.proves_untouched(&at(u64::MAX - 9), 6), "a write past the top overlaps the bytes under it");
    assert!(wraps.proves_untouched(&at(u64::MAX - 31), 8), "and leaves a range below its start alone");
}

#[test]
fn repeated_writes_count_once_but_separate_ranges_exhaust_the_budget() {
    let mut writes = vec![(3, 16, 4); MAX_PROBE_WRITES + 1];
    writes.extend((1..MAX_PROBE_WRITES).map(|i| (3, 16 + 4 * i as u64, 4)));
    assert!(within_write_budget(&mut writes));
    writes.push((3, 16, 8));
    assert!(!within_write_budget(&mut writes));
}

#[test]
fn only_a_store_reached_through_its_address_sum_spares_other_registers() {
    use kuna_num::pcoderaw::VarnodeData;
    use kuna_sleigh::translate::PcodeEmit;
    let fd = build_fd(RustAbiMode::Always);
    let at = Address::new(space(&fd, "ram"), 0x400);
    let register = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR, "register", false, 2, 1, 4, addrspace_flags::hasphysical, 1, 1,
    ));
    let literal = |offset| VarnodeData { space: Some(space(&fd, "const")), offset, size: 2 };
    let source = VarnodeData { space: Some(register.clone()), offset: 0x10, size: 4 };
    let tmp = VarnodeData { space: Some(space(&fd, "unique")), offset: 0x20, size: 2 };
    for kind in ["fixed", "forward", "backward", "dynamic", "redefined", "elsewhere", "memory", "past", "straddle", "at_add"] {
        let mut emit = ProbeEmit::default();
        if matches!(kind, "forward" | "elsewhere" | "at_add") {
            let dest = VarnodeData { size: 4, ..literal(match kind { "at_add" => 1, "forward" => 2, _ => 3 }) };
            emit.dump(&at, OpCode::CPUI_CBRANCH, None, &[dest, source.clone()]);
        }
        // A 16-bit pointer wraps to 0x24, as in a register bank indexed by a lane.
        let mut tmp = tmp.clone();
        if kind == "past" { tmp.size = 8; }
        let index = match kind {
            "dynamic" => source.clone(),
            "straddle" => literal(14),
            _ => literal(0x34),
        };
        emit.dump(&at, OpCode::CPUI_INT_ADD, Some(&tmp), &[literal(0xfff0), index]);
        if kind == "redefined" {
            emit.dump(&at, OpCode::CPUI_COPY, Some(&tmp), std::slice::from_ref(&source));
        }
        let id = if kind == "memory" { 2 } else { 4 };
        emit.dump(&at, OpCode::CPUI_STORE, None, &[literal(id), tmp.clone(), source.clone()]);
        if kind == "backward" {
            emit.dump(&at, OpCode::CPUI_BRANCH, None, &[VarnodeData { size: 4, ..literal(u32::MAX as u64) }]);
        }
        emit.finish_stores();
        let space = if kind == "memory" { space(&fd, "ram") } else { register.clone() };
        let summary = CalleeReturnWrites::from_parts(emit.writes, emit.store_spaces, !emit.unresolved);
        let spared = |off| summary.proves_untouched(&Address::new(space.clone(), off), 2);
        assert!(!spared(0x23) && !spared(0x27), "{kind}");
        assert_eq!(spared(0x28), matches!(kind, "fixed" | "elsewhere" | "at_add"), "{kind}");
    }
}

#[test]
fn a_read_of_a_watched_register_counts_as_an_access() {
    use kuna_num::pcoderaw::VarnodeData;
    use kuna_sleigh::translate::PcodeEmit;
    let fd = build_fd(RustAbiMode::Always);
    let at = Address::new(space(&fd, "ram"), 0x400);
    let register = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR, "register", false, 2, 1, 4, addrspace_flags::hasphysical, 1, 1,
    ));
    let literal = |offset| VarnodeData { space: Some(space(&fd, "const")), offset, size: 2 };
    let place = |offset| VarnodeData { space: Some(register.clone()), offset, size: 2 };
    let tmp = VarnodeData { space: Some(space(&fd, "unique")), offset: 0x20, size: 2 };
    for (kind, hit) in [
        ("elsewhere", false), ("read", true), ("write", true), ("load beside", false), ("load", true),
        ("load dynamic", true), ("load behind a branch", true), ("load memory", false), ("load redefined", true),
    ] {
        let mut emit = ProbeEmit { reads: Some(Vec::new()), ..ProbeEmit::default() };
        emit.dump(&at, OpCode::CPUI_COPY, Some(&place(0x10)), &[place(0x12)]);
        match kind {
            "read" => emit.dump(&at, OpCode::CPUI_COPY, Some(&place(0x10)), &[place(0x41)]),
            "write" => emit.dump(&at, OpCode::CPUI_COPY, Some(&place(0x3f)), &[place(0x10)]),
            _ => {}
        }
        if kind.starts_with("load") {
            if kind == "load behind a branch" {
                let dest = VarnodeData { size: 4, ..literal(2) };
                emit.dump(&at, OpCode::CPUI_CBRANCH, None, &[dest, place(0x10)]);
            }
            let base = if kind == "load dynamic" { place(0x10) } else { literal(0x10) };
            let offset = if kind == "load" { 0x30 } else { 0x20 };
            emit.dump(&at, OpCode::CPUI_INT_ADD, Some(&tmp), &[base, literal(offset)]);
            if kind == "load redefined" {
                emit.dump(&at, OpCode::CPUI_COPY, Some(&tmp), &[place(0x10)]);
            }
            let id = if kind == "load memory" { 2 } else { 4 };
            emit.dump(&at, OpCode::CPUI_LOAD, Some(&place(0x10)), &[literal(id), tmp.clone()]);
        }
        emit.finish_stores();
        assert_eq!(emit.touches(&[(4, 0x40, 2)]), hit, "{kind}");
        assert!(!emit.unresolved, "{kind}");
    }
}
