//! Unit tests for the result-flag rule: which comparisons of a written value
//! count as its instruction's side effect, and the `only_op_use` walk over
//! `sub rdx,rbx; jbe`.  The end-to-end behaviour is
//! `tests/stages/kuna-resultflags.xml`.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};
use kuna_base::types::int4;

use crate::context::{ArchContext, BlockId, TypeOp};
use crate::dtype::{type_metatype, Datatype};
use crate::fspec::ParamTrial;

use super::*;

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
    m.set_default_code_space(2).unwrap();
    let glb = Rc::new(ArchContext::new(m));
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    Funcdata::new("f", "f", glb, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap()
}

fn ram(fd: &Funcdata) -> Rc<AddrSpace> {
    Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap())
}

fn block(fd: &mut Funcdata) -> BlockId {
    let root = fd.bblocks_root_pub();
    fd.bblocks_mut().new_block_basic(root)
}

fn op(fd: &mut Funcdata, bl: BlockId, off: u64, opc: OpCode, ins: &[VarnodeId]) -> OpId {
    let r = ram(fd);
    let o = fd.new_op(ins.len() as int4, Address::new(r, off));
    fd.op_set_opcode(o, TypeOp::new(opc, 0, format!("{opc:?}")));
    for (i, &v) in ins.iter().enumerate() {
        fd.op_set_input(o, v, i as int4).unwrap();
    }
    fd.op_insert_end(o, bl);
    o
}

fn out(fd: &mut Funcdata, o: OpId, off: u64, size: int4) -> VarnodeId {
    let r = ram(fd);
    fd.new_varnode_out(size, &Address::new(r, off), o).unwrap()
}

fn input(fd: &mut Funcdata, off: u64, size: int4) -> VarnodeId {
    let r = ram(fd);
    let vn = fd.vbank_mut().create(size, Address::new(r, off), Rc::new(Datatype::new(size, type_metatype::TYPE_UNKNOWN)));
    let mut keep = |_: &mut crate::varnode::VarnodeBank, _: VarnodeId, _: VarnodeId| -> kuna_base::error::KunaResult<()> {
        panic!("input collision")
    };
    fd.vbank_mut().set_input(vn, &mut keep).unwrap()
}

fn code(fd: &mut Funcdata, off: u64) -> VarnodeId {
    let r = ram(fd);
    fd.new_code_ref(&Address::new(r, off))
}

/// `sub rdx,rbx` at 0x100: `rdx = r14 - rbx`, `CF = r14 < rbx`, `ZF = rdx == 0`.
struct Sub {
    bl: BlockId,
    def: OpId,
    rdx: VarnodeId,
    zf_op: OpId,
    zf: VarnodeId,
    cf: VarnodeId,
}

fn sub(fd: &mut Funcdata) -> Sub {
    let bl = block(fd);
    let r14 = input(fd, 0x70, 8);
    let rbx = input(fd, 0x18, 8);
    let s = op(fd, bl, 0x100, OpCode::CPUI_INT_SUB, &[r14, rbx]);
    let rdx = out(fd, s, 0x10, 8);
    let c = op(fd, bl, 0x100, OpCode::CPUI_INT_LESS, &[r14, rbx]);
    let cf = out(fd, c, 0x200, 1);
    let zero = fd.new_constant(8, 0);
    let zf_op = op(fd, bl, 0x100, OpCode::CPUI_INT_EQUAL, &[rdx, zero]);
    let zf = out(fd, zf_op, 0x206, 1);
    Sub { bl, def: s, rdx, zf_op, zf, cf }
}

/// `jbe` at 0x104: `CBRANCH(CF || ZF)`.
fn jbe(fd: &mut Funcdata, s: &Sub) {
    let or = op(fd, s.bl, 0x104, OpCode::CPUI_BOOL_OR, &[s.cf, s.zf]);
    let cond = out(fd, or, 0x300, 1);
    let tgt = code(fd, 0x140);
    op(fd, s.bl, 0x104, OpCode::CPUI_CBRANCH, &[tgt, cond]);
}

#[test]
fn a_zero_flag_the_sub_sets_for_a_branch_is_not_a_use() {
    let mut fd = build_fd();
    let s = sub(&mut fd);
    jbe(&mut fd, &s);
    assert!(decides_branch_only(&fd, s.zf_op, s.rdx, s.def));
}

