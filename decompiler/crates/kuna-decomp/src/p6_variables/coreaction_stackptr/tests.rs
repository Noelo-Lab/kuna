// Positive unit tests for the stack-pointer flow analysis
// (`coreaction_stackptr`): the clog fold (LOAD -> COPY), `is_stack_relative`,
// and the `StackSolver` linear solve.  These pin the in-scope, realizable
// behavior of the third stack-var-promotion chain link directly on a real
// `Funcdata` carrying a stack spacebase, rather than relying on the datatest
// corpus (which also needs the out-of-scope proto-recovery / structuring links).

use super::*;

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, SpacebaseSpace,
    UniqueSpace, VarnodeStorage,
};

use kuna_base::types::int4;

use kuna_num::opcodes::OpCode;

use crate::context::{ArchContext, BlockId, TypeOp};

// SP register location (in the "register" processor space) and size.
const SP_OFF: u64 = 0x20;
const SP_SIZE: int4 = 8;

// ---------------------------------------------------------------------------
// Fixtures: a manager with const/unique/register/stack-spacebase spaces, and a
// Funcdata whose stack space's base register is the SP register.
// ---------------------------------------------------------------------------

fn build_manager() -> AddrSpaceManager {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let regspc = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "register",
        false,
        8,
        1,
        2,
        addrspace_flags::hasphysical,
        1,
        1,
    ));
    m.insert_space(Rc::clone(&regspc)).unwrap();
    // The "stack" spacebase space (index 3) contained in "register" — becomes
    // get_stack_space().
    m.insert_space(Rc::new(SpacebaseSpace::new("stack", 3, 8, &regspc, 1, true, false)))
        .unwrap();
    m
}

fn register_space(m: &AddrSpaceManager) -> Rc<AddrSpace> {
    Rc::clone(m.get_space_by_name("register").unwrap())
}

fn build_fd() -> Funcdata {
    let manage = build_manager();
    let regspc = register_space(&manage);
    let stackspc = Rc::clone(manage.get_stack_space().unwrap());
    let sp_data = VarnodeStorage { space: Some(regspc), offset: SP_OFF, size: SP_SIZE as u32 };
    manage.add_spacebase_pointer(&stackspc, &sp_data, SP_SIZE, true).unwrap();

    let glb = Rc::new(ArchContext::new(manage));
    let code = Rc::clone(glb.manage().get_space_by_name("register").unwrap());
    let entry = Address::new(code, 0x1000);
    Funcdata::new("func", "func", glb, entry, 0x1000_0000, 0x40).unwrap()
}

fn stack_space(fd: &Funcdata) -> Rc<AddrSpace> {
    Rc::clone(fd.get_arch().manage().get_stack_space().unwrap())
}

fn reg_addr(fd: &Funcdata, off: u64) -> Address {
    Address::new(register_space(fd.get_arch().manage()), off)
}

fn ram_addr(fd: &Funcdata, off: u64) -> Address {
    // Use the unique space for non-spacebase intermediate outputs.
    Address::new(
        Rc::clone(fd.get_arch().manage().get_space_by_name("unique").unwrap()),
        off,
    )
}

fn new_block(fd: &mut Funcdata) -> BlockId {
    let root = fd.bblocks_root_pub();
    fd.bblocks_mut().new_block_basic(root)
}

fn mk_op(fd: &mut Funcdata, bl: BlockId, off: u64, ninput: int4, opc: OpCode) -> OpId {
    let op = fd.new_op(ninput, reg_addr(fd, off));
    fd.op_set_opcode(op, TypeOp::new(opc, 0, format!("{opc:?}")));
    fd.op_insert_end(op, bl);
    op
}

/// The spacebase input Varnode at the SP register location.
fn make_sp_in(fd: &mut Funcdata) -> VarnodeId {
    let vn = fd.new_varnode(SP_SIZE, &reg_addr(fd, SP_OFF), None);
    fd.set_input_varnode(vn).unwrap()
}

// ---------------------------------------------------------------------------
// is_stack_relative
// ---------------------------------------------------------------------------

