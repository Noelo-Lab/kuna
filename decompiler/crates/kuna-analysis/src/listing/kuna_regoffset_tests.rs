use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use super::{is_offset, Site};
use crate::listing::xrefs::FullOp;

struct Spaces {
    reg: Rc<AddrSpace>,
    konst: Rc<AddrSpace>,
    uniq: Rc<AddrSpace>,
}

fn spaces() -> Spaces {
    Spaces {
        reg: Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR)),
        konst: Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_CONSTANT)),
        uniq: Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_INTERNAL)),
    }
}

fn vn(space: &Rc<AddrSpace>, offset: u64) -> VarnodeData {
    VarnodeData { space: Some(Rc::clone(space)), offset, size: 4 }
}

fn op(opcode: OpCode, out: Option<VarnodeData>, ins: Vec<VarnodeData>) -> FullOp {
    FullOp { opcode, out, ins }
}

const R3: u64 = 0xc;
const AT: u64 = 0x10440;

/// `lhz r3,D(base)`: the sum, the load, the extension.
fn lhz(s: &Spaces, base: VarnodeData, d: u64) -> Vec<FullOp> {
    let (ea, word) = (vn(&s.uniq, 0x19c00), vn(&s.uniq, 0x52200));
    vec![
        op(OpCode::CPUI_INT_ADD, Some(ea.clone()), vec![base, vn(&s.konst, d)]),
        op(OpCode::CPUI_LOAD, Some(word.clone()), vec![vn(&s.konst, 3), ea]),
        op(OpCode::CPUI_INT_ZEXT, Some(vn(&s.reg, R3)), vec![word]),
    ]
}

#[test]
fn a_displacement_from_a_register_is_an_offset_in_a_narrow_instruction() {
    let s = spaces();
    let ops = lhz(&s, vn(&s.reg, R3), 0x3268);
    assert!(is_offset(&ops, 0x3268, &Site { vma: AT, zeros: &[], displacements: true }), "lhz r3,0x3268(r3)");
    assert!(!is_offset(&ops, 0x3268, &Site { vma: AT, zeros: &[], displacements: false }), "an instruction long enough to hold an address");
}

/// MIPS `lhu v0,0x3268(a0)` copies the sum into a second temporary, itself
/// written once before, and loads through that; with registers wider than
/// addresses it truncates the sum instead.
#[test]
fn a_displacement_read_through_a_copied_temporary_is_an_offset() {
    let s = spaces();
    let (sum, ea, word) = (vn(&s.uniq, 0x200), vn(&s.uniq, 0x300), vn(&s.uniq, 0x6600));
    let ops = [
        op(OpCode::CPUI_INT_ADD, Some(sum.clone()), vec![vn(&s.reg, 0x10), vn(&s.konst, 0x3268)]),
        op(OpCode::CPUI_COPY, Some(ea.clone()), vec![vn(&s.konst, 0)]),
        op(OpCode::CPUI_COPY, Some(ea.clone()), vec![sum]),
        op(OpCode::CPUI_LOAD, Some(word.clone()), vec![vn(&s.konst, 3), ea]),
        op(OpCode::CPUI_INT_ZEXT, Some(vn(&s.reg, R3)), vec![word]),
    ];
    assert!(is_offset(&ops, 0x3268, &Site { vma: AT, zeros: &[], displacements: true }));
    let (sum, ea, word) = (VarnodeData { size: 8, ..vn(&s.uniq, 0x200) }, vn(&s.uniq, 0x300), vn(&s.uniq, 0x6600));
    let narrowed = [
        op(OpCode::CPUI_INT_ADD, Some(sum.clone()), vec![VarnodeData { size: 8, ..vn(&s.reg, 0x20) }, vn(&s.konst, 0x3268)]),
        op(OpCode::CPUI_SUBPIECE, Some(ea.clone()), vec![sum, vn(&s.konst, 0)]),
        op(OpCode::CPUI_LOAD, Some(word.clone()), vec![vn(&s.konst, 3), ea]),
        op(OpCode::CPUI_INT_ZEXT, Some(VarnodeData { size: 8, ..vn(&s.reg, R3) }), vec![word]),
    ];
    assert!(is_offset(&narrowed, 0x3268, &Site { vma: AT, zeros: &[], displacements: true }));
}

#[test]
fn a_displacement_from_a_known_zero_is_an_address() {
    let s = spaces();
    assert!(!is_offset(&lhz(&s, vn(&s.konst, 0), 0x3268), 0x3268, &Site { vma: AT, zeros: &[], displacements: true }), "lhz r3,0x3268(0)");
    let zero = vn(&s.uniq, 0x100);
    let mut ops = vec![op(OpCode::CPUI_COPY, Some(zero.clone()), vec![vn(&s.konst, 0)])];
    ops.extend(lhz(&s, zero, 0x3268));
    assert!(!is_offset(&ops, 0x3268, &Site { vma: AT, zeros: &[], displacements: true }), "a base the instruction set to zero");
}

