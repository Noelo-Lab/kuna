//! EVEX `VPBROADCASTB/W/D/Q` from a general register (66.0F38 7A-7C). The
//! register is the source of the broadcast in every mode and under a mask.
//! Only mod=3 is valid, so the memory spellings do not decode, and B and W
//! require W0. The 256-bit byte merge mask covers all 32 lanes.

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
const XMM_RESULT: u64 = 0x8fc;
const K1: u64 = 0x83c;

struct Bytes(Vec<u8>);

impl LoadImage for Bytes {
    fn get_file_name(&self) -> &str {
        "synthetic-x86-evex-gpr-broadcast"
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

type Vn = (String, u64, u32);
type Op = (OpCode, Option<Vn>, Vec<Vn>);

#[derive(Default)]
struct Ops(Vec<Op>);

fn vn(v: &VarnodeData) -> Vn {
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

const MODES: [Mode; 3] = [Mode::Long, Mode::Compat, Mode::Legacy];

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

fn reg(offset: u64, size: u32) -> Vn {
    ("register".to_string(), offset, size)
}

/// `bytes` decodes whole to `text`, and its broadcast reads `source`.
fn check_source(mode: Mode, bytes: &[u8], text: &str, source: Vn) -> Vec<Op> {
    let (length, asm, ops) = decode(mode, bytes).unwrap_or_else(|| panic!("{mode:?} {bytes:02x?} does not decode"));
    assert_eq!((length as usize, asm.as_str()), (bytes.len(), text), "{mode:?} {bytes:02x?}");
    let call = ops
        .iter()
        .find(|(op, out, _)| *op == OpCode::CPUI_CALLOTHER && out.as_ref().is_some_and(|o| o.1 == XMM_RESULT))
        .unwrap_or_else(|| panic!("{text}: no broadcast in {ops:?}"));
    assert_eq!(call.2[1..], [source], "{mode:?} {text}");
    ops
}

#[test]
fn broadcasts_read_their_register_in_64_bit_mode() {
    let m = Mode::Long;
    check_source(m, &[0x62, 0xf2, 0x7d, 0x08, 0x7a, 0xc8], "VPBROADCASTB XMM1, EAX", reg(0, 1));
    check_source(m, &[0x62, 0xd2, 0x7d, 0x29, 0x7a, 0xc6], "VPBROADCASTB YMM0{K1}, R14D", reg(0xb0, 1));
    check_source(m, &[0x62, 0xf2, 0x7d, 0xc9, 0x7a, 0xc8], "VPBROADCASTB ZMM1{K1}{z}, EAX", reg(0, 1));
    check_source(m, &[0x62, 0xf2, 0x7d, 0x28, 0x7b, 0xca], "VPBROADCASTW YMM1, EDX", reg(0x10, 2));
    check_source(m, &[0x62, 0xd2, 0x7d, 0x08, 0x7b, 0xc0], "VPBROADCASTW XMM0, R8D", reg(0x80, 2));
    check_source(m, &[0x62, 0xf2, 0x7d, 0x48, 0x7c, 0xc6], "VPBROADCASTD ZMM0, ESI", reg(0x30, 4));
    check_source(m, &[0x62, 0xf2, 0x7d, 0x0a, 0x7c, 0xc8], "VPBROADCASTD XMM1{K2}, EAX", reg(0, 4));
    check_source(m, &[0x62, 0xf2, 0xfd, 0x48, 0x7c, 0xc6], "VPBROADCASTQ ZMM0, RSI", reg(0x30, 8));
    check_source(m, &[0x62, 0xd2, 0xfd, 0x28, 0x7c, 0xc1], "VPBROADCASTQ YMM0, R9", reg(0x88, 8));
}

#[test]
fn broadcasts_read_their_register_outside_64_bit_mode() {
    // x86.sla puts the 32-bit registers at 4-byte steps, x86-64.sla at 8
    for (mode, esi) in [(Mode::Legacy, 0x18), (Mode::Compat, 0x30)] {
        check_source(mode, &[0x62, 0xf2, 0x7d, 0x08, 0x7a, 0xc8], "VPBROADCASTB XMM1, EAX", reg(0, 1));
        check_source(mode, &[0x62, 0xf2, 0x7d, 0x29, 0x7a, 0xc6], "VPBROADCASTB YMM0{K1}, ESI", reg(esi, 1));
        check_source(mode, &[0x62, 0xf2, 0x7d, 0xa9, 0x7b, 0xc6], "VPBROADCASTW YMM0{K1}{z}, ESI", reg(esi, 2));
        check_source(mode, &[0x62, 0xf2, 0x7d, 0x48, 0x7c, 0xc6], "VPBROADCASTD ZMM0, ESI", reg(esi, 4));
        // W1 is the dword form outside 64-bit mode
        check_source(mode, &[0x62, 0xf2, 0xfd, 0x48, 0x7c, 0xc6], "VPBROADCASTD ZMM0, ESI", reg(esi, 4));
    }
}

#[test]
fn masked_broadcasts_merge_into_the_destination() {
    for mode in MODES {
        let ops = check_source(mode, &[0x62, 0xf2, 0x7d, 0x09, 0x7c, 0xc8], "VPBROADCASTD XMM1{K1}, EAX", reg(0, 4));
        assert!(ops.iter().any(|(_, _, ins)| ins.contains(&reg(K1, 8))), "{mode:?}: K1 is not read: {ops:?}");
        let last = ops.last().unwrap();
        assert_eq!(
            (last.0, last.1.clone(), last.2.clone()),
            (OpCode::CPUI_INT_ZEXT, Some(reg(0x1240, 64)), vec![reg(XMM_RESULT, 16)]),
            "{mode:?}"
        );
    }
}

#[test]
fn memory_and_w1_byte_word_spellings_do_not_decode() {
    for mode in MODES {
        for bytes in [
            &[0x62, 0xf2, 0x7d, 0x08, 0x7a, 0x4e, 0x03][..],
            &[0x62, 0xf2, 0x7d, 0x08, 0x7b, 0x0e],
            &[0x62, 0xf2, 0x7d, 0x48, 0x7c, 0x4e, 0x03],
            &[0x62, 0xf2, 0xfd, 0x48, 0x7c, 0x06],
            &[0x62, 0xf2, 0xfd, 0x08, 0x7a, 0xc8],
            &[0x62, 0xf2, 0xfd, 0x28, 0x7b, 0xc8],
        ] {
            assert!(decode(mode, bytes).is_none(), "{mode:?} {bytes:02x?} decodes");
        }
    }
}

#[test]
fn ymm_byte_mask_covers_all_32_lanes() {
    // vmovdqu8 %ymm2,%ymm1{%k1}
    let (_, text, ops) = decode(Mode::Long, &[0x62, 0xf1, 0x7f, 0x29, 0x6f, 0xca]).unwrap();
    assert_eq!(text, "VMOVDQU8 YMM1{K1}, YMM2");
    for lane in 0..32 {
        assert!(
            ops.iter().any(|(_, out, _)| out.as_ref() == Some(&reg(XMM_RESULT + lane, 1))),
            "byte lane {lane} is not merged"
        );
    }
}
