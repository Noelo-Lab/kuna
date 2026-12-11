//! x86 decode of the element extracts and inserts where the CPU ignores W:
//! VEX `VPEXTRB/W` and `VPINSRB/W` in every mode, and VEX/EVEX `VPEXTRD` and
//! `VPINSRD` outside 64-bit mode. A W1 spelling decodes as its W0 twin; in
//! 64-bit mode W1 `0F3A 16`/`22` stays `VPEXTRQ`/`VPINSRQ`.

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
        "synthetic-x86-element-w-ignored"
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

/// The W0 encoding decodes to `text`, and the same bytes with VEX.W or
/// EVEX.W set decode to the same instruction and p-code.
fn check_w_ignored(mode: Mode, w0: &[u8], text: &str) {
    let mut w1 = w0.to_vec();
    match w0[0] {
        0xc4 => w1[2] |= 0x80,
        0x62 => w1[2] |= 0x80,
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
fn vex_byte_and_word_forms_ignore_w_in_64_bit_mode() {
    // vpextrb $9,%xmm1,%eax and vpextrb $9,%xmm1,3(%rsi)
    check_w_ignored(Mode::Long, &[0xc4, 0xe3, 0x79, 0x14, 0xc8, 0x09], "VPEXTRB EAX, XMM1, 0x9");
    check_w_ignored(Mode::Long, &[0xc4, 0xe3, 0x79, 0x14, 0x4e, 0x03, 0x09], "VPEXTRB byte ptr [RSI + 0x3], XMM1, 0x9");
    // {store} vpextrw $5,%xmm1,%eax, vpextrw $5,%xmm1,2(%rsi) and the 0F C5 form
    check_w_ignored(Mode::Long, &[0xc4, 0xe3, 0x79, 0x15, 0xc8, 0x05], "VPEXTRW EAX, XMM1, 0x5");
    check_w_ignored(Mode::Long, &[0xc4, 0xe3, 0x79, 0x15, 0x4e, 0x02, 0x05], "VPEXTRW word ptr [RSI + 0x2], XMM1, 0x5");
    check_w_ignored(Mode::Long, &[0xc4, 0xe1, 0x79, 0xc5, 0xc1, 0x05], "VPEXTRW EAX, XMM1, 0x5");
    // vpinsrb $9,%eax,%xmm1,%xmm2 and vpinsrw $5,3(%rsi),%xmm1,%xmm2
    check_w_ignored(Mode::Long, &[0xc4, 0xe3, 0x71, 0x20, 0xd0, 0x09], "VPINSRB XMM2, XMM1, EAX, 0x9");
    check_w_ignored(Mode::Long, &[0xc4, 0xe1, 0x71, 0xc4, 0x56, 0x03, 0x05], "VPINSRW XMM2, XMM1, word ptr [RSI + 0x3], 0x5");
}

#[test]
fn vex_and_evex_forms_ignore_w_outside_64_bit_mode() {
    for mode in [Mode::Legacy, Mode::Compat] {
        check_w_ignored(mode, &[0xc4, 0xe3, 0x79, 0x14, 0xc8, 0x09], "VPEXTRB EAX, XMM1, 0x9");
        check_w_ignored(mode, &[0xc4, 0xe1, 0x79, 0xc5, 0xc1, 0x05], "VPEXTRW EAX, XMM1, 0x5");
        check_w_ignored(mode, &[0xc4, 0xe3, 0x79, 0x16, 0xc8, 0x02], "VPEXTRD EAX, XMM1, 0x2");
        check_w_ignored(mode, &[0xc4, 0xe3, 0x79, 0x16, 0x0e, 0x02], "VPEXTRD dword ptr [ESI], XMM1, 0x2");
        check_w_ignored(mode, &[0xc4, 0xe3, 0x71, 0x20, 0xd0, 0x09], "VPINSRB XMM2, XMM1, EAX, 0x9");
        check_w_ignored(mode, &[0xc4, 0xe3, 0x71, 0x22, 0xd0, 0x02], "VPINSRD XMM2, XMM1, EAX, 0x2");
        // EVEX vpextrd $2,%xmm1,%eax, vpextrd $2,%xmm1,4(%ecx) and vpinsrd $2,8(%esi),%xmm1,%xmm2:
        // the dword tuple scales the displacement by 4 for either W
        check_w_ignored(mode, &[0x62, 0xf3, 0x7d, 0x08, 0x16, 0xc8, 0x02], "VPEXTRD EAX, XMM1, 0x2");
        check_w_ignored(mode, &[0x62, 0xf3, 0x7d, 0x08, 0x16, 0x49, 0x01, 0x02], "VPEXTRD dword ptr [ECX + 0x4], XMM1, 0x2");
        check_w_ignored(mode, &[0x62, 0xf3, 0x75, 0x08, 0x22, 0x56, 0x02, 0x02], "VPINSRD XMM2, XMM1, dword ptr [ESI + 0x8], 0x2");
    }
}

#[test]
fn w1_selects_the_qword_forms_in_64_bit_mode() {
    let text = |bytes: &[u8]| decode(Mode::Long, bytes).unwrap().1;
    assert_eq!(text(&[0xc4, 0xe3, 0xf9, 0x16, 0xc8, 0x01]), "VPEXTRQ RAX, XMM1, 0x1");
    assert_eq!(text(&[0xc4, 0xe3, 0xf1, 0x22, 0xd0, 0x01]), "VPINSRQ XMM2, XMM1, RAX, 0x1");
    assert_eq!(text(&[0x62, 0xf3, 0xfd, 0x08, 0x16, 0x4e, 0x01, 0x01]), "VPEXTRQ qword ptr [RSI + 0x8], XMM1, 0x1");
    assert_eq!(text(&[0x62, 0xf3, 0xf5, 0x08, 0x22, 0x56, 0x02, 0x01]), "VPINSRQ XMM2, XMM1, qword ptr [RSI + 0x10], 0x1");
    // and W0 stays the dword form
    assert_eq!(text(&[0xc4, 0xe3, 0x79, 0x16, 0xc8, 0x02]), "VPEXTRD EAX, XMM1, 0x2");
    assert_eq!(text(&[0x62, 0xf3, 0x7d, 0x08, 0x16, 0x4e, 0x01, 0x02]), "VPEXTRD dword ptr [RSI + 0x4], XMM1, 0x2");
}