#[test]
fn a_displacement_from_a_zero_register_is_an_address() {
    let s = spaces();
    let zero = VarnodeData { space: Some(Rc::clone(&s.reg)), offset: 0, size: 8 };
    let low_half = vn(&s.reg, 4);
    let site = |zeros| Site { vma: AT, zeros, displacements: true };
    let zeros = [zero.clone()];
    assert!(!is_offset(&lhz(&s, low_half.clone(), 0x3268), 0x3268, &site(&zeros)), "lhu v0,0x3268(zero)");
    assert!(is_offset(&lhz(&s, low_half, 0x3268), 0x3268, &site(&[])), "the same register on a machine without one");
    assert!(is_offset(&lhz(&s, vn(&s.reg, 8), 0x3268), 0x3268, &site(&zeros)), "another register");
}

#[test]
fn the_instructions_own_address_in_a_sum_is_the_pc() {
    let s = spaces();
    let (pc, ea) = (vn(&s.uniq, 0x2f00), vn(&s.uniq, 0x10900));
    let ops = [
        op(OpCode::CPUI_INT_ADD, Some(pc.clone()), vec![vn(&s.konst, AT), vn(&s.konst, 8)]),
        op(OpCode::CPUI_INT_ADD, Some(ea.clone()), vec![pc, vn(&s.reg, 0x20)]),
        op(OpCode::CPUI_LOAD, Some(vn(&s.reg, 0x20)), vec![vn(&s.konst, 3), ea]),
    ];
    assert!(is_offset(&ops, AT, &Site { vma: AT, zeros: &[], displacements: false }), "ldr r0,[pc,r0] names itself");
    assert!(!is_offset(&ops, AT, &Site { vma: AT + 4, zeros: &[], displacements: false }), "the same constant in another instruction");
    let auipc = [op(OpCode::CPUI_INT_ADD, Some(vn(&s.reg, 0x2028)), vec![vn(&s.konst, AT), vn(&s.konst, 0x2000)])];
    assert!(is_offset(&auipc, 0x2000, &Site { vma: AT, zeros: &[], displacements: false }), "auipc's displacement");
    assert!(!is_offset(&auipc, 0x2000, &Site { vma: 0, zeros: &[], displacements: false }), "an instruction at 0 adds to a zero, not to the PC");
    let here = [op(OpCode::CPUI_INT_ADD, Some(vn(&s.reg, 0x2028)), vec![vn(&s.konst, 0), vn(&s.konst, AT)])];
    assert!(!is_offset(&here, AT, &Site { vma: AT, zeros: &[], displacements: false }), "auipc a0,0 forms its own address");
    let page = vn(&s.uniq, 0xe00);
    let shifted = [
        op(OpCode::CPUI_INT_LEFT, Some(page.clone()), vec![vn(&s.konst, 3), vn(&s.konst, 12)]),
        op(OpCode::CPUI_INT_ADD, Some(vn(&s.reg, 0x2030)), vec![page, vn(&s.konst, AT)]),
    ];
    assert!(is_offset(&shifted, AT, &Site { vma: AT, zeros: &[], displacements: false }), "auipc as RISC-V lifts it");
    let page = vn(&s.uniq, 0xe00);
    let unshifted = [
        op(OpCode::CPUI_INT_LEFT, Some(page.clone()), vec![vn(&s.konst, 0), vn(&s.konst, 12)]),
        op(OpCode::CPUI_INT_ADD, Some(vn(&s.reg, 0x2030)), vec![page, vn(&s.konst, AT)]),
    ];
    assert!(!is_offset(&unshifted, AT, &Site { vma: AT, zeros: &[], displacements: false }), "auipc a0,0 as RISC-V lifts it");
}

#[test]
fn the_flags_and_the_carry_of_an_added_immediate_are_the_same_use() {
    let s = spaces();
    let r0 = || vn(&s.reg, 0x20);
    let imm = || vn(&s.konst, 0x3000);
    let shifted = vn(&s.uniq, 0x5d00);
    let a32 = [
        op(OpCode::CPUI_INT_RIGHT, Some(shifted), vec![imm(), vn(&s.konst, 0x1f)]),
        op(OpCode::CPUI_INT_CARRY, Some(vn(&s.reg, 0x66)), vec![r0(), imm()]),
        op(OpCode::CPUI_INT_ADD, Some(r0()), vec![r0(), imm()]),
    ];
    assert!(is_offset(&a32, 0x3000, &Site { vma: AT, zeros: &[], displacements: true }), "adds r0,r0,#0x3000");
    let tmp = vn(&s.uniq, 0x13ec00);
    let thumb = [
        op(OpCode::CPUI_COPY, Some(tmp.clone()), vec![imm()]),
        op(OpCode::CPUI_INT_RIGHT, Some(vn(&s.uniq, 0x13ee00)), vec![tmp.clone(), vn(&s.konst, 0x1f)]),
        op(OpCode::CPUI_INT_SCARRY, Some(vn(&s.reg, 0x67)), vec![r0(), tmp.clone()]),
        op(OpCode::CPUI_INT_ADD, Some(r0()), vec![r0(), tmp.clone()]),
    ];
    assert!(is_offset(&thumb, 0x3000, &Site { vma: AT, zeros: &[], displacements: true }), "add.w r0,r0,#0x3000 through a temporary");
    let sub = [op(OpCode::CPUI_INT_SUB, Some(r0()), vec![r0(), imm()])];
    assert!(is_offset(&sub, 0x3000, &Site { vma: AT, zeros: &[], displacements: true }), "sub r0,r0,#0x3000");
    let rsb = [op(OpCode::CPUI_INT_SUB, Some(r0()), vec![imm(), r0()])];
    assert!(!is_offset(&rsb, 0x3000, &Site { vma: AT, zeros: &[], displacements: true }), "a register subtracted from the constant");
}

