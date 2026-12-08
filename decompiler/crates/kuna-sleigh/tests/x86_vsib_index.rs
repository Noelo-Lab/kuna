//! VSIB operands of the x86 gathers, scatters and gather prefetches. The index is
//! the vector register SIB.index names (EVEX.V' is bit 4 of it), the user-op's
//! address operand is computed from the base and that register, scatters and
//! prefetches name the element size, and a qword index is valid in every mode. A
//! VSIB form without a SIB byte is #UD.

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
        "synthetic-x86-vsib-index"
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


/// The (offset, size) of a register in x86-64.sla.
fn reg(name: &str) -> (u64, u32) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = std::fs::read(root.join("specs/Ghidra/Processors/x86/data/languages/x86-64.sla")).unwrap();
    let mut sleigh = Sleigh::new(Box::new(Bytes(Vec::new())), Box::new(ContextInternal::new()));
    sleigh.initialize_from_sla(&sla).unwrap();
    let v = sleigh.base().get_register(name.as_bytes()).unwrap();
    (v.offset, v.size)
}

/// The registers the inputs of op `k` are computed from, following unique temporaries back.
fn sources(ops: &[Op], k: usize) -> Vec<(u64, u32)> {
    let mut out = Vec::new();
    for v in &ops[k].2 {
        match v.0.as_str() {
            "register" => out.push((v.1, v.2)),
            "unique" => {
                let def = (0..k).rev().find(|&j| ops[j].1.as_ref().is_some_and(|o| o.0 == "unique" && o.1 == v.1));
                if let Some(j) = def {
                    out.extend(sources(ops, j));
                }
            }
            _ => {}
        }
    }
    out
}

/// The registers the gather or scatter user-op reads, through its address computation.
fn userop_sources(ops: &[Op]) -> Vec<(u64, u32)> {
    let k = ops.iter().position(|o| o.0 == OpCode::CPUI_CALLOTHER).expect("a gather or scatter user-op");
    sources(ops, k)
}

fn reads(srcs: &[(u64, u32)], (off, size): (u64, u32)) -> bool {
    srcs.iter().any(|&(o, s)| o < off + size as u64 && off < o + s as u64)
}

/// Whether the p-code writes constant 0 to all of `r`.
fn clears(ops: &[Op], (off, size): (u64, u32)) -> bool {
    ops.iter().any(|(c, o, i)| {
        *c == OpCode::CPUI_COPY && i[0].0 == "const" && i[0].1 == 0 && o.as_ref().is_some_and(|o| o.0 == "register" && o.1 == off && o.2 == size)
    })
}

fn check(mode: Mode, bytes: &[u8], want: &str) -> Vec<Op> {
    let (length, text, ops) = decode(mode, bytes).unwrap_or_else(|| panic!("{mode:?} {bytes:02x?} does not decode"));
    assert_eq!((length as usize, text.as_str()), (bytes.len(), want), "{mode:?} {bytes:02x?}");
    ops
}

#[test]
fn an_evex_gather_indexes_with_its_vector_register_and_clears_its_mask() {
    // vgatherdps zmm1{k1},[rdi+zmm0*4]; [rdi+zmm18*4] (EVEX.V'=0); vpgatherqd ymm3{k2},[rsi+zmm26*4+0x40]
    for (bytes, text, index, base, gpr, k) in [
        (&[0x62, 0xf2, 0x7d, 0x49, 0x92, 0x0c, 0x87][..], "VGATHERDPS ZMM1{K1}, dword ptr [RDI + ZMM0*0x4]", "ZMM0", "RDI", "RAX", "K1"),
        (&[0x62, 0xf2, 0x7d, 0x41, 0x92, 0x0c, 0x97][..], "VGATHERDPS ZMM1{K1}, dword ptr [RDI + ZMM18*0x4]", "ZMM18", "RDI", "RDX", "K1"),
        (&[0x62, 0xb2, 0x7d, 0x42, 0x91, 0x5c, 0x96, 0x10][..], "VPGATHERQD YMM3{K2}, dword ptr [RSI + ZMM26*0x4 + 0x40]", "ZMM26", "RSI", "R10", "K2"),
    ] {
        let ops = check(Mode::Long, bytes, text);
        let srcs = userop_sources(&ops);
        assert!(reads(&srcs, reg(index)), "{text} reads {index}: {ops:?}");
        assert!(reads(&srcs, reg(base)), "{text} reads {base}");
        assert!(!reads(&srcs, reg(gpr)), "{text} does not index with {gpr}");
        assert!(clears(&ops, reg(k)), "{text} clears {k}: {ops:?}");
    }
}