#[test]
fn a_flag_copied_to_its_register_before_the_branch_is_not_a_use() {
    let mut fd = build_fd();
    let s = sub(&mut fd);
    let cp = op(&mut fd, s.bl, 0x100, OpCode::CPUI_COPY, &[s.zf]);
    let zr = out(&mut fd, cp, 0x208, 1);
    let neg = op(&mut fd, s.bl, 0x104, OpCode::CPUI_BOOL_NEGATE, &[zr]);
    let cond = out(&mut fd, neg, 0x300, 1);
    let tgt = code(&mut fd, 0x140);
    op(&mut fd, s.bl, 0x104, OpCode::CPUI_CBRANCH, &[tgt, cond]);
    assert!(decides_branch_only(&fd, s.zf_op, s.rdx, s.def));
}

#[test]
fn a_flag_kept_as_a_value_is_a_use() {
    // `sete al`: the flag becomes data, not only a branch condition.
    let mut fd = build_fd();
    let s = sub(&mut fd);
    jbe(&mut fd, &s);
    let ext = op(&mut fd, s.bl, 0x108, OpCode::CPUI_INT_ZEXT, &[s.zf]);
    out(&mut fd, ext, 0x0, 8);
    assert!(!decides_branch_only(&fd, s.zf_op, s.rdx, s.def));
}

#[test]
fn a_test_by_a_later_instruction_is_a_use() {
    // `test rdx,rdx` after the sub: a second instruction chose to look at it.
    let mut fd = build_fd();
    let s = sub(&mut fd);
    let zero = fd.new_constant(8, 0);
    let t = op(&mut fd, s.bl, 0x103, OpCode::CPUI_INT_EQUAL, &[s.rdx, zero]);
    let zf2 = out(&mut fd, t, 0x20e, 1);
    let tgt = code(&mut fd, 0x140);
    op(&mut fd, s.bl, 0x104, OpCode::CPUI_CBRANCH, &[tgt, zf2]);
    assert!(!decides_branch_only(&fd, t, s.rdx, s.def));
}

#[test]
fn the_flags_of_a_test_are_a_use_of_the_value_it_tests() {
    // `test rdx,rdx; je`: the AND lands in a temporary and writes no register,
    // so the flags are what the instruction is for.
    let mut fd = build_fd();
    let bl = block(&mut fd);
    let rdx = input(&mut fd, 0x10, 8);
    let and = op(&mut fd, bl, 0x100, OpCode::CPUI_INT_AND, &[rdx, rdx]);
    let tmp = fd.new_unique_out(8, and).unwrap();
    let zero = fd.new_constant(8, 0);
    let z = op(&mut fd, bl, 0x100, OpCode::CPUI_INT_EQUAL, &[tmp, zero]);
    let zf = out(&mut fd, z, 0x206, 1);
    let tgt = code(&mut fd, 0x140);
    op(&mut fd, bl, 0x104, OpCode::CPUI_CBRANCH, &[tgt, zf]);
    assert!(!decides_branch_only(&fd, z, tmp, and));
}

#[test]
fn a_flag_carried_into_a_merge_nothing_reads_is_not_a_use() {
    // A loop's exit block merges the flags of each way out; the merge is dead.
    let mut fd = build_fd();
    let s = sub(&mut fd);
    jbe(&mut fd, &s);
    let exit = block(&mut fd);
    let other = input(&mut fd, 0x210, 1);
    let phi = op(&mut fd, exit, 0x13c, OpCode::CPUI_MULTIEQUAL, &[s.zf, other]);
    out(&mut fd, phi, 0x218, 1);
    assert!(decides_branch_only(&fd, s.zf_op, s.rdx, s.def));
}

#[test]
fn a_comparison_with_another_value_is_a_use() {
    let mut fd = build_fd();
    let s = sub(&mut fd);
    let rcx = input(&mut fd, 0x8, 8);
    let c = op(&mut fd, s.bl, 0x100, OpCode::CPUI_INT_LESS, &[s.rdx, rcx]);
    let f = out(&mut fd, c, 0x20a, 1);
    let tgt = code(&mut fd, 0x140);
    op(&mut fd, s.bl, 0x104, OpCode::CPUI_CBRANCH, &[tgt, f]);
    assert!(!decides_branch_only(&fd, c, s.rdx, s.def));
}