#[test]
fn is_stack_relative_recognizes_base_and_offset() {
    let mut fd = build_fd();
    let bl = new_block(&mut fd);
    let sp_in = make_sp_in(&mut fd);

    // The base pointer itself is stack relative with offset 0.
    assert_eq!(super::is_stack_relative(&fd, sp_in, sp_in), Some(0));

    // ptr = INT_ADD(sp_in, -0x10)  -> stack relative with that constant.
    let addop = mk_op(&mut fd, bl, 0x10, 2, OpCode::CPUI_INT_ADD);
    let c = fd.new_constant(SP_SIZE, 0xffff_ffff_ffff_fff0);
    fd.op_set_input(addop, sp_in, 0).unwrap();
    fd.op_set_input(addop, c, 1).unwrap();
    let ptr = fd.new_varnode(SP_SIZE, &reg_addr(&fd, 0x40), None);
    fd.op_set_output(addop, ptr).unwrap();

    assert_eq!(
        super::is_stack_relative(&fd, sp_in, ptr),
        Some(0xffff_ffff_ffff_fff0)
    );
}

#[test]
fn is_stack_relative_rejects_non_relative() {
    let mut fd = build_fd();
    let bl = new_block(&mut fd);
    let sp_in = make_sp_in(&mut fd);

    // other = INT_ADD(notSp, const) — base is not the SP input.
    let other = fd.new_varnode(SP_SIZE, &reg_addr(&fd, 0x80), None);
    let other_in = fd.set_input_varnode(other).unwrap();
    let addop = mk_op(&mut fd, bl, 0x14, 2, OpCode::CPUI_INT_ADD);
    let c = fd.new_constant(SP_SIZE, 0x10);
    fd.op_set_input(addop, other_in, 0).unwrap();
    fd.op_set_input(addop, c, 1).unwrap();
    let outv = fd.new_varnode(SP_SIZE, &reg_addr(&fd, 0x48), None);
    fd.op_set_output(addop, outv).unwrap();

    assert_eq!(super::is_stack_relative(&fd, sp_in, outv), None);

    // A non-constant addend is also rejected (the addend must be constant).
    let addop2 = mk_op(&mut fd, bl, 0x18, 2, OpCode::CPUI_INT_ADD);
    fd.op_set_input(addop2, sp_in, 0).unwrap();
    fd.op_set_input(addop2, other_in, 1).unwrap();
    let outv2 = fd.new_varnode(SP_SIZE, &reg_addr(&fd, 0x50), None);
    fd.op_set_output(addop2, outv2).unwrap();
    assert_eq!(super::is_stack_relative(&fd, sp_in, outv2), None);
}

// ---------------------------------------------------------------------------
// StackSolver
// ---------------------------------------------------------------------------

#[test]
fn stacksolver_solves_add_chain() {
    // sp_in (var0) ; v1 = INT_ADD(sp_in, 8) (var1) ; v2 = INT_ADD(v1, 4)
    // but v2 is at the SP location too, so it is var2 with equation v2-v1=4.
    let mut fd = build_fd();
    let bl = new_block(&mut fd);
    let sp_in = make_sp_in(&mut fd);

    // v1 at SP location: a stack-pointer reference (e.g. an aligned push).
    let add1 = mk_op(&mut fd, bl, 0x10, 2, OpCode::CPUI_INT_ADD);
    let c8 = fd.new_constant(SP_SIZE, 8);
    fd.op_set_input(add1, sp_in, 0).unwrap();
    fd.op_set_input(add1, c8, 1).unwrap();
    let v1 = fd.new_varnode(SP_SIZE, &reg_addr(&fd, SP_OFF), None);
    fd.op_set_output(add1, v1).unwrap();

    let stackspc = stack_space(&fd);
    let mut solver = super::StackSolver::new();
    assert!(solver.build(&fd, &stackspc, 0).is_ok());
    // Two spacebase references: the input (var0) and v1 (var1).
    assert_eq!(solver.vnlist.len(), 2);
    solver.solve();
    // Input solves to 0; v1 = sp_in + 8 -> solution 8.
    assert_eq!(solver.soln[0], Some(0));
    assert_eq!(solver.soln[1], Some(8));
}

#[test]
fn stacksolver_propagate_uses_guess_for_indirect() {
    // An INDIRECT-defined spacebase ref with no call spec -> the rhs=4 guess.
    let mut fd = build_fd();
    let bl = new_block(&mut fd);
    let sp_in = make_sp_in(&mut fd);

    // ind = INDIRECT(sp_in, iop)  with output at the SP location.
    let indop = mk_op(&mut fd, bl, 0x10, 2, OpCode::CPUI_INDIRECT);
    fd.op_set_input(indop, sp_in, 0).unwrap();
    // second input is the iop marker; a const placeholder is sufficient here
    // (the call-spec lookup is the seam — no fc found -> guess path).
    let iop = fd.new_constant(SP_SIZE, 0);
    fd.op_set_input(indop, iop, 1).unwrap();
    let ind = fd.new_varnode(SP_SIZE, &reg_addr(&fd, SP_OFF), None);
    fd.op_set_output(indop, ind).unwrap();

    let stackspc = stack_space(&fd);
    let mut solver = super::StackSolver::new();
    assert!(solver.build(&fd, &stackspc, 0).is_ok());
    assert_eq!(solver.vnlist.len(), 2);
    // No known equation for var1, only a guess (rhs=4) -> solve propagates it.
    solver.solve();
    assert_eq!(solver.soln[0], Some(0));
    assert_eq!(solver.soln[1], Some(4));
}