#[test]
fn a_constant_also_used_whole_stays_a_reference() {
    let s = spaces();
    let r3 = || vn(&s.reg, R3);
    let li = [op(OpCode::CPUI_COPY, Some(r3()), vec![vn(&s.konst, 0x3268)])];
    assert!(!is_offset(&li, 0x3268, &Site { vma: AT, zeros: &[], displacements: true }), "li r3,0x3268");
    let mut both = lhz(&s, r3(), 0x3268);
    both.push(op(OpCode::CPUI_COPY, Some(vn(&s.reg, 0x10)), vec![vn(&s.konst, 0x3268)]));
    assert!(!is_offset(&both, 0x3268, &Site { vma: AT, zeros: &[], displacements: true }), "added to a register and moved whole");
    let tmp = vn(&s.uniq, 0x2c600);
    let cmp = [
        op(OpCode::CPUI_COPY, Some(tmp.clone()), vec![vn(&s.konst, 0x3268)]),
        op(OpCode::CPUI_INT_LESS, Some(vn(&s.uniq, 0x2c700)), vec![r3(), tmp]),
    ];
    assert!(!is_offset(&cmp, 0x3268, &Site { vma: AT, zeros: &[], displacements: true }), "cmplwi r3,0x3268");
    let ori = [op(OpCode::CPUI_INT_OR, Some(r3()), vec![r3(), vn(&s.konst, 0x3268)])];
    assert!(!is_offset(&ori, 0x3268, &Site { vma: AT, zeros: &[], displacements: true }), "ori r3,r3,0x3268");
    let reused = vn(&s.uniq, 0x100);
    let rewritten = [
        op(OpCode::CPUI_COPY, Some(reused.clone()), vec![vn(&s.konst, 0x3268)]),
        op(OpCode::CPUI_INT_ADD, Some(r3()), vec![r3(), reused.clone()]),
        op(OpCode::CPUI_COPY, Some(reused.clone()), vec![vn(&s.reg, 0x10)]),
        op(OpCode::CPUI_COPY, Some(vn(&s.reg, 0x14)), vec![reused]),
    ];
    assert!(is_offset(&rewritten, 0x3268, &Site { vma: AT, zeros: &[], displacements: true }), "a temporary written again no longer carries it");
}

#[test]
fn a_sum_only_its_flags_read_is_a_comparison() {
    let s = spaces();
    let r0 = || vn(&s.reg, 0x20);
    let imm = || vn(&s.konst, 0x3000);
    let flag = |offset| VarnodeData { space: Some(Rc::clone(&s.reg)), offset, size: 1 };
    let here = Site { vma: AT, zeros: &[], displacements: true };
    let diff = vn(&s.uniq, 0xa5400);
    let cmp = [
        op(OpCode::CPUI_INT_LESSEQUAL, Some(flag(0x66)), vec![imm(), r0()]),
        op(OpCode::CPUI_INT_SUB, Some(diff.clone()), vec![r0(), imm()]),
        op(OpCode::CPUI_INT_SLESS, Some(flag(0x64)), vec![diff.clone(), vn(&s.konst, 0)]),
    ];
    assert!(!is_offset(&cmp, 0x3000, &here), "cmp r0,#0x3000");
    let subs = [
        op(OpCode::CPUI_INT_LESSEQUAL, Some(flag(0x66)), vec![imm(), r0()]),
        op(OpCode::CPUI_INT_SBORROW, Some(flag(0x67)), vec![r0(), imm()]),
        op(OpCode::CPUI_INT_SUB, Some(diff.clone()), vec![r0(), imm()]),
        op(OpCode::CPUI_COPY, Some(r0()), vec![diff]),
    ];
    assert!(is_offset(&subs, 0x3000, &here), "subs r0,r0,#0x3000 as A32 and AArch64 lift it");
}

#[test]
fn a_copy_of_its_own_address_by_a_call_is_the_link() {
    let s = spaces();
    let o7 = vn(&s.reg, 0x3c);
    let here = Site { vma: AT, zeros: &[], displacements: false };
    let call = [
        op(OpCode::CPUI_COPY, Some(o7.clone()), vec![vn(&s.konst, AT)]),
        op(OpCode::CPUI_CALL, None, vec![vn(&s.reg, 0x2000)]),
    ];
    assert!(is_offset(&call, AT, &here), "SPARC call f: o7 = inst_start");
    let adr = [op(OpCode::CPUI_COPY, Some(o7), vec![vn(&s.konst, AT)])];
    assert!(!is_offset(&adr, AT, &here), "adr x0,. forms its own address");
}