#[test]
fn a_vex_gather_passes_its_address_and_clears_its_mask_register() {
    // vgatherdps ymm1,[rdi+ymm0*4],ymm2; vpgatherqq ymm1,[rdi+ymm0*8],ymm2
    for (bytes, text) in [
        (&[0xc4, 0xe2, 0x6d, 0x92, 0x0c, 0x87][..], "VGATHERDPS YMM1, dword ptr [RDI + YMM0*0x4], YMM2"),
        (&[0xc4, 0xe2, 0xed, 0x91, 0x0c, 0xc7][..], "VPGATHERQQ YMM1, qword ptr [RDI + YMM0*0x8], YMM2"),
    ] {
        let ops = check(Mode::Long, bytes, text);
        let srcs = userop_sources(&ops);
        assert!(reads(&srcs, reg("YMM0")) && reads(&srcs, reg("RDI")), "{text}: {ops:?}");
        assert!(clears(&ops, reg("ZMM2")), "{text} clears all of ZMM2: {ops:?}");
    }
}

#[test]
fn scatters_name_their_element_size_and_index_width() {
    for (bytes, text, index) in [
        // vpscatterdq [rdi+xmm2*8]{k1},ymm3: four dword indices
        (&[0x62, 0xf2, 0xfd, 0x29, 0xa0, 0x1c, 0xd7][..], "VPSCATTERDQ qword ptr [RDI + XMM2*0x8]{K1}, YMM3", "XMM2"),
        // vscatterdps [r10+xmm10*4]{k4},xmm0
        (&[0x62, 0x92, 0x7d, 0x0c, 0xa2, 0x04, 0x92][..], "VSCATTERDPS dword ptr [R10 + XMM10*0x4]{K4}, XMM0", "XMM10"),
        // vscatterqpd [rdi+zmm0*8]{k1},zmm1
        (&[0x62, 0xf2, 0xfd, 0x49, 0xa3, 0x0c, 0xc7][..], "VSCATTERQPD qword ptr [RDI + ZMM0*0x8]{K1}, ZMM1", "ZMM0"),
    ] {
        let ops = check(Mode::Long, bytes, text);
        assert!(reads(&userop_sources(&ops), reg(index)), "{text}: {ops:?}");
    }
}

#[test]
fn qword_index_forms_decode_outside_64_bit_mode() {
    for mode in [Mode::Compat, Mode::Legacy] {
        check(mode, &[0xc4, 0xe2, 0xed, 0x91, 0x0c, 0xc0], "VPGATHERQQ YMM1, qword ptr [EAX + YMM0*0x8], YMM2");
        check(mode, &[0xc4, 0xe2, 0x6d, 0x93, 0x0c, 0x80], "VGATHERQPS XMM1, dword ptr [EAX + YMM0*0x4], XMM2");
        check(mode, &[0x62, 0xf2, 0xfd, 0x49, 0xa3, 0x0c, 0xc0], "VSCATTERQPD qword ptr [EAX + ZMM0*0x8]{K1}, ZMM1");
        check(mode, &[0x62, 0xf2, 0xfd, 0x49, 0xc7, 0x0c, 0x88], "VGATHERPF0QPD qword ptr [EAX + ZMM1*0x4]{K1}");
    }
}

#[test]
fn a_vsib_form_without_a_sib_byte_does_not_decode() {
    // ModRM.rm != 100: vgatherdps zmm1{k1},[rdi]; vgatherdps xmm1,[rdi],xmm0; vscatterdps [rdi]{k1},zmm1
    for bytes in [&[0x62, 0xf2, 0x7d, 0x49, 0x92, 0x0f][..], &[0xc4, 0xe2, 0x79, 0x92, 0x0f], &[0x62, 0xf2, 0x7d, 0x49, 0xa2, 0x0f]] {
        for mode in [Mode::Long, Mode::Compat, Mode::Legacy] {
            assert_eq!(text(mode, bytes), None, "{mode:?} {bytes:02x?}");
        }
    }
}

fn text(mode: Mode, bytes: &[u8]) -> Option<String> {
    decode(mode, bytes).map(|d| d.1)
}