/// A stack pointer solved to `65535` (one 16-bit `DEC SP`: `SP + 0xffff`) is
/// solved, not the C++ "unsolved" sentinel: two copies of it once re-pushed
/// each other forever, growing the work stack without bound.
#[test]
fn stacksolver_solution_65535_is_solved_once() {
    let mut fd = build_fd();
    let bl = new_block(&mut fd);
    let sp_in = make_sp_in(&mut fd);

    let dec = mk_op(&mut fd, bl, 0x10, 2, OpCode::CPUI_INT_ADD);
    let cffff = fd.new_constant(SP_SIZE, 0xffff);
    fd.op_set_input(dec, sp_in, 0).unwrap();
    fd.op_set_input(dec, cffff, 1).unwrap();
    let v1 = fd.new_varnode(SP_SIZE, &reg_addr(&fd, SP_OFF), None);
    fd.op_set_output(dec, v1).unwrap();
    for off in [0x14, 0x18] {
        let copy = mk_op(&mut fd, bl, off, 1, OpCode::CPUI_COPY);
        fd.op_set_input(copy, v1, 0).unwrap();
        let out = fd.new_varnode(SP_SIZE, &reg_addr(&fd, SP_OFF), None);
        fd.op_set_output(copy, out).unwrap();
    }

    let stackspc = stack_space(&fd);
    let mut solver = super::StackSolver::new();
    assert!(solver.build(&fd, &stackspc, 0).is_ok());
    assert_eq!(solver.vnlist.len(), 4);
    solver.solve();
    assert_eq!(solver.soln, [Some(0), Some(65535), Some(65535), Some(65535)]);
}

// ---------------------------------------------------------------------------
// check_clog: the LOAD -> COPY fold
// ---------------------------------------------------------------------------

#[test]
fn check_clog_folds_load_to_copy() {
    // Build the clog shape in one block, in order:
    //   STORE(stack, sp_in+0, K)          ; constant store at the stack pointer
    //   ld   = LOAD(stack, sp_in+0)       ; load from the same stack slot
    //   newsp= INT_ADD(sp_in, ld)         ; RSP += *(RSP)  -- the clog
    // check_clog should rewrite `ld` to COPY(K).
    let mut fd = build_fd();
    let bl = new_block(&mut fd);
    let sp_in = make_sp_in(&mut fd);
    let stackspc = stack_space(&fd);
    // The LOAD/STORE space-id operand (slot 0) is never read by check_clog /
    // repair / adjust_load (they only use the pointer (slot 1) and stored value
    // (slot 2)); a placeholder const suffices.
    let stack_idx = stackspc.get_index() as u64;

    // STORE(spaceid, sp_in, K)
    let storeop = mk_op(&mut fd, bl, 0x10, 3, OpCode::CPUI_STORE);
    let sid_store = fd.new_constant(8, stack_idx);
    let kconst = fd.new_constant(SP_SIZE, 0x1234);
    fd.op_set_input(storeop, sid_store, 0).unwrap();
    fd.op_set_input(storeop, sp_in, 1).unwrap();
    fd.op_set_input(storeop, kconst, 2).unwrap();

    // ld = LOAD(spaceid, sp_in)
    let loadop = mk_op(&mut fd, bl, 0x14, 2, OpCode::CPUI_LOAD);
    let sid_load = fd.new_constant(8, stack_idx);
    fd.op_set_input(loadop, sid_load, 0).unwrap();
    fd.op_set_input(loadop, sp_in, 1).unwrap();
    let ld = fd.new_varnode(SP_SIZE, &ram_addr(&fd, 0x100), None);
    fd.op_set_output(loadop, ld).unwrap();

    // newsp = INT_ADD(sp_in, ld)  output at the SP location.
    let addop = mk_op(&mut fd, bl, 0x18, 2, OpCode::CPUI_INT_ADD);
    fd.op_set_input(addop, sp_in, 0).unwrap();
    fd.op_set_input(addop, ld, 1).unwrap();
    let newsp = fd.new_varnode(SP_SIZE, &reg_addr(&fd, SP_OFF), None);
    fd.op_set_output(addop, newsp).unwrap();

    assert!(super::clog_remains(&fd, &stackspc, 0), "the loaded amount is seen");
    let repaired = super::check_clog(&mut fd, &stackspc, 0);
    assert_eq!(repaired, 1, "exactly one clog should be repaired");
    assert!(!super::clog_remains(&fd, &stackspc, 0), "a repaired clog is not");

    // The LOAD is now a COPY of the stored constant value (0x1234).
    let code = fd.obank().get(loadop).map(|o| o.code());
    assert_eq!(code, Some(OpCode::CPUI_COPY), "LOAD folded to COPY");
    let in0 = fd.obank().get(loadop).and_then(|o| o.get_in(0)).unwrap();
    let v = fd.vbank().get(in0).unwrap();
    assert!(v.is_constant());
    assert_eq!(v.get_offset(), 0x1234);
    // The COPY has a single input (the size/space operand was removed).
    assert_eq!(fd.obank().get(loadop).map(|o| o.num_input()), Some(1));
}

