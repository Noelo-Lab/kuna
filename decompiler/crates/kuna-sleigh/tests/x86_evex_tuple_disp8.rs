//! x86 lift of the EVEX compressed displacement (disp8*N) on the element
//! inserts, extracts and broadcasts from memory: N is the size the operand's
//! tuple type gives (Tuple1 Scalar, Tuple2, Tuple4 or Tuple8), not 4 or a
//! W-dependent size.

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
        "synthetic-x86-evex-tuple-disp8"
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

#[derive(Default)]
struct Ops(Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>);

impl PcodeEmit for Ops {
    fn dump(&mut self, _: &Address, code: OpCode, out: Option<&VarnodeData>, ins: &[VarnodeData]) {
        self.0.push((code, out.cloned(), ins.to_vec()));
    }
}

#[derive(Default)]
struct Text(String);

impl AssemblyEmit for Text {
    fn dump(&mut self, _: &Address, mnemonic: &str, body: &str) {
        self.0 = format!("{mnemonic} {}", body.trim()).trim_end().to_string();
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Access {
    Load,
    Store,
}

/// Decodes one instruction and checks its text, that the address adds `disp`
/// to the base register, and that the memory access of `kind` moves `size` bytes.
fn check(longmode: bool, bytes: &[u8], text: &str, disp: u64, kind: Access, size: u32) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = if longmode { "x86-64.sla" } else { "x86.sla" };
    let sla = std::fs::read(root.join("specs/Ghidra/Processors/x86/data/languages").join(sla)).unwrap();
    let mut sleigh = Sleigh::new(Box::new(Bytes(bytes.to_vec())), Box::new(ContextInternal::new()));
    sleigh.initialize_from_sla(&sla).unwrap();
    sleigh.set_context_default("addrsize", if longmode { 2 } else { 1 });
    sleigh.set_context_default("opsize", 1);
    if longmode {
        sleigh.set_context_default("longMode", 1);
    }
    let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
    let addr = Address::new(ram, BASE);
    let mut ops = Ops::default();
    let mut asm = Text::default();
    let length = sleigh.one_instruction_with_assembly(&mut ops, &mut asm, &addr).unwrap();
    let ops = ops.0;
    assert_eq!(length as usize, bytes.len(), "{bytes:02x?}");
    assert_eq!(asm.0, text, "{bytes:02x?}");
    let adds: Vec<u64> = ops
        .iter()
        .filter(|(op, _, ins)| *op == OpCode::CPUI_INT_ADD && ins[1].space.as_ref().is_some_and(|s| s.get_name() == "const"))
        .map(|(_, _, ins)| ins[1].offset)
        .collect();
    assert!(adds.contains(&disp), "{text}: {ops:?}");
    let sizes: Vec<u32> = ops
        .iter()
        .filter_map(|(op, out, ins)| match (op, kind) {
            (OpCode::CPUI_LOAD, Access::Load) => out.as_ref().map(|o| o.size),
            (OpCode::CPUI_STORE, Access::Store) => Some(ins[2].size),
            _ => None,
        })
        .collect();
    assert!(!sizes.is_empty() && sizes.iter().all(|s| *s == size), "{text}: {kind:?} sizes {sizes:?}");
}

use Access::{Load, Store};

#[test]
fn evex_inserts_scale_disp8_by_the_element_size() {
    // {evex} vpinsrb $1,3(%rsi),%xmm1,%xmm2, then the same bytes with EVEX.W1, which the byte tuple ignores
    check(true, &[0x62, 0xf3, 0x75, 0x08, 0x20, 0x56, 0x03, 0x01], "VPINSRB XMM2, XMM1, byte ptr [RSI + 0x3], 0x1", 3, Load, 1);
    check(true, &[0x62, 0xf3, 0xf5, 0x08, 0x20, 0x56, 0x03, 0x01], "VPINSRB XMM2, XMM1, byte ptr [RSI + 0x3], 0x1", 3, Load, 1);
    // {evex} vpinsrw $1,6(%rsi) and -2(%rsi)
    check(true, &[0x62, 0xf1, 0x75, 0x08, 0xc4, 0x56, 0x03, 0x01], "VPINSRW XMM2, XMM1, word ptr [RSI + 0x6], 0x1", 6, Load, 2);
    check(true, &[0x62, 0xf1, 0x75, 0x08, 0xc4, 0x56, 0xff, 0x01], "VPINSRW XMM2, XMM1, word ptr [RSI + -0x2], 0x1", (-2i64) as u64, Load, 2);
    check(false, &[0x62, 0xf1, 0x75, 0x08, 0xc4, 0x56, 0x03, 0x01], "VPINSRW XMM2, XMM1, word ptr [ESI + 0x6], 0x1", 6, Load, 2);
    // the dword and qword inserts already scaled by 4 and 8
    check(true, &[0x62, 0xf3, 0x75, 0x08, 0x22, 0x56, 0x02, 0x01], "VPINSRD XMM2, XMM1, dword ptr [RSI + 0x8], 0x1", 8, Load, 4);
    check(true, &[0x62, 0xf3, 0xf5, 0x08, 0x22, 0x56, 0x02, 0x01], "VPINSRQ XMM2, XMM1, qword ptr [RSI + 0x10], 0x1", 16, Load, 8);
}

#[test]
fn evex_extractps_scales_disp8_by_4_for_either_w() {
    // {evex} vextractps $1,%xmm1,8(%rsi) with EVEX.W0 and EVEX.W1
    check(true, &[0x62, 0xf3, 0x7d, 0x08, 0x17, 0x4e, 0x02, 0x01], "VEXTRACTPS dword ptr [RSI + 0x8], XMM1, 0x1", 8, Store, 4);
    check(true, &[0x62, 0xf3, 0xfd, 0x08, 0x17, 0x4e, 0x02, 0x01], "VEXTRACTPS dword ptr [RSI + 0x8], XMM1, 0x1", 8, Store, 4);
}

#[test]
fn evex_broadcasts_scale_disp8_by_the_tuple_size() {
    // {evex} vpbroadcastb 3(%rsi),%xmm1 and vpbroadcastw 6(%rsi),%zmm1 (Tuple1 Scalar)
    check(true, &[0x62, 0xf2, 0x7d, 0x08, 0x78, 0x4e, 0x03], "VPBROADCASTB XMM1, byte ptr [RSI + 0x3]", 3, Load, 1);
    check(true, &[0x62, 0xf2, 0x7d, 0x48, 0x79, 0x4e, 0x03], "VPBROADCASTW ZMM1, word ptr [RSI + 0x6]", 6, Load, 2);
    check(false, &[0x62, 0xf2, 0x7d, 0x08, 0x78, 0x4e, 0x03], "VPBROADCASTB XMM1, byte ptr [ESI + 0x3]", 3, Load, 1);
    // vbroadcasti32x2 16(%rsi),%xmm1 (Tuple2, N=8), vbroadcasti64x2 32(%rsi),%ymm1 (Tuple2, N=16)
    check(true, &[0x62, 0xf2, 0x7d, 0x08, 0x59, 0x4e, 0x02], "VBROADCASTI32x2 XMM1, qword ptr [RSI + 0x10]", 16, Load, 8);
    check(true, &[0x62, 0xf2, 0xfd, 0x28, 0x5a, 0x4e, 0x02], "VBROADCASTI64X2 YMM1, xmmword ptr [RSI + 0x20]", 32, Load, 16);
    // vbroadcastf32x4 32(%rsi),%zmm1 (Tuple4, N=16), vbroadcastf32x8 64(%rsi),%zmm1 (Tuple8, N=32)
    check(true, &[0x62, 0xf2, 0x7d, 0x48, 0x1a, 0x4e, 0x02], "VBROADCASTF32X4 ZMM1, xmmword ptr [RSI + 0x20]", 32, Load, 16);
    check(true, &[0x62, 0xf2, 0x7d, 0x48, 0x1b, 0x4e, 0x02], "VBROADCASTF32X8 ZMM1, ymmword ptr [RSI + 0x40]", 64, Load, 32);
    // vbroadcasti64x4 64(%rsi),%zmm1 (Tuple4, N=32); the dword broadcast already scaled by 4
    check(true, &[0x62, 0xf2, 0xfd, 0x48, 0x5b, 0x4e, 0x02], "VBROADCASTI64X4 ZMM1, ymmword ptr [RSI + 0x40]", 64, Load, 32);
    check(true, &[0x62, 0xf2, 0x7d, 0x48, 0x58, 0x4e, 0x02], "VPBROADCASTD ZMM1, dword ptr [RSI + 0x8]", 8, Load, 4);
}

#[test]
fn evex_subvector_inserts_and_extracts_scale_disp8_by_the_tuple_size() {
    // vextracti32x4 $1,%zmm1,32(%rsi) (Tuple4, N=16) and vextractf32x8 $1,%zmm1,64(%rsi) (Tuple8, N=32)
    check(true, &[0x62, 0xf3, 0x7d, 0x48, 0x39, 0x4e, 0x02, 0x01], "VEXTRACTI32x4 xmmword ptr [RSI + 0x20], ZMM1, 0x1", 32, Store, 16);
    check(true, &[0x62, 0xf3, 0x7d, 0x48, 0x1b, 0x4e, 0x02, 0x01], "VEXTRACTF32X8 ymmword ptr [RSI + 0x40], ZMM1, 0x1", 64, Store, 32);
    // vextracti64x4 $1,%zmm1,64(%rsi) (Tuple4, N=32); vextractf64x2 already scaled by 16
    check(true, &[0x62, 0xf3, 0xfd, 0x48, 0x3b, 0x4e, 0x02, 0x01], "VEXTRACTI64x4 ymmword ptr [RSI + 0x40], ZMM1, 0x1", 64, Store, 32);
    check(true, &[0x62, 0xf3, 0xfd, 0x28, 0x19, 0x4e, 0x02, 0x01], "VEXTRACTF64X2 xmmword ptr [RSI + 0x20], YMM1, 0x1", 32, Store, 16);
    // vinsertf32x4 $1,32(%rsi),%ymm1,%ymm2, vinserti32x8 and vinsertf64x4 $1,64(%rsi),%zmm1,%zmm2
    check(true, &[0x62, 0xf3, 0x75, 0x28, 0x18, 0x56, 0x02, 0x01], "VINSERTF32X4 YMM2, YMM1, xmmword ptr [RSI + 0x20], 0x1", 32, Load, 16);
    check(true, &[0x62, 0xf3, 0x75, 0x48, 0x3a, 0x56, 0x02, 0x01], "VINSERTI32X8 ZMM2, ZMM1, ymmword ptr [RSI + 0x40], 0x1", 64, Load, 32);
    check(true, &[0x62, 0xf3, 0xf5, 0x48, 0x1a, 0x56, 0x02, 0x01], "VINSERTF64X4 ZMM2, ZMM1, ymmword ptr [RSI + 0x40], 0x1", 64, Load, 32);
    check(false, &[0x62, 0xf3, 0xf5, 0x48, 0x3a, 0x56, 0x02, 0x01], "VINSERTI64X4 ZMM2, ZMM1, ymmword ptr [ESI + 0x40], 0x1", 64, Load, 32);
}