#[test]
fn the_zero_flag_of_a_32_bit_sub_read_back_through_its_slice_is_not_a_use() {
    // `sub edx,ecx; jne`: edx = a - b, rdx = zext(edx), and the flags read edx
    // back as SUBPIECE(rdx, 0), all at the sub's address.  The call reads rdx.
    let mut fd = build_fd();
    let bl = block(&mut fd);
    let a = input(&mut fd, 0x70, 4);
    let b = input(&mut fd, 0x08, 4);
    let sub32 = op(&mut fd, bl, 0x100, OpCode::CPUI_INT_SUB, &[a, b]);
    let edx = out(&mut fd, sub32, 0x10, 4);
    let ext = op(&mut fd, bl, 0x100, OpCode::CPUI_INT_ZEXT, &[edx]);
    let rdx = out(&mut fd, ext, 0x10, 8);
    let zero4 = fd.new_constant(4, 0);
    let sp = op(&mut fd, bl, 0x100, OpCode::CPUI_SUBPIECE, &[rdx, zero4]);
    let lo = out(&mut fd, sp, 0x10, 4);
    let zero = fd.new_constant(4, 0);
    let z = op(&mut fd, bl, 0x100, OpCode::CPUI_INT_EQUAL, &[lo, zero]);
    let zf = out(&mut fd, z, 0x206, 1);
    let nz = op(&mut fd, bl, 0x102, OpCode::CPUI_BOOL_NEGATE, &[zf]);
    let cond = out(&mut fd, nz, 0x300, 1);
    let tgt = code(&mut fd, 0x140);
    op(&mut fd, bl, 0x102, OpCode::CPUI_CBRANCH, &[tgt, cond]);
    assert!(decides_branch_only(&fd, z, lo, ext));
    let rdi = input(&mut fd, 0x38, 8);
    let rsi = input(&mut fd, 0x30, 8);
    let f = code(&mut fd, 0x4000);
    let call = op(&mut fd, bl, 0x110, OpCode::CPUI_CALL, &[f, rdi, rsi, rdx]);
    let r = ram(&fd);
    let mut trial = ParamTrial::new(Address::new(r, 0x10), 8, 3);
    assert!(fd.ancestor_op_use(8, rdx, call, &mut trial, 0, 0));
}

/// How the walk ends `rdx` reaches.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    Called,
    CalledAndStored,
    Returned,
}

/// Score `rdx` as the third argument of a call at 0x110, or as what the
/// RETURN there passes, after `sub rdx,rbx; jbe`.
fn scored_after_branch(then: Then) -> bool {
    let mut fd = build_fd();
    let s = sub(&mut fd);
    jbe(&mut fd, &s);
    if then == Then::CalledAndStored {
        let at = input(&mut fd, 0x48, 8);
        let spc = fd.new_constant(8, 0);
        op(&mut fd, s.bl, 0x108, OpCode::CPUI_STORE, &[spc, at, s.rdx]);
    }
    let r = ram(&fd);
    let (m, slot) = if then == Then::Returned {
        let zero = fd.new_constant(8, 0);
        (op(&mut fd, s.bl, 0x110, OpCode::CPUI_RETURN, &[zero, s.rdx]), 1)
    } else {
        let rdi = input(&mut fd, 0x38, 8);
        let rsi = input(&mut fd, 0x30, 8);
        let tgt = code(&mut fd, 0x4000);
        (op(&mut fd, s.bl, 0x110, OpCode::CPUI_CALL, &[tgt, rdi, rsi, s.rdx]), 3)
    };
    let mut trial = ParamTrial::new(Address::new(r, 0x10), 8, slot);
    fd.ancestor_op_use(8, s.rdx, m, &mut trial, 0, 0)
}

#[test]
fn the_walk_passes_an_argument_whose_own_flags_decide_a_branch() {
    assert!(scored_after_branch(Then::Called));
}

#[test]
fn the_walk_still_rejects_an_argument_the_function_also_stores() {
    assert!(!scored_after_branch(Then::CalledAndStored));
}

#[test]
fn a_returned_value_is_scored_as_before() {
    assert!(!scored_after_branch(Then::Returned));
}

#[test]
fn a_32_bit_sub_is_found_through_the_piece_heritage_rebuilds_rdx_from() {
    // rdx = zext(SUBPIECE(PIECE(SUBPIECE(old rdx, 4), edx - ecx), 0)), all at
    // the sub's address.
    let mut fd = build_fd();
    let bl = block(&mut fd);
    let old = input(&mut fd, 0x10, 8);
    let ecx = input(&mut fd, 0x08, 4);
    let four = fd.new_constant(4, 4);
    let hi_op = op(&mut fd, bl, 0x100, OpCode::CPUI_SUBPIECE, &[old, four]);
    let hi = out(&mut fd, hi_op, 0x14, 4);
    let zero4 = fd.new_constant(4, 0);
    let lo_old_op = op(&mut fd, bl, 0x100, OpCode::CPUI_SUBPIECE, &[old, zero4]);
    let lo_old = out(&mut fd, lo_old_op, 0x10, 4);
    let sub32 = op(&mut fd, bl, 0x100, OpCode::CPUI_INT_SUB, &[lo_old, ecx]);
    let edx = out(&mut fd, sub32, 0x10, 4);
    let piece = op(&mut fd, bl, 0x100, OpCode::CPUI_PIECE, &[hi, edx]);
    let whole = out(&mut fd, piece, 0x10, 8);
    let zero4b = fd.new_constant(4, 0);
    let lo_op = op(&mut fd, bl, 0x100, OpCode::CPUI_SUBPIECE, &[whole, zero4b]);
    let lo = out(&mut fd, lo_op, 0x10, 4);
    let ext = op(&mut fd, bl, 0x100, OpCode::CPUI_INT_ZEXT, &[lo]);
    let rdx = out(&mut fd, ext, 0x10, 8);
    let rdi = input(&mut fd, 0x38, 8);
    let f = code(&mut fd, 0x4000);
    let call = op(&mut fd, bl, 0x110, OpCode::CPUI_CALL, &[f, rdi, rdx]);
    assert_eq!(scored_def(&fd, rdx, call), Some(ext));
}