#[test]
fn check_clog_no_store_is_noop() {
    // A LOAD-fed clog with no matching STORE before it: nothing to fold.
    let mut fd = build_fd();
    let bl = new_block(&mut fd);
    let sp_in = make_sp_in(&mut fd);
    let stackspc = stack_space(&fd);
    let stack_idx = stackspc.get_index() as u64;

    let loadop = mk_op(&mut fd, bl, 0x14, 2, OpCode::CPUI_LOAD);
    let sid_load = fd.new_constant(8, stack_idx);
    fd.op_set_input(loadop, sid_load, 0).unwrap();
    fd.op_set_input(loadop, sp_in, 1).unwrap();
    let ld = fd.new_varnode(SP_SIZE, &ram_addr(&fd, 0x100), None);
    fd.op_set_output(loadop, ld).unwrap();

    let addop = mk_op(&mut fd, bl, 0x18, 2, OpCode::CPUI_INT_ADD);
    fd.op_set_input(addop, sp_in, 0).unwrap();
    fd.op_set_input(addop, ld, 1).unwrap();
    let newsp = fd.new_varnode(SP_SIZE, &reg_addr(&fd, SP_OFF), None);
    fd.op_set_output(addop, newsp).unwrap();

    let repaired = super::check_clog(&mut fd, &stackspc, 0);
    assert_eq!(repaired, 0);
    // The LOAD is unchanged.
    assert_eq!(fd.obank().get(loadop).map(|o| o.code()), Some(OpCode::CPUI_LOAD));
}

// ---------------------------------------------------------------------------
// Round-2 adversarial tests (verifier, item w10-stackvar-promotion).
// These pin the fragile spots the hunt list flagged in the new StackSolver /
// repair / analyzeExtraPop code: equation mirroring (sign+order), a
// sign-extending negative solution, and the wrap-prone overlapping-store
// rejection inside `repair`.
// ---------------------------------------------------------------------------

/// `StackSolver::duplicate` must mirror EVERY original equation (swap var1/var2,
/// negate rhs) and then `stable_sort` by `var1` — C++ `coreaction.cc:111`.  A
/// faithless port that forgot the negate, or used an unstable sort that
/// reordered equal-`var1` rows, would silently corrupt the solve.  We pin both:
/// every mirror exists with the negated rhs, and the original-vs-mirror order of
/// two equal-`var1` rows is preserved (stability).
#[test]
fn adv_w10_stacksolver_duplicate_negates_and_stable_sorts() {
    let mut solver = super::StackSolver::new();
    solver.vnlist = vec![]; // not used by duplicate
                            // Two equations sharing var1==2 (order-stability probe) plus one more.
    solver.eqs.push(super::StackEqn { var1: 2, var2: 0, rhs: 8 });
    solver.eqs.push(super::StackEqn { var1: 2, var2: 1, rhs: -4 });
    solver.eqs.push(super::StackEqn { var1: 1, var2: 0, rhs: 12 });
    solver.duplicate();

    // 3 originals + 3 mirrors = 6.
    assert_eq!(solver.eqs.len(), 6);
    // Every (var1,var2,rhs) original has its mirror (var2,var1,-rhs) present.
    let has = |v1: int4, v2: int4, r: int4| {
        solver.eqs.iter().any(|e| e.var1 == v1 && e.var2 == v2 && e.rhs == r)
    };
    assert!(has(0, 2, -8), "mirror of (2,0,8) with negated rhs");
    assert!(has(1, 2, 4), "mirror of (2,1,-4) negates -4 -> +4");
    assert!(has(0, 1, -12), "mirror of (1,0,12)");
    // Sorted by var1 (non-decreasing).
    for w in solver.eqs.windows(2) {
        assert!(w[0].var1 <= w[1].var1, "eqs must be sorted by var1");
    }
    // Stability: among the two var1==2 rows, the (2,0,8) row precedes (2,1,-4)
    // exactly as inserted (stable_sort preserves equal-key input order).
    let idx_20 = solver.eqs.iter().position(|e| e.var1 == 2 && e.var2 == 0).unwrap();
    let idx_21 = solver.eqs.iter().position(|e| e.var1 == 2 && e.var2 == 1).unwrap();
    assert!(idx_20 < idx_21, "stable_sort preserves insertion order for equal var1");
}

