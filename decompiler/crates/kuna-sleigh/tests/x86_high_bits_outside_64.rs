//! VEX/EVEX register-extension bits outside 64-bit mode. The CPU ignores
//! VEX.B, EVEX.B, EVEX.R', bit 3 of a vvvv register and bit 7 of an is4
//! register there, and raises #UD on EVEX.V'=0. 64-bit mode keeps all of them.

use std::path::PathBuf;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::globalcontext::ContextInternal;
use kuna_sleigh::loadimage::LoadImage;
use kuna_sleigh::sleigh::Sleigh;
use kuna_sleigh::translate::{AssemblyEmit, PcodeEmit, Translate};

const BASE: u64 = 0x1000;

struct Bytes(Vec<u8>);

impl LoadImage for Bytes {
    fn get_file_name(&self) -> &str {
        "synthetic-x86-high-bits-outside-64"
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _: i64) {}
    fn load_fill(&mut self, out: &mut [u8], addr: &Address) -> KunaResult<()> {
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = addr
                .get_offset()
                .checked_sub(BASE)
                .and_then(|offset| self.0.get(offset as usize + i))
                .copied()
                .unwrap_or(0);
        }
        Ok(())
    }
}

type Op = (OpCode, Option<(String, u64, u32)>, Vec<(String, u64, u32)>);

#[derive(Default)]
struct Ops(Vec<Op>);

fn vn(v: &VarnodeData) -> (String, u64, u32) {
    (v.space.as_ref().map(|s| s.get_name().to_string()).unwrap_or_default(), v.offset, v.size)
}

impl PcodeEmit for Ops {
    fn dump(&mut self, _: &Address, code: OpCode, out: Option<&VarnodeData>, ins: &[VarnodeData]) {
        self.0.push((code, out.map(vn), ins.iter().map(vn).collect()));
    }
}

#[derive(Default)]
struct Text(String);

impl AssemblyEmit for Text {
    fn dump(&mut self, _: &Address, mnemonic: &str, body: &str) {
        self.0 = format!("{mnemonic} {}", body.trim()).trim_end().to_string();
    }
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    /// x86-64 in 64-bit mode.
    Long,
    /// x86-64 in compatibility mode (`x86:LE:64:compat32`).
    Compat,
    /// 32-bit x86.
    Legacy,
}

/// The length, text and p-code of one instruction, or None when it does not decode.
fn decode(mode: Mode, bytes: &[u8]) -> Option<(i32, String, Vec<Op>)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = if matches!(mode, Mode::Legacy) { "x86.sla" } else { "x86-64.sla" };
    let sla = std::fs::read(root.join("specs/Ghidra/Processors/x86/data/languages").join(sla)).unwrap();
    let mut sleigh = Sleigh::new(Box::new(Bytes(bytes.to_vec())), Box::new(ContextInternal::new()));
    sleigh.initialize_from_sla(&sla).unwrap();
    sleigh.set_context_default("addrsize", if matches!(mode, Mode::Long) { 2 } else { 1 });
    sleigh.set_context_default("opsize", 1);
    match mode {
        Mode::Long => sleigh.set_context_default("longMode", 1),
        Mode::Compat => sleigh.set_context_default("longMode", 0),
        Mode::Legacy => {}
    }
    let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
    let addr = Address::new(ram, BASE);
    let mut ops = Ops::default();
    let mut text = Text::default();
    let length = sleigh.one_instruction_with_assembly(&mut ops, &mut text, &addr).ok()?;
    Some((length, text.0, ops.0))
}

/// `variant` decodes in `mode` to the same length, text and p-code as `neutral`, which decodes to `text`.
fn check_same(mode: Mode, neutral: &[u8], variant: &[u8], text: &str) {
    let a = decode(mode, neutral).unwrap_or_else(|| panic!("{mode:?} {neutral:02x?} does not decode"));
    assert_eq!((a.0 as usize, a.1.as_str()), (neutral.len(), text), "{mode:?} {neutral:02x?}");
    let b = decode(mode, variant).unwrap_or_else(|| panic!("{mode:?} {variant:02x?} does not decode"));
    assert_eq!((b.0, &b.1), (a.0, &a.1), "{mode:?} {variant:02x?}");
    assert_eq!(b.2, a.2, "{mode:?} {variant:02x?}: p-code differs from {neutral:02x?}");
}

