//! x86 decode of two families:
//! - EVEX disp8*N for the AVX512-FP16 forms (16-bit broadcast, scalar and
//!   quarter tuples), `VCVT(T)SS2(U)SI`, `VPCOMPRESSB/W`, `VPEXPANDB/W` and
//!   `VPMOVSX/ZX BD/BQ/WQ`;
//! - the GPR-size VEX/EVEX forms whose W the CPU ignores outside 64-bit mode
//!   (BMI1/BMI2, `KMOVD`, `VMOVD`, `VCVT*SI*`, `VPBROADCASTD` from a GPR),
//!   which decode as their W0 twins there and keep W1 = 64-bit in long mode.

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
        "synthetic-x86-gpr-w-fp16-disp8"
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

/// In 64-bit mode the whole encoding decodes to `text`, and its address adds `disp`.
fn check_disp(bytes: &[u8], text: &str, disp: u64) {
    let (length, asm, ops) = decode(Mode::Long, bytes).unwrap_or_else(|| panic!("{bytes:02x?} does not decode"));
    assert_eq!(length as usize, bytes.len(), "{bytes:02x?}");
    assert_eq!(asm, text, "{bytes:02x?}");
    let adds: Vec<u64> = ops
        .iter()
        .filter(|(op, _, ins)| *op == OpCode::CPUI_INT_ADD && ins[1].0 == "const")
        .map(|(_, _, ins)| ins[1].1)
        .collect();
    assert!(adds.contains(&disp), "{text}: {ops:?}");
}

/// The W0 encoding decodes to `text`, and the same bytes with VEX.W or
/// EVEX.W set decode to the same instruction and p-code.
fn check_w_ignored(mode: Mode, w0: &[u8], text: &str) {
    let mut w1 = w0.to_vec();
    match w0[0] {
        0xc4 | 0x62 => w1[2] |= 0x80,
        _ => panic!("not a VEX3 or EVEX encoding: {w0:02x?}"),
    }
    let a = decode(mode, w0).unwrap_or_else(|| panic!("{mode:?} {w0:02x?} does not decode"));
    assert_eq!(a.0 as usize, w0.len(), "{mode:?} {w0:02x?}");
    assert_eq!(a.1, text, "{mode:?} {w0:02x?}");
    let b = decode(mode, &w1).unwrap_or_else(|| panic!("{mode:?} W1 {w1:02x?} does not decode"));
    assert_eq!((b.0, &b.1), (a.0, &a.1), "{mode:?} W1 {w1:02x?}");
    assert_eq!(b.2, a.2, "{mode:?} W1 {w1:02x?}: p-code differs from W0");
}

#[test]
fn fp16_forms_scale_disp8_by_their_tuple() {
    // vaddsh 6(%rdi),%xmm0,%xmm0: scalar, N=2
    check_disp(&[0x62, 0xf5, 0x7e, 0x08, 0x58, 0x47, 0x03], "VADDSH XMM0 , XMM0, word ptr [RDI + 0x6]", 6);
    // vmulph 10(%rsi){1to32},%zmm0,%zmm0: Full with a 16-bit broadcast, N=2
    check_disp(&[0x62, 0xf5, 0x7c, 0x58, 0x59, 0x46, 0x05], "VMULPH ZMM0, ZMM0, word ptr [RSI + 0xa]", 10);
    // vcvtph2psx: Half, N=2 under EVEX.b and VL/2 without
    check_disp(&[0x62, 0xf6, 0x7d, 0x18, 0x13, 0x4e, 0x03], "VCVTPH2PSX XMM1, word ptr [RSI + 0x6]", 6);
    check_disp(&[0x62, 0xf6, 0x7d, 0x28, 0x13, 0x4e, 0x03], "VCVTPH2PSX YMM1, xmmword ptr [RSI + 0x30]", 0x30);
    // vcvtph2pd: Quarter, N=4/8/16 by vector length and 2 under EVEX.b
    check_disp(&[0x62, 0xf5, 0x7c, 0x08, 0x5a, 0x4e, 0x03], "VCVTPH2PD XMM1, dword ptr [RSI + 0xc]", 0xc);
    check_disp(&[0x62, 0xf5, 0x7c, 0x28, 0x5a, 0x4e, 0x03], "VCVTPH2PD YMM1, qword ptr [RSI + 0x18]", 0x18);
    check_disp(&[0x62, 0xf5, 0x7c, 0x48, 0x5a, 0x4e, 0x03], "VCVTPH2PD ZMM1, xmmword ptr [RSI + 0x30]", 0x30);
    check_disp(&[0x62, 0xf5, 0x7c, 0x18, 0x5a, 0x4e, 0x03], "VCVTPH2PD XMM1, word ptr [RSI + 0x6]", 6);
    // scalar operands of 32 and 64 bits, and the GPR source of vcvtsi2sh
    check_disp(&[0x62, 0xf6, 0x7e, 0x08, 0x57, 0x4e, 0x03], "VFMADDCSH XMM1, XMM0, dword ptr [RSI + 0xc]", 0xc);
    check_disp(&[0x62, 0xf5, 0xff, 0x08, 0x5a, 0x4e, 0x03], "VCVTSD2SH XMM1, XMM0, qword ptr [RSI + 0x18]", 0x18);
    check_disp(&[0x62, 0xf5, 0x7e, 0x08, 0x2a, 0x4e, 0x03], "VCVTSI2SH XMM1, XMM0, dword ptr [RSI + 0xc]", 0xc);
    check_disp(&[0x62, 0xf5, 0xfe, 0x08, 0x2a, 0x4e, 0x03], "VCVTSI2SH XMM1, XMM0, qword ptr [RSI + 0x18]", 0x18);
    check_disp(&[0x62, 0xf5, 0x7d, 0x08, 0x6e, 0x4e, 0x03], "VMOVW XMM1, word ptr [RSI + 0x6]", 6);
}