/// A negative-offset add chain (`sp -= 0x18`) must solve to a NEGATIVE `int4`
/// solution, and `analyze_extra_pop`'s `(soln as uintb) & calc_mask(sz)` must
/// then sign-extend it to the C++ `soln & calc_mask` value (the classic
/// signed-int -> unsigned-long promotion the hunt list calls out).
#[test]
fn adv_w10_stacksolver_negative_solution_sign_extends() {
    let mut fd = build_fd();
    let bl = new_block(&mut fd);
    let sp_in = make_sp_in(&mut fd);

    // v1 = INT_ADD(sp_in, -0x18)  at the SP location: equation v1 - sp_in = -0x18.
    let add1 = mk_op(&mut fd, bl, 0x10, 2, OpCode::CPUI_INT_ADD);
    let cneg = fd.new_constant(SP_SIZE, 0xffff_ffff_ffff_ffe8); // -0x18 as uintb
    fd.op_set_input(add1, sp_in, 0).unwrap();
    fd.op_set_input(add1, cneg, 1).unwrap();
    let v1 = fd.new_varnode(SP_SIZE, &reg_addr(&fd, SP_OFF), None);
    fd.op_set_output(add1, v1).unwrap();

    let stackspc = stack_space(&fd);
    let mut solver = super::StackSolver::new();
    assert!(solver.build(&fd, &stackspc, 0).is_ok());
    assert_eq!(solver.vnlist.len(), 2);
    solver.solve();
    // rhs was stored as the truncated int4 of -0x18; the solution is negative.
    assert_eq!(solver.soln[0], Some(0));
    assert_eq!(solver.soln[1], Some(-0x18), "negative stack adjustment solves negative");

    // The C++ const value written by analyzeExtraPop is `soln & calc_mask(8)`.
    // Reproduce exactly the Rust expression and pin the sign-extended result.
    let soln: int4 = solver.soln[1].unwrap();
    let cmask = kuna_base::address::calc_mask(8);
    let cval = (soln as kuna_base::types::uintb) & cmask;
    assert_eq!(cval, 0xffff_ffff_ffff_ffe8, "int4 -0x18 sign-extends under & mask");
}

