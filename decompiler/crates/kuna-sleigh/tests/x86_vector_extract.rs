//! x86 lift of the VEX and EVEX element extracts `VPEXTRB/W/D/Q`: the
//! `0F3A 14/15/16` forms write the register `ModRM.r/m` names and the `0F C5`
//! form the one `ModRM.reg` names, a 32-bit destination clears the upper half
//! of its 64-bit register, and the element index is the low bits of `imm8`.

use std::path::PathBuf;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::globalcontext::ContextInternal;
use kuna_sleigh::loadimage::LoadImage;
use kuna_sleigh::sleigh::Sleigh;
use kuna_sleigh::translate::{AssemblyEmit, PcodeEmit, RegisterLookup, Translate};

const BASE: u64 = 0x1000;

struct Bytes(Vec<u8>);

impl LoadImage for Bytes {
    fn get_file_name(&self) -> &str {
        "synthetic-x86-vector-extract"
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

struct Decoded {
    length: i32,
    text: String,
    ops: Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>,
    /// The registers written, in order.
    writes: Vec<String>,
}

fn decode(longmode: bool, bytes: &[u8]) -> Decoded {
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
    let mut text = Text::default();
    let length = sleigh.one_instruction_with_assembly(&mut ops, &mut text, &addr).unwrap();
    let writes = ops
        .0
        .iter()
        .filter_map(|(_, out, _)| out.as_ref())
        .filter_map(|out| {
            let space = out.space.as_ref()?;
            (space.get_name() == "register").then(|| sleigh.get_exact_register_name(space, out.offset, out.size as i32))
        })
        .collect();
    Decoded { length, text: text.0, ops: ops.0, writes }
}

/// The constant the element index is masked with before it scales the shift.
fn index_mask(d: &Decoded) -> Option<u64> {
    d.ops.iter().find(|(op, _, _)| *op == OpCode::CPUI_INT_AND).map(|(_, _, ins)| ins[1].offset)
}

fn check(longmode: bool, bytes: &[u8], text: &str, writes: &[&str], mask: u64) {
    let d = decode(longmode, bytes);
    assert_eq!(d.length as usize, bytes.len(), "{bytes:02x?}");
    assert_eq!(d.text, text, "{bytes:02x?}");
    assert_eq!(d.writes, writes, "{text}: {:?}", d.ops);
    assert_eq!(index_mask(&d), Some(mask), "{text}: {:?}", d.ops);
    assert!(d.ops.iter().all(|(op, _, _)| *op != OpCode::CPUI_CALLOTHER), "{text}: {:?}", d.ops);
    assert!(d.ops.iter().any(|(op, _, ins)| *op == OpCode::CPUI_INT_RIGHT && ins[0].size == 16), "{text}: {:?}", d.ops);
}

#[test]
fn evex_extracts_write_the_modrm_rm_register() {
    // {evex} vpextrb $9,%xmm1,%eax / %r9d and from %xmm16 into %edi
    check(true, &[0x62, 0xf3, 0x7d, 0x08, 0x14, 0xc8, 0x09], "VPEXTRB EAX, XMM1, 0x9", &["EAX", "RAX"], 0xf);
    check(true, &[0x62, 0xd3, 0x7d, 0x08, 0x14, 0xc9, 0x09], "VPEXTRB R9D, XMM1, 0x9", &["R9D", "R9"], 0xf);
    check(true, &[0x62, 0xe3, 0x7d, 0x08, 0x14, 0xc7, 0x00], "VPEXTRB EDI, XMM16, 0x0", &["EDI", "RDI"], 0xf);
    // {evex} {store} vpextrw $5,%xmm1,%eax / %r9d
    check(true, &[0x62, 0xf3, 0x7d, 0x08, 0x15, 0xc8, 0x05], "VPEXTRW EAX, XMM1, 0x5", &["EAX", "RAX"], 0x7);
    check(true, &[0x62, 0xd3, 0x7d, 0x08, 0x15, 0xc9, 0x05], "VPEXTRW R9D, XMM1, 0x5", &["R9D", "R9"], 0x7);
    // {evex} vpextrd $2,%xmm1,%eax and {evex} vpextrq $1,%xmm1,%rax
    check(true, &[0x62, 0xf3, 0x7d, 0x08, 0x16, 0xc8, 0x02], "VPEXTRD EAX, XMM1, 0x2", &["EAX", "RAX"], 0x3);
    check(true, &[0x62, 0xf3, 0xfd, 0x08, 0x16, 0xc8, 0x01], "VPEXTRQ RAX, XMM1, 0x1", &["RAX"], 0x1);
}

#[test]
fn the_0f_c5_word_extract_writes_the_modrm_reg_register() {
    // {evex} vpextrw $5,%xmm1,%eax and vpextrw $5,%xmm1,%eax / %r9d
    check(true, &[0x62, 0xf1, 0x7d, 0x08, 0xc5, 0xc1, 0x05], "VPEXTRW EAX, XMM1, 0x5", &["EAX", "RAX"], 0x7);
    check(true, &[0xc5, 0xf9, 0xc5, 0xc1, 0x05], "VPEXTRW EAX, XMM1, 0x5", &["EAX", "RAX"], 0x7);
    check(true, &[0xc5, 0x79, 0xc5, 0xc9, 0x05], "VPEXTRW R9D, XMM1, 0x5", &["R9D", "R9"], 0x7);
}

#[test]
fn vex_extracts_are_shifts_with_a_masked_index() {
    check(true, &[0xc4, 0xe3, 0x79, 0x14, 0xc8, 0x09], "VPEXTRB EAX, XMM1, 0x9", &["EAX", "RAX"], 0xf);
    // {store} vpextrw $5,%xmm1,%eax and vpextrw $5,%xmm1,(%rsi)
    check(true, &[0xc4, 0xe3, 0x79, 0x15, 0xc8, 0x05], "VPEXTRW EAX, XMM1, 0x5", &["EAX", "RAX"], 0x7);
    check(true, &[0xc4, 0xe3, 0x79, 0x15, 0x0e, 0x05], "VPEXTRW word ptr [RSI], XMM1, 0x5", &[], 0x7);
    check(true, &[0xc4, 0xe3, 0x79, 0x16, 0xc8, 0x06], "VPEXTRD EAX, XMM1, 0x6", &["EAX", "RAX"], 0x3);
    check(true, &[0xc4, 0xe3, 0xf9, 0x16, 0xc8, 0x01], "VPEXTRQ RAX, XMM1, 0x1", &["RAX"], 0x1);
}

#[test]
fn extracts_write_one_32_bit_register_outside_64_bit_mode() {
    check(false, &[0x62, 0xf3, 0x7d, 0x08, 0x14, 0xcf, 0x09], "VPEXTRB EDI, XMM1, 0x9", &["EDI"], 0xf);
    check(false, &[0x62, 0xf3, 0x7d, 0x08, 0x15, 0xcf, 0x05], "VPEXTRW EDI, XMM1, 0x5", &["EDI"], 0x7);
    check(false, &[0x62, 0xf1, 0x7d, 0x08, 0xc5, 0xf9, 0x05], "VPEXTRW EDI, XMM1, 0x5", &["EDI"], 0x7);
    check(false, &[0x62, 0xf3, 0x7d, 0x08, 0x16, 0xcf, 0x02], "VPEXTRD EDI, XMM1, 0x2", &["EDI"], 0x3);
    check(false, &[0xc4, 0xe3, 0x79, 0x15, 0xcf, 0x05], "VPEXTRW EDI, XMM1, 0x5", &["EDI"], 0x7);
    check(false, &[0xc5, 0xf9, 0xc5, 0xf9, 0x05], "VPEXTRW EDI, XMM1, 0x5", &["EDI"], 0x7);
}

/// The EVEX memory forms scale a one-byte displacement by the element size
/// (Tuple1 Scalar), and the store writes one element there.
fn check_store(longmode: bool, bytes: &[u8], text: &str, disp: u64, size: u32) {
    let d = decode(longmode, bytes);
    assert_eq!(d.length as usize, bytes.len(), "{bytes:02x?}");
    assert_eq!(d.text, text, "{bytes:02x?}");
    let adds: Vec<u64> = d
        .ops
        .iter()
        .filter(|(op, _, ins)| *op == OpCode::CPUI_INT_ADD && ins[1].space.as_ref().is_some_and(|s| s.get_name() == "const"))
        .map(|(_, _, ins)| ins[1].offset)
        .collect();
    assert!(adds.contains(&disp), "{text}: {:?}", d.ops);
    let stores: Vec<u32> = d.ops.iter().filter(|(op, _, _)| *op == OpCode::CPUI_STORE).map(|(_, _, ins)| ins[2].size).collect();
    assert_eq!(stores, [size], "{text}: {:?}", d.ops);
}

#[test]
fn evex_memory_extracts_scale_disp8_by_the_element_size() {
    // {evex} vpextrb $9,%xmm1,1(%rsi) / vpextrw $5,%xmm1,2(%rsi) / vpextrd $2,%xmm1,4(%rsi)
    check_store(true, &[0x62, 0xf3, 0x7d, 0x08, 0x14, 0x4e, 0x01, 0x09], "VPEXTRB byte ptr [RSI + 0x1], XMM1, 0x9", 1, 1);
    check_store(true, &[0x62, 0xf3, 0x7d, 0x08, 0x15, 0x4e, 0x01, 0x05], "VPEXTRW word ptr [RSI + 0x2], XMM1, 0x5", 2, 2);
    check_store(true, &[0x62, 0xf3, 0x7d, 0x08, 0x16, 0x4e, 0x01, 0x02], "VPEXTRD dword ptr [RSI + 0x4], XMM1, 0x2", 4, 4);
    // {evex} vpextrq $1,%xmm1,8(%rsi) and -8(%rsi)
    check_store(true, &[0x62, 0xf3, 0xfd, 0x08, 0x16, 0x4e, 0x01, 0x01], "VPEXTRQ qword ptr [RSI + 0x8], XMM1, 0x1", 8, 8);
    check_store(true, &[0x62, 0xf3, 0xfd, 0x08, 0x16, 0x4e, 0xff, 0x01], "VPEXTRQ qword ptr [RSI + -0x8], XMM1, 0x1", (-8i64) as u64, 8);
    // EVEX.W1 byte extract: the byte tuple ignores W; {evex} vpextrw $5,%xmm6,2(%esi) outside 64-bit mode
    check_store(true, &[0x62, 0xf3, 0xfd, 0x08, 0x14, 0x4e, 0x01, 0x09], "VPEXTRB byte ptr [RSI + 0x1], XMM1, 0x9", 1, 1);
    check_store(false, &[0x62, 0xf3, 0x7d, 0x08, 0x15, 0x76, 0x01, 0x05], "VPEXTRW word ptr [ESI + 0x2], XMM6, 0x5", 2, 2);
}