#[test]
fn other_evex_forms_scale_disp8_by_their_tuple() {
    // vcvtss2si / vcvttss2usi read a float for either W: N=4
    check_disp(&[0x62, 0xf1, 0xfe, 0x08, 0x2d, 0x4e, 0x03], "VCVTSS2SI RCX, dword ptr [RSI + 0xc]", 0xc);
    check_disp(&[0x62, 0xf1, 0x7e, 0x08, 0x2d, 0x4e, 0x03], "VCVTSS2SI ECX, dword ptr [RSI + 0xc]", 0xc);
    check_disp(&[0x62, 0xf1, 0xfe, 0x08, 0x78, 0x4e, 0x03], "VCVTTSS2USI RCX, dword ptr [RSI + 0xc]", 0xc);
    // vpcompress/vpexpand scale by the element: N=1 for bytes, 2 for words
    check_disp(&[0x62, 0xf2, 0x7d, 0x08, 0x63, 0x4e, 0x03], "VPCOMPRESSB xmmword ptr [RSI + 0x3], XMM1", 3);
    check_disp(&[0x62, 0xf2, 0xfd, 0x08, 0x63, 0x4e, 0x03], "VPCOMPRESSW xmmword ptr [RSI + 0x6], XMM1", 6);
    check_disp(&[0x62, 0xf2, 0x7d, 0x08, 0x62, 0x4e, 0x03], "VPEXPANDB XMM1, xmmword ptr [RSI + 0x3]", 3);
    check_disp(&[0x62, 0xf2, 0xfd, 0x08, 0x62, 0x4e, 0x03], "VPEXPANDW XMM1, xmmword ptr [RSI + 0x6]", 6);
    // vpmovzxbd and vpmovsxwq read a quarter vector, vpmovsxbq an eighth
    check_disp(&[0x62, 0xf2, 0x7d, 0x48, 0x31, 0x4e, 0x03], "VPMOVZXBD ZMM1, xmmword ptr [RSI + 0x30]", 0x30);
    check_disp(&[0x62, 0xf2, 0x7d, 0x08, 0x31, 0x4e, 0x03], "VPMOVZXBD XMM1, dword ptr [RSI + 0xc]", 0xc);
    check_disp(&[0x62, 0xf2, 0x7d, 0x28, 0x24, 0x4e, 0x03], "VPMOVSXWQ YMM1, qword ptr [RSI + 0x18]", 0x18);
    check_disp(&[0x62, 0xf2, 0x7d, 0x48, 0x22, 0x4e, 0x03], "VPMOVSXBQ ZMM1, qword ptr [RSI + 0x18]", 0x18);
    check_disp(&[0x62, 0xf2, 0x7d, 0x08, 0x22, 0x4e, 0x03], "VPMOVSXBQ XMM1, word ptr [RSI + 0x6]", 6);
    // the 32- and 64-bit broadcasts keep N=4 and N=8
    check_disp(&[0x62, 0xf1, 0x7c, 0x18, 0x58, 0x4e, 0x03], "VADDPS XMM1, XMM0, dword ptr [RSI + 0xc]", 0xc);
    check_disp(&[0x62, 0xf1, 0xfd, 0x18, 0x58, 0x4e, 0x03], "VADDPD XMM1, XMM0, qword ptr [RSI + 0x18]", 0x18);
    check_disp(&[0x62, 0xf1, 0x7c, 0x18, 0x5a, 0x4e, 0x03], "VCVTPS2PD XMM1, dword ptr [RSI + 0xc]", 0xc);
}