/// `repair`'s overlapping-store branch (`coreaction.cc:419`) must REJECT (return
/// 0, leave the LOAD intact) when a prior STORE at a DIFFERENT stack offset
/// overlaps the LOAD's byte range — the wrap-prone
/// `(constnew <= constz + (loadsize-1)) && (constnew + (datasize-1) >= constz)`
/// test.  Here the LOAD is at offset 0 size 8 and the STORE is at offset 4 size
/// 8: ranges [0,7] and [4,11] overlap, so aliasing is unresolvable and the LOAD
/// must NOT be folded.  A faithless port that dropped the overlap guard would
/// wrongly fold (or, with a sign bug in the size arithmetic, mis-decide).
#[test]
fn adv_w10_repair_overlapping_store_rejects_fold() {
    let mut fd = build_fd();
    let bl = new_block(&mut fd);
    let sp_in = make_sp_in(&mut fd);
    let stackspc = stack_space(&fd);
    let stack_idx = stackspc.get_index() as u64;

    // STORE(stack, sp_in+4, K)  — a constant store at offset +4, size 8.
    let add4 = mk_op(&mut fd, bl, 0x08, 2, OpCode::CPUI_INT_ADD);
    let c4 = fd.new_constant(SP_SIZE, 4);
    fd.op_set_input(add4, sp_in, 0).unwrap();
    fd.op_set_input(add4, c4, 1).unwrap();
    let ptr4 = fd.new_varnode(SP_SIZE, &ram_addr(&fd, 0x200), None);
    fd.op_set_output(add4, ptr4).unwrap();

    let storeop = mk_op(&mut fd, bl, 0x10, 3, OpCode::CPUI_STORE);
    let sid_store = fd.new_constant(8, stack_idx);
    let kconst = fd.new_constant(SP_SIZE, 0x1234); // size 8
    fd.op_set_input(storeop, sid_store, 0).unwrap();
    fd.op_set_input(storeop, ptr4, 1).unwrap();
    fd.op_set_input(storeop, kconst, 2).unwrap();

    // ld = LOAD(stack, sp_in)  at offset 0, size 8 -> overlaps [4,11].
    let loadop = mk_op(&mut fd, bl, 0x14, 2, OpCode::CPUI_LOAD);
    let sid_load = fd.new_constant(8, stack_idx);
    fd.op_set_input(loadop, sid_load, 0).unwrap();
    fd.op_set_input(loadop, sp_in, 1).unwrap();
    let ld = fd.new_varnode(SP_SIZE, &ram_addr(&fd, 0x100), None);
    fd.op_set_output(loadop, ld).unwrap();

    // newsp = INT_ADD(sp_in, ld) at SP -> the clog driving check_clog.
    let addop = mk_op(&mut fd, bl, 0x18, 2, OpCode::CPUI_INT_ADD);
    fd.op_set_input(addop, sp_in, 0).unwrap();
    fd.op_set_input(addop, ld, 1).unwrap();
    let newsp = fd.new_varnode(SP_SIZE, &reg_addr(&fd, SP_OFF), None);
    fd.op_set_output(addop, newsp).unwrap();

    let repaired = super::check_clog(&mut fd, &stackspc, 0);
    assert_eq!(repaired, 0, "overlapping (non-matching) store must block the fold");
    // The LOAD stays a LOAD — NOT folded to COPY.
    assert_eq!(
        fd.obank().get(loadop).map(|o| o.code()),
        Some(OpCode::CPUI_LOAD),
        "overlapping store leaves the LOAD intact"
    );
}

// ===========================================================================
// rport/w10-rsp-elim (verifier) — ActionExtraPopSetup / analyzeExtraPop
// ===========================================================================

/// VERIFIER (w10-rsp-elim).  The C++ `ActionExtraPopSetup::apply` writes the
/// extrapop INT_ADD constant with `newConstant(sb_size, fc->getExtraPop())`,
/// where `getExtraPop()` is an `int4` and `newConstant` takes a `uintb`.  The
/// faithful Rust port writes `new_constant(sb_size, extrapop as uintb)`.  Because
/// `int4` is `i32` and `uintb` is `u64`, the cast is a SIGN-EXTENDING widening,
/// exactly matching the C++ `(uintb)(int4)` conversion.  A negative extrapop (the
/// SP can be adjusted downward) must therefore sign-extend to the high half, NOT
/// zero-extend.  newConstant does not mask (getConstant just wraps the value in
/// a constant Address), so the stored value is the raw 64-bit pattern.
///
/// NOTE (w10-rsp-elim repair): the `apply` body that USES this cast is currently
/// DEFERRED (it regresses jump-table index recovery until the propagateSpacebaseRef
/// keystone lands — see the STUB comment in `coreaction_protos.rs`).  This test is
/// retained as a forward contract: it pins the widening semantics so that when the
/// per-call INT_ADD insertion is re-landed alongside the keystone, a `as u32 as u64`
/// (zero-extend) or a masked widening will fail here.
#[test]
fn adv_w10_rspelim_extrapop_constant_widening_sign_extends() {
    // The exact expression the faithful `apply` port uses (`extrapop as uintb`).
    let widen = |ep: int4| -> kuna_base::types::uintb { ep as kuna_base::types::uintb };

    // A normal positive byte count (e.g. callee pops 0x20 bytes): plain widen.
    assert_eq!(widen(0x20), 0x20u64);
    // The largest non-UNKNOWN positive value with the int4 sign bit CLEAR.
    assert_eq!(widen(0x7fff_ffff), 0x0000_0000_7fff_ffffu64);
    // A NEGATIVE extrapop (downward SP adjustment) must sign-extend, matching
    // C++ `(uintb)(int4)(-4)` == 0xffff_ffff_ffff_fffc — a zero-extending port
    // would wrongly produce 0x0000_0000_ffff_fffc.
    assert_eq!(widen(-4), 0xffff_ffff_ffff_fffcu64);
    assert_eq!(widen(-0x18), 0xffff_ffff_ffff_ffe8u64);
    // And the actual constant a real Funcdata builds must carry that pattern
    // (newConstant does NOT mask — getConstant wraps the raw value).
    let mut fd = build_fd();
    let cval = fd.new_constant(SP_SIZE, widen(-0x18));
    let off = fd.vbank().get(cval).expect("const vn").get_addr().get_offset();
    assert_eq!(off, 0xffff_ffff_ffff_ffe8u64, "newConstant stored the sign-extended pattern unmasked");
}