fn text(mode: Mode, bytes: &[u8]) -> Option<String> {
    decode(mode, bytes).map(|d| d.1)
}

#[test]
fn vex_b_and_vvvv_bit_3_are_ignored_outside_64_bit_mode() {
    for mode in [Mode::Legacy, Mode::Compat] {
        // VEX.B clear in byte 1 (0xe1 -> 0xc1): r/m register and memory base
        check_same(mode, &[0xc4, 0xe1, 0x79, 0x6e, 0xc9], &[0xc4, 0xc1, 0x79, 0x6e, 0xc9], "VMOVD XMM1, ECX");
        check_same(mode, &[0xc4, 0xe1, 0x79, 0x6e, 0x09], &[0xc4, 0xc1, 0x79, 0x6e, 0x09], "VMOVD XMM1, dword ptr [ECX]");
        check_same(mode, &[0xc4, 0xe1, 0x69, 0xfe, 0xcb], &[0xc4, 0xc1, 0x69, 0xfe, 0xcb], "VPADDD XMM1, XMM2, XMM3");
        check_same(mode, &[0xc4, 0xe2, 0x68, 0xf2, 0xcb], &[0xc4, 0xc2, 0x68, 0xf2, 0xcb], "ANDN ECX, EDX, EBX");
        // vvvv bit 3 clear in byte 2 (stored inverted): XMM, GPR, mask and VSIB-mask registers
        check_same(mode, &[0xc4, 0xe1, 0x69, 0xfe, 0xcb], &[0xc4, 0xe1, 0x29, 0xfe, 0xcb], "VPADDD XMM1, XMM2, XMM3");
        check_same(mode, &[0xc4, 0xe1, 0x55, 0xfe, 0xe6], &[0xc4, 0xe1, 0x15, 0xfe, 0xe6], "VPADDD YMM4, YMM5, YMM6");
        check_same(mode, &[0xc4, 0xe2, 0x68, 0xf2, 0xcb], &[0xc4, 0xe2, 0x28, 0xf2, 0xcb], "ANDN ECX, EDX, EBX");
        check_same(mode, &[0xc4, 0xe2, 0x69, 0xf7, 0xcb], &[0xc4, 0xe2, 0x29, 0xf7, 0xcb], "SHLX ECX, EBX, EDX");
        check_same(mode, &[0xc4, 0xe2, 0x68, 0xf3, 0xcb], &[0xc4, 0xe2, 0x28, 0xf3, 0xcb], "BLSR EDX, EBX");
        check_same(mode, &[0xc4, 0xe1, 0x74, 0x41, 0xd1], &[0xc4, 0xe1, 0x34, 0x41, 0xd1], "KANDW K2, K1, K1");
        check_same(mode, &[0xc4, 0xe2, 0x61, 0x90, 0x0c, 0x90], &[0xc4, 0xe2, 0x21, 0x90, 0x0c, 0x90], "VPGATHERDD XMM1, dword ptr [EAX + XMM2*0x4], XMM3");
        // is4 imm8[7]
        check_same(mode, &[0xc4, 0xe3, 0x69, 0x4c, 0xcb, 0x40], &[0xc4, 0xe3, 0x69, 0x4c, 0xcb, 0xc0], "VPBLENDVB XMM1, XMM2, XMM3, XMM4");
        check_same(mode, &[0xc4, 0xe3, 0x6d, 0x4b, 0xcb, 0x40], &[0xc4, 0xe3, 0x6d, 0x4b, 0xcb, 0xc0], "VBLENDVPD YMM1, YMM2, YMM3, YMM4");
    }
}