#[test]
fn an_or_tested_for_zero_is_still_a_use() {
    // `or ecx,eax; jne; ...; call`: x86 has no flags-only or, so a combined
    // test writes ecx whether or not the value is wanted.
    let mut fd = build_fd();
    let bl = block(&mut fd);
    let a = input(&mut fd, 0x8, 8);
    let b = input(&mut fd, 0x0, 8);
    let or = op(&mut fd, bl, 0x100, OpCode::CPUI_INT_OR, &[a, b]);
    let rcx = out(&mut fd, or, 0x10, 8);
    let zero = fd.new_constant(8, 0);
    let z = op(&mut fd, bl, 0x100, OpCode::CPUI_INT_EQUAL, &[rcx, zero]);
    let zf = out(&mut fd, z, 0x206, 1);
    let tgt = code(&mut fd, 0x140);
    op(&mut fd, bl, 0x104, OpCode::CPUI_CBRANCH, &[tgt, zf]);
    let rdi = input(&mut fd, 0x38, 8);
    let rsi = input(&mut fd, 0x30, 8);
    let f = code(&mut fd, 0x4000);
    let call = op(&mut fd, bl, 0x110, OpCode::CPUI_CALL, &[f, rdi, rsi, rcx]);
    assert_eq!(scored_def(&fd, rcx, call), None);
    let r = ram(&fd);
    let mut trial = ParamTrial::new(Address::new(r, 0x10), 8, 3);
    assert!(!fd.ancestor_op_use(8, rcx, call, &mut trial, 0, 0));
}

#[test]
fn a_loop_counter_its_own_sub_tests_is_still_a_use() {
    // loop: rdx = phi(n, rdx) - 1; jne loop; then call f(rdi, rsi, rdx).
    // The value goes round into its own sub, whose flags the loop tests again.
    let mut fd = build_fd();
    let (a, b, c) = (block(&mut fd), block(&mut fd), block(&mut fd));
    fd.bblocks_mut().add_edge(a, b);
    fd.bblocks_mut().add_edge(b, b);
    fd.bblocks_mut().add_edge(b, c);
    let n = input(&mut fd, 0x8, 8);
    let phi = op(&mut fd, b, 0x100, OpCode::CPUI_MULTIEQUAL, &[n, n]);
    let cur = out(&mut fd, phi, 0x10, 8);
    let one = fd.new_constant(8, 1);
    let dec = op(&mut fd, b, 0x100, OpCode::CPUI_INT_SUB, &[cur, one]);
    let rdx = out(&mut fd, dec, 0x10, 8);
    fd.op_set_input(phi, rdx, 1).unwrap();
    let zero = fd.new_constant(8, 0);
    let z = op(&mut fd, b, 0x100, OpCode::CPUI_INT_EQUAL, &[rdx, zero]);
    let zf = out(&mut fd, z, 0x206, 1);
    let nz = op(&mut fd, b, 0x104, OpCode::CPUI_BOOL_NEGATE, &[zf]);
    let cond = out(&mut fd, nz, 0x300, 1);
    let tgt = code(&mut fd, 0x100);
    op(&mut fd, b, 0x104, OpCode::CPUI_CBRANCH, &[tgt, cond]);
    let rdi = input(&mut fd, 0x38, 8);
    let rsi = input(&mut fd, 0x30, 8);
    let f = code(&mut fd, 0x4000);
    let call = op(&mut fd, c, 0x110, OpCode::CPUI_CALL, &[f, rdi, rsi, rdx]);
    assert!(decides_branch_only(&fd, z, rdx, dec));
    let r = ram(&fd);
    let mut trial = ParamTrial::new(Address::new(r, 0x10), 8, 3);
    assert!(!fd.ancestor_op_use(8, rdx, call, &mut trial, 0, 0));
}