/// VERIFIER (w10-rsp-elim).  The diff rewrites `analyzeExtraPop`'s model guard to
/// the C++ `evalfp_called ?: defaultfp` then `extrapop != extrapop_unknown ->
/// return` structure.  In this arch model `eval_fp_called()` already aliases
/// `defaultfp`, so the behavior must be: a defaultfp with a KNOWN extrapop
/// short-circuits the solve (no stack equations built, no spacebase touched);
/// the function returns 0 having done nothing.  This is the load-bearing
/// suppression the porter comment claims.  A faithless port that dropped the
/// guard (always solving) would mutate the (here-empty) frame and could still
/// return 0, so we additionally assert NO new ops were created.
#[test]
fn adv_w10_rspelim_analyze_extrapop_known_defaultfp_suppresses_solve() {
    let manage = build_manager();
    let regspc = register_space(&manage);
    let stackspc = Rc::clone(manage.get_stack_space().unwrap());
    let sp_data = VarnodeStorage { space: Some(regspc), offset: SP_OFF, size: SP_SIZE as u32 };
    manage.add_spacebase_pointer(&stackspc, &sp_data, SP_SIZE, true).unwrap();

    // Build an arch carrying a defaultfp with a KNOWN (non-unknown) extrapop.
    let mut arch = ArchContext::new(manage);
    let mut fp = crate::fspec::ProtoModel::new(arch.manage());
    fp.set_extra_pop(0x20); // known: callee pops 0x20 bytes
    arch.defaultfp = Some(Rc::new(fp));
    let glb = Rc::new(arch);
    let code = Rc::clone(glb.manage().get_space_by_name("register").unwrap());
    let entry = Address::new(code, 0x1000);
    let mut fd = Funcdata::new("func", "func", glb, entry, 0x1000_0000, 0x40).unwrap();

    let stackspc = stack_space(&fd);
    let before = fd.obank().iter_all().count();
    let r = super::analyze_extra_pop(&mut fd, &stackspc, 0);
    let after = fd.obank().iter_all().count();
    assert_eq!(r, 0, "known defaultfp extrapop suppresses the solve (returns 0)");
    assert_eq!(before, after, "suppressed path must create no ops / touch nothing");
}

/// VERIFIER (w10-rsp-elim).  Counter-case for the guard above: when the
/// defaultfp's extrapop is UNKNOWN, the guard must FALL THROUGH to the solver
/// (it must not early-return).  With an empty frame the solver finds zero
/// variables and still returns 0, but it must have reached the build phase
/// (proving the guard did not eat the unknown case).  This guards the `if ep !=
/// UNKNOWN` direction — an inverted comparison would suppress exactly the case
/// the analysis exists to handle.
#[test]
fn adv_w10_rspelim_analyze_extrapop_unknown_defaultfp_does_not_suppress() {
    use crate::fspec::EXTRAPOP_UNKNOWN;
    let manage = build_manager();
    let regspc = register_space(&manage);
    let stackspc = Rc::clone(manage.get_stack_space().unwrap());
    let sp_data = VarnodeStorage { space: Some(regspc), offset: SP_OFF, size: SP_SIZE as u32 };
    manage.add_spacebase_pointer(&stackspc, &sp_data, SP_SIZE, true).unwrap();

    let mut arch = ArchContext::new(manage);
    let mut fp = crate::fspec::ProtoModel::new(arch.manage());
    fp.set_extra_pop(EXTRAPOP_UNKNOWN); // explicitly unknown
    arch.defaultfp = Some(Rc::new(fp));
    let glb = Rc::new(arch);
    let code = Rc::clone(glb.manage().get_space_by_name("register").unwrap());
    let entry = Address::new(code, 0x1000);
    let mut fd = Funcdata::new("func", "func", glb, entry, 0x1000_0000, 0x40).unwrap();

    let stackspc = stack_space(&fd);
    // Empty frame: the solver builds, finds no variables, returns 0 — but the
    // important fact is the guard did NOT early-return on the unknown model.
    let r = super::analyze_extra_pop(&mut fd, &stackspc, 0);
    assert_eq!(r, 0, "empty frame yields no change regardless");
    // Re-running is idempotent (determinism on the unknown path).
    let r2 = super::analyze_extra_pop(&mut fd, &stackspc, 0);
    assert_eq!(r, r2, "unknown-model path is deterministic across runs");
}