#[test]
fn gpr_forms_ignore_w_outside_64_bit_mode() {
    for mode in [Mode::Legacy, Mode::Compat] {
        // BMI1 and BMI2
        check_w_ignored(mode, &[0xc4, 0xe2, 0x68, 0xf2, 0xc8], "ANDN ECX, EDX, EAX");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x68, 0xf7, 0xc8], "BEXTR ECX, EAX, EDX");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x68, 0xf3, 0xd8], "BLSI EDX, EAX");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x68, 0xf3, 0xd0], "BLSMSK EDX, EAX");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x68, 0xf3, 0xc8], "BLSR EDX, EAX");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x68, 0xf5, 0xc8], "BZHI ECX, EAX, EDX");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x6b, 0xf6, 0xc8], "MULX ECX, EDX, EAX");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x6b, 0xf5, 0xc8], "PDEP ECX, EDX, EAX");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x6a, 0xf5, 0xc8], "PEXT ECX, EDX, EAX");
        check_w_ignored(mode, &[0xc4, 0xe3, 0x7b, 0xf0, 0xc8, 0x05], "RORX ECX, EAX, 0x5");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x6a, 0xf7, 0xc8], "SARX ECX, EAX, EDX");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x69, 0xf7, 0xc8], "SHLX ECX, EAX, EDX");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x6b, 0xf7, 0xc8], "SHRX ECX, EAX, EDX");
        check_w_ignored(mode, &[0xc4, 0xe2, 0x69, 0xf7, 0x4e, 0x03], "SHLX ECX, dword ptr [ESI + 0x3], EDX");
        // VEX mask and vector moves and conversions
        check_w_ignored(mode, &[0xc4, 0xe1, 0x7b, 0x92, 0xc8], "KMOVD K1, EAX");
        check_w_ignored(mode, &[0xc4, 0xe1, 0x7b, 0x93, 0xc8], "KMOVD ECX, K0");
        check_w_ignored(mode, &[0xc4, 0xe1, 0x79, 0x6e, 0xc8], "VMOVD XMM1, EAX");
        check_w_ignored(mode, &[0xc4, 0xe1, 0x79, 0x7e, 0xc8], "VMOVD EAX, XMM1");
        check_w_ignored(mode, &[0xc4, 0xe1, 0x79, 0x6e, 0x4e, 0x03], "VMOVD XMM1, dword ptr [ESI + 0x3]");
        check_w_ignored(mode, &[0xc4, 0xe1, 0x6b, 0x2a, 0xc8], "VCVTSI2SD XMM1, XMM2, EAX");
        check_w_ignored(mode, &[0xc4, 0xe1, 0x6a, 0x2a, 0xc8], "VCVTSI2SS XMM1, XMM2, EAX");
        check_w_ignored(mode, &[0xc4, 0xe1, 0x7a, 0x2d, 0xc8], "VCVTSS2SI ECX, XMM0");
        check_w_ignored(mode, &[0xc4, 0xe1, 0x7b, 0x2d, 0xc8], "VCVTSD2SI ECX, XMM0");
        check_w_ignored(mode, &[0xc4, 0xe1, 0x7a, 0x2c, 0xc8], "VCVTTSS2SI ECX, XMM0");
        check_w_ignored(mode, &[0xc4, 0xe1, 0x7b, 0x2c, 0xc8], "VCVTTSD2SI ECX, XMM0");
        // EVEX: a dword GPR or memory operand scales disp8 by 4 for either W
        check_w_ignored(mode, &[0x62, 0xf1, 0x7d, 0x08, 0x6e, 0xc8], "VMOVD XMM1, EAX");
        check_w_ignored(mode, &[0x62, 0xf1, 0x7d, 0x08, 0x6e, 0x4e, 0x03], "VMOVD XMM1, dword ptr [ESI + 0xc]");
        check_w_ignored(mode, &[0x62, 0xf1, 0x7d, 0x08, 0x7e, 0x4e, 0x03], "VMOVD dword ptr [ESI + 0xc], XMM1");
        check_w_ignored(mode, &[0x62, 0xf1, 0x6f, 0x08, 0x2a, 0xc8], "VCVTSI2SD XMM1, XMM2, EAX");
        check_w_ignored(mode, &[0x62, 0xf1, 0x6e, 0x08, 0x7b, 0x4e, 0x03], "VCVTUSI2SS XMM1, XMM2, dword ptr [ESI + 0xc]");
        check_w_ignored(mode, &[0x62, 0xf1, 0x7e, 0x08, 0x79, 0xc8], "VCVTSS2USI ECX, XMM0");
        check_w_ignored(mode, &[0x62, 0xf1, 0x7f, 0x08, 0x2c, 0x4e, 0x03], "VCVTTSD2SI ECX, qword ptr [ESI + 0x18]");
        check_w_ignored(mode, &[0x62, 0xf2, 0x7d, 0x08, 0x7c, 0xc8], "VPBROADCASTD XMM1, EAX");
        check_w_ignored(mode, &[0x62, 0xf5, 0x6e, 0x08, 0x2a, 0x4e, 0x03], "VCVTSI2SH XMM1, XMM2, dword ptr [ESI + 0xc]");
        check_w_ignored(mode, &[0x62, 0xf5, 0x7e, 0x08, 0x2c, 0x4e, 0x03], "VCVTTSH2SI ECX, word ptr [ESI + 0x6]");
    }
}