#[test]
fn evex_b_r_prime_and_vvvv_bit_3_are_ignored_outside_64_bit_mode() {
    for mode in [Mode::Legacy, Mode::Compat] {
        let add = [0x62, 0xf1, 0x6d, 0x48, 0xfe, 0xcb];
        check_same(mode, &add, &[0x62, 0xd1, 0x6d, 0x48, 0xfe, 0xcb], "VPADDD ZMM1, ZMM2, ZMM3");
        check_same(mode, &add, &[0x62, 0xe1, 0x6d, 0x48, 0xfe, 0xcb], "VPADDD ZMM1, ZMM2, ZMM3");
        check_same(mode, &add, &[0x62, 0xf1, 0x2d, 0x48, 0xfe, 0xcb], "VPADDD ZMM1, ZMM2, ZMM3");
        check_same(mode, &add, &[0x62, 0xc1, 0x2d, 0x48, 0xfe, 0xcb], "VPADDD ZMM1, ZMM2, ZMM3");
        let mov = [0x62, 0xf1, 0x7d, 0x08, 0x6e, 0xc9];
        check_same(mode, &mov, &[0x62, 0xd1, 0x7d, 0x08, 0x6e, 0xc9], "VMOVD XMM1, ECX");
        check_same(mode, &mov, &[0x62, 0xe1, 0x7d, 0x08, 0x6e, 0xc9], "VMOVD XMM1, ECX");
        check_same(mode, &[0x62, 0xf1, 0x7d, 0x08, 0x6e, 0x09], &[0x62, 0xd1, 0x7d, 0x08, 0x6e, 0x09], "VMOVD XMM1, dword ptr [ECX]");
        check_same(mode, &[0x62, 0xf1, 0x7e, 0x08, 0x2a, 0xc9], &[0x62, 0xf1, 0x3e, 0x08, 0x2a, 0xc9], "VCVTSI2SS XMM1, XMM0, ECX");
        check_same(mode, &[0x62, 0xf1, 0x6d, 0x08, 0x76, 0xd3], &[0x62, 0xf1, 0x2d, 0x08, 0x76, 0xd3], "VPCMPEQD K2 , XMM2, XMM3");
        check_same(mode, &[0x62, 0xf3, 0x7d, 0x48, 0x39, 0xcb, 0x01], &[0x62, 0xe3, 0x7d, 0x48, 0x39, 0xcb, 0x01], "VEXTRACTI32x4 XMM3, ZMM1, 0x1");
    }
}

#[test]
fn evex_v_prime_clear_is_undefined_outside_64_bit_mode() {
    for bytes in [
        &[0x62, 0xf1, 0x6d, 0x00, 0xfe, 0xcb][..],
        &[0x62, 0xf1, 0x6d, 0x40, 0xfe, 0xcb],
        &[0x62, 0xf1, 0x7d, 0x00, 0x6e, 0xc9],
        &[0x62, 0xf1, 0x7d, 0x40, 0x6f, 0xca],
        &[0x62, 0xf2, 0x7d, 0x41, 0x90, 0x0c, 0x90],
    ] {
        for mode in [Mode::Legacy, Mode::Compat] {
            assert!(decode(mode, bytes).is_none(), "{mode:?} {bytes:02x?} decodes");
        }
        assert!(decode(Mode::Long, bytes).is_some(), "Long {bytes:02x?} does not decode");
    }
}

#[test]
fn the_same_bits_select_high_registers_in_64_bit_mode() {
    let m = Mode::Long;
    assert_eq!(text(m, &[0xc4, 0xc1, 0x79, 0x6e, 0xc9]).unwrap(), "VMOVD XMM1, R9D");
    assert_eq!(text(m, &[0xc4, 0xe1, 0x29, 0xfe, 0xcb]).unwrap(), "VPADDD XMM1, XMM10, XMM3");
    assert_eq!(text(m, &[0xc4, 0xe2, 0x28, 0xf2, 0xcb]).unwrap(), "ANDN ECX, R10D, EBX");
    assert_eq!(text(m, &[0xc4, 0xe3, 0x69, 0x4c, 0xcb, 0xc0]).unwrap(), "VPBLENDVB XMM1, XMM2, XMM3, XMM12");
    assert_eq!(text(m, &[0x62, 0xe1, 0x6d, 0x48, 0xfe, 0xcb]).unwrap(), "VPADDD ZMM17, ZMM2, ZMM3");
    assert_eq!(text(m, &[0x62, 0xd1, 0x6d, 0x48, 0xfe, 0xcb]).unwrap(), "VPADDD ZMM1, ZMM2, ZMM11");
    assert_eq!(text(m, &[0x62, 0xf1, 0x6d, 0x40, 0xfe, 0xcb]).unwrap(), "VPADDD ZMM1, ZMM18, ZMM3");
}