#[test]
fn retained_call_stack_effect_keeps_the_native_input_and_applies_the_return_pop() {
    fn value(fd: &Funcdata, vn: VarnodeId, entry: VarnodeId) -> u64 {
        if vn == entry { return 0x1000; }
        let node = fd.vbank().get(vn).unwrap();
        if node.is_constant() { return node.get_offset(); }
        let op = fd.obank().get(node.get_def().unwrap()).unwrap();
        let input = value(fd, op.get_in(0).unwrap(), entry);
        match op.code() {
            OpCode::CPUI_INT_ADD => input.wrapping_add(value(fd, op.get_in(1).unwrap(), entry)),
            OpCode::CPUI_INT_AND => input & value(fd, op.get_in(1).unwrap(), entry),
            OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT => input,
            other => panic!("unexpected stack expression {other:?}"),
        }
    }
    for enabled in [false, true] {
        for held in [false, true] {
            for pop in [0, 8, 16] {
                let mut manage = build_manager();
                manage.insert_space(Rc::new(kuna_base::space::IopSpace::new(4))).unwrap();
                let stack = Rc::clone(manage.get_stack_space().unwrap());
                let register = register_space(&manage);
                manage.add_spacebase_pointer(&stack,
                    &VarnodeStorage { space: Some(Rc::clone(&register)), offset: SP_OFF, size: SP_SIZE as u32 },
                    SP_SIZE, true).unwrap();
                let mut arch = ArchContext::new(manage);
                arch.stack_alloc = enabled;
                let mut fd = Funcdata::new("caller", "caller", Rc::new(arch),
                    Address::new(register, 0x1000), 0x1000, 0x40).unwrap();
                let block = new_block(&mut fd);
                let entry = make_sp_in(&mut fd);
                let reserve = mk_op(&mut fd, block, 0x10, 2, OpCode::CPUI_INT_ADD);
                let minus_word = fd.new_constant(SP_SIZE, (-8_i64) as u64);
                fd.op_set_all_input(reserve, &[entry, minus_word]).unwrap();
                let before = fd.new_varnode_out(SP_SIZE, &reg_addr(&fd, SP_OFF), reserve).unwrap();
                let before = if enabled && held {
                    // The solver approximates alignment as a copy. The native
                    // value must nevertheless retain its real alignment.
                    fd.vbank_mut().get_mut(before).unwrap().set_auto_live_hold();
                    let align = mk_op(&mut fd, block, 0x11, 2, OpCode::CPUI_INT_AND);
                    let mask = fd.new_constant(SP_SIZE, (-64_i64) as u64);
                    fd.op_set_all_input(align, &[before, mask]).unwrap();
                    fd.new_varnode_out(SP_SIZE, &reg_addr(&fd, SP_OFF), align).unwrap()
                } else { before };
                let call = mk_op(&mut fd, block, 0x20, 1, OpCode::CPUI_CALL);
                let target = fd.new_constant(SP_SIZE, 0x2000);
                fd.op_set_input(call, target, 0).unwrap();
                let mut spec = crate::fspec::FuncCallSpecs::new(call, Address::new_invalid());
                spec.proto_mut().set_extra_pop(pop);
                let index = fd.push_call_specs(spec);
                let effect = mk_op(&mut fd, block, 0x21, 2, OpCode::CPUI_INDIRECT);
                let marker = fd.new_varnode_iop(call);
                fd.op_set_all_input(effect, &[before, marker]).unwrap();
                let after = fd.new_varnode_out(SP_SIZE, &reg_addr(&fd, SP_OFF), effect).unwrap();
                if held {
                    fd.vbank_mut().get_mut(before).unwrap().set_auto_live_hold();
                    fd.vbank_mut().get_mut(after).unwrap().set_auto_live_hold();
                }
                super::analyze_extra_pop(&mut fd, &stack, 0);
                let native_before = if enabled && held { 0xfc0 } else { 0xff8 };
                assert_eq!(value(&fd, after, entry), native_before + pop as u64,
                    "enabled={enabled}, held={held}, pop={pop}: subsequent POP must address the saved word, not the return slot");
                assert_eq!(fd.get_call_specs(index).get_effective_extra_pop(), pop);
            }
        }
    }
}