#[test]
fn w1_selects_the_64_bit_gpr_forms_in_64_bit_mode() {
    let text = |bytes: &[u8]| decode(Mode::Long, bytes).unwrap().1;
    assert_eq!(text(&[0xc4, 0xe2, 0xe8, 0xf2, 0xc8]), "ANDN RCX, RDX, RAX");
    assert_eq!(text(&[0xc4, 0xe2, 0xe8, 0xf3, 0xc8]), "BLSR RDX, RAX");
    assert_eq!(text(&[0xc4, 0xe1, 0xfb, 0x92, 0xc8]), "KMOVQ K1, RAX");
    assert_eq!(text(&[0xc4, 0xe1, 0xf9, 0x6e, 0xc8]), "VMOVQ XMM1, RAX");
    assert_eq!(text(&[0xc4, 0xe1, 0xfb, 0x2d, 0xc8]), "VCVTSD2SI RCX, XMM0");
    assert_eq!(text(&[0x62, 0xf1, 0xfd, 0x08, 0x6e, 0x4e, 0x03]), "VMOVQ XMM1, qword ptr [RSI + 0x18]");
    assert_eq!(text(&[0x62, 0xf1, 0xee, 0x08, 0x7b, 0x4e, 0x03]), "VCVTUSI2SS XMM1, XMM2, qword ptr [RSI + 0x18]");
    assert_eq!(text(&[0x62, 0xf2, 0xfd, 0x08, 0x7c, 0xc8]), "VPBROADCASTQ XMM1, RAX");
    // and W0 stays the 32-bit form
    assert_eq!(text(&[0xc4, 0xe1, 0x79, 0x6e, 0xc8]), "VMOVD XMM1, EAX");
    assert_eq!(text(&[0x62, 0xf1, 0x7d, 0x08, 0x6e, 0x4e, 0x03]), "VMOVD XMM1, dword ptr [RSI + 0xc]");
}

#[test]
fn bmi_vvvv_destinations_decode_under_32_bit_addressing() {
    // compat32, and an address-size prefix in 64-bit mode, both clear bit64
    assert_eq!(decode(Mode::Compat, &[0xc4, 0xe2, 0x70, 0xf3, 0xc8]).unwrap().1, "BLSR ECX, EAX");
    assert_eq!(decode(Mode::Compat, &[0xc4, 0xe2, 0x73, 0xf6, 0xc8]).unwrap().1, "MULX ECX, ECX, EAX");
    let (length, text, _) = decode(Mode::Long, &[0x67, 0xc4, 0xe2, 0x70, 0xf3, 0x0e]).unwrap();
    assert_eq!((length, text.as_str()), (6, "BLSR ECX, dword ptr [ESI]"));
    let (length, text, _) = decode(Mode::Long, &[0x67, 0xc4, 0xe2, 0xf0, 0xf3, 0x0e]).unwrap();
    assert_eq!((length, text.as_str()), (6, "BLSR RCX, qword ptr [ESI]"));
}
