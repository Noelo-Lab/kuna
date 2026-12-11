//! VSIB operands of the x86 gathers, scatters and gather prefetches. The index is
//! the vector register SIB.index names (EVEX.V' is bit 4 of it), the user-op's
//! address operand is computed from the base and that register, scatters and
//! prefetches name the element size, and a qword index is valid in every mode. A
//! VSIB form without a SIB byte is #UD. An EVEX gather merges one opmask bit per
//! data element, and a gather of two dwords into an XMM register zeroes it above them.
//! A scatter stores each selected element, in order, at its own address.

use std::collections::HashMap;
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
    reg_in(Mode::Long, name)
}

/// The (offset, size) of a register in the spec `mode` decodes with.
fn reg_in(mode: Mode, name: &str) -> (u64, u32) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = if matches!(mode, Mode::Legacy) { "x86.sla" } else { "x86-64.sla" };
    let sla = std::fs::read(root.join("specs/Ghidra/Processors/x86/data/languages").join(sla)).unwrap();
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
        let k = ops.iter().position(|o| o.0 == OpCode::CPUI_STORE).expect("a scatter stores");
        assert!(reads(&sources(&ops, k), reg(index)), "{text}: {ops:?}");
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

/// Byte-addressed register state; a byte never written reads as zero.
#[derive(Default)]
struct State(HashMap<(String, u64), u8>);

impl State {
    fn read(&self, space: &str, offset: u64, size: u32) -> Vec<u8> {
        (0..size as u64).map(|i| *self.0.get(&(space.to_string(), offset + i)).unwrap_or(&0)).collect()
    }
    fn write(&mut self, space: &str, offset: u64, bytes: &[u8]) {
        for (i, b) in bytes.iter().enumerate() {
            self.0.insert((space.to_string(), offset + i as u64), *b);
        }
    }
    fn value(&self, v: &(String, u64, u32)) -> Vec<u8> {
        if v.0 == "const" {
            return resize(&v.1.to_le_bytes(), v.2 as usize);
        }
        self.read(&v.0, v.1, v.2)
    }
}

fn resize(bytes: &[u8], size: usize) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out.resize(size, 0);
    out
}

fn small(bytes: &[u8]) -> u64 {
    assert!(bytes.iter().skip(8).all(|b| *b == 0), "a wide operand where a small one was expected");
    bytes.iter().take(8).rev().fold(0, |acc, b| acc << 8 | *b as u64)
}

fn bits_to_bytes(bits: Vec<bool>) -> Vec<u8> {
    bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |acc, (j, b)| acc | (*b as u8) << j)).collect()
}

fn shl(v: &[u8], n: u64) -> Vec<u8> {
    let bits = 8 * v.len() as u64;
    bits_to_bytes((0..bits).map(|i| i >= n && v[((i - n) / 8) as usize] >> ((i - n) % 8) & 1 == 1).collect())
}

fn add(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut carry = 0u16;
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            let s = *x as u16 + *y as u16 + carry;
            carry = s >> 8;
            s as u8
        })
        .collect()
}

/// Runs one instruction's p-code; the user-op returns byte 0x80 + i at byte i.
fn run(ops: &[Op], st: &mut State) {
    for (code, out, ins) in ops {
        let v: Vec<Vec<u8>> = ins.iter().map(|i| st.value(i)).collect();
        let size = out.as_ref().map_or(0, |o| o.2) as usize;
        let r = match code {
            OpCode::CPUI_CALLOTHER if out.is_none() => continue,
            OpCode::CPUI_CALLOTHER => (0..size).map(|i| 0x80 + i as u8).collect(),
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => resize(&v[0], size),
            OpCode::CPUI_INT_SEXT => {
                let fill = if v[0].last().is_some_and(|b| b & 0x80 != 0) { 0xff } else { 0 };
                (0..size).map(|i| *v[0].get(i).unwrap_or(&fill)).collect()
            }
            OpCode::CPUI_SUBPIECE => resize(&v[0][small(&v[1]) as usize..], size),
            OpCode::CPUI_INT_AND => v[0].iter().zip(&v[1]).map(|(a, b)| a & b).collect(),
            OpCode::CPUI_INT_OR => v[0].iter().zip(&v[1]).map(|(a, b)| a | b).collect(),
            OpCode::CPUI_INT_ADD => add(&v[0], &v[1]),
            // a multiply by a small value: a sum of shifted copies
            OpCode::CPUI_INT_MULT => {
                let (wide, k) = if v[1].iter().skip(8).all(|b| *b == 0) { (&v[0], small(&v[1])) } else { (&v[1], small(&v[0])) };
                (0..64).filter(|b| k >> b & 1 == 1).fold(vec![0; size], |acc, b| add(&acc, &shl(wide, b)))
            }
            OpCode::CPUI_INT_RIGHT => resize(&(small(&v[0]) >> small(&v[1])).to_le_bytes(), size),
            OpCode::CPUI_BOOL_NEGATE => vec![(small(&v[0]) == 0) as u8],
            other => panic!("unhandled {other:?}"),
        };
        let o = out.as_ref().unwrap();
        st.write(&o.0, o.1, &resize(&r, size));
    }
}

/// ZMM1 = 0x10.., `k` in K1 and K6; the gather's ZMM1 afterwards.
fn gather(bytes: &[u8], text: &str, k: u64) -> Vec<u8> {
    let ops = check(Mode::Long, bytes, text);
    let mut st = State::default();
    let z1 = reg("ZMM1");
    st.write("register", z1.0, &(0..64u8).map(|i| 0x10 + i).collect::<Vec<_>>());
    for kr in ["K1", "K6"] {
        st.write("register", reg(kr).0, &k.to_le_bytes());
    }
    run(&ops, &mut st);
    st.read("register", z1.0, 64)
}

/// The expected ZMM1: dword j < n from the user-op when bit j of `k` is set, else the old value; zero above.
fn merged(n: usize, k: u64) -> Vec<u8> {
    let old: Vec<u8> = (0..64u8).map(|i| 0x10 + i).collect();
    let new: Vec<u8> = (0..64u8).map(|i| 0x80 + i).collect();
    (0..64).map(|i| if i >= 4 * n { 0 } else if k >> (i / 4) & 1 == 1 { new[i] } else { old[i] }).collect()
}

#[test]
fn vgatherqps_merges_one_opmask_bit_per_dword() {
    // vgatherqps ymm1{k6},[rsi+zmm2*4]: the CPU loads dwords 0, 2, 4, 6 under k6 = 0x55
    let bytes = [0x62, 0xf2, 0x7d, 0x4e, 0x93, 0x0c, 0x96];
    for k in [0x55, 0xaa, 0x0f, 0x81, 0xff, 0] {
        assert_eq!(gather(&bytes, "VGATHERQPS YMM1{K6}, dword ptr [RSI + ZMM2*0x4]", k), merged(8, k), "k={k:#x}");
    }
    // vgatherqps xmm1{k1},[rsi+ymm2*4]: four dwords
    let bytes = [0x62, 0xf2, 0x7d, 0x29, 0x93, 0x0c, 0x96];
    for k in [0x5, 0xa, 0x6, 0xf] {
        assert_eq!(gather(&bytes, "VGATHERQPS XMM1{K1}, dword ptr [RSI + YMM2*0x4]", k), merged(4, k), "k={k:#x}");
    }
}

#[test]
fn a_two_dword_gather_zeroes_the_xmm_destination_above_them() {
    // vgatherqps / vpgatherqd xmm1{k1},[rsi+xmm2*4]: two qword indices, two dwords
    for (op, mn) in [(0x93, "VGATHERQPS"), (0x91, "VPGATHERQD")] {
        let bytes = [0x62, 0xf2, 0x7d, 0x09, op, 0x0c, 0x96];
        for k in [0, 0x1, 0x2, 0x3, 0xc, 0xf] {
            let text = format!("{mn} XMM1{{K1}}, dword ptr [RSI + XMM2*0x4]");
            assert_eq!(gather(&bytes, &text, k), merged(2, k), "{mn} k={k:#x}");
        }
    }
}

#[test]
fn a_vsib_displacement_is_sign_extended_and_a_segment_override_adds_its_base() {
    // vgatherdps zmm1{k1},[rsi+zmm0*4-8] in 64-bit mode, and [esi+zmm0*4-8] outside it
    let sext_minus_8 = |ops: &[Op], size: u32| {
        ops.iter().any(|(c, _, i)| *c == OpCode::CPUI_INT_SEXT && i[0].0 == "const" && i[0].2 == size && i[0].1 == (u64::MAX - 7) & (u64::MAX >> (64 - 8 * size)))
    };
    let ops = check(Mode::Long, &[0x62, 0xf2, 0x7d, 0x49, 0x92, 0x4c, 0x86, 0xfe], "VGATHERDPS ZMM1{K1}, dword ptr [RSI + ZMM0*0x4 + -0x8]");
    assert!(sext_minus_8(&ops, 8), "{ops:?}");
    for mode in [Mode::Compat, Mode::Legacy] {
        let ops = check(mode, &[0x62, 0xf2, 0x7d, 0x49, 0x92, 0x4c, 0x86, 0xfe], "VGATHERDPS ZMM1{K1}, dword ptr [ESI + ZMM0*0x4 + -0x8]");
        assert!(sext_minus_8(&ops, 4), "{mode:?}: {ops:?}");
    }
    // fs: and gs: vgatherdps zmm1{k1},[rsi+zmm0*4]
    for (prefix, seg, base) in [(0x64, "FS", "FS_OFFSET"), (0x65, "GS", "GS_OFFSET")] {
        let text = format!("VGATHERDPS ZMM1{{K1}}, dword ptr {seg}:[RSI + ZMM0*0x4]");
        let ops = check(Mode::Long, &[prefix, 0x62, 0xf2, 0x7d, 0x49, 0x92, 0x0c, 0x86], &text);
        let srcs = userop_sources(&ops);
        assert!(reads(&srcs, reg(base)) && reads(&srcs, reg("RSI")) && reads(&srcs, reg("ZMM0")), "{text}: {ops:?}");
    }
    let ops = check(Mode::Long, &[0x62, 0xf2, 0x7d, 0x49, 0x92, 0x0c, 0x86], "VGATHERDPS ZMM1{K1}, dword ptr [RSI + ZMM0*0x4]");
    assert!(!reads(&userop_sources(&ops), reg("FS_OFFSET")));
}

fn shr(v: &[u8], n: u64) -> Vec<u8> {
    let bits = 8 * v.len() as u64;
    bits_to_bytes((0..bits).map(|i| i + n < bits && v[((i + n) / 8) as usize] >> ((i + n) % 8) & 1 == 1).collect())
}

/// Runs one instruction's p-code with its branches and returns its stores, in order, as (address, bytes).
fn run_stores(ops: &[Op], st: &mut State) -> Vec<(u64, Vec<u8>)> {
    let mut stores = Vec::new();
    let mut pc = 0usize;
    while pc < ops.len() {
        let (code, out, ins) = &ops[pc];
        let v: Vec<Vec<u8>> = ins.iter().map(|i| st.value(i)).collect();
        let size = out.as_ref().map_or(0, |o| o.2) as usize;
        let jump = |pc: usize| (pc as i64 + ins[0].1 as u32 as i32 as i64) as usize;
        let r = match code {
            OpCode::CPUI_BRANCH => {
                pc = jump(pc);
                continue;
            }
            OpCode::CPUI_CBRANCH => {
                pc = if small(&v[1]) != 0 { jump(pc) } else { pc + 1 };
                continue;
            }
            OpCode::CPUI_STORE => {
                stores.push((small(&v[1]), v[2].clone()));
                st.write("ram", small(&v[1]), &v[2]);
                pc += 1;
                continue;
            }
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => resize(&v[0], size),
            OpCode::CPUI_INT_SEXT => {
                let fill = if v[0].last().is_some_and(|b| b & 0x80 != 0) { 0xff } else { 0 };
                (0..size).map(|i| *v[0].get(i).unwrap_or(&fill)).collect()
            }
            OpCode::CPUI_SUBPIECE => resize(&v[0][small(&v[1]) as usize..], size),
            OpCode::CPUI_INT_AND => v[0].iter().zip(&v[1]).map(|(a, b)| a & b).collect(),
            OpCode::CPUI_INT_ADD => add(&v[0], &v[1]),
            OpCode::CPUI_INT_MULT => {
                let k = small(&v[1]);
                (0..64).filter(|b| k >> b & 1 == 1).fold(vec![0; size], |acc, b| add(&acc, &shl(&v[0], b)))
            }
            OpCode::CPUI_INT_RIGHT => resize(&shr(&v[0], small(&v[1])), size),
            OpCode::CPUI_INT_EQUAL => vec![(v[0] == v[1]) as u8],
            OpCode::CPUI_INT_LESS => vec![(small(&v[0]) < small(&v[1])) as u8],
            other => panic!("unhandled {other:?}"),
        };
        let o = out.as_ref().unwrap();
        st.write(&o.0, o.1, &resize(&r, size));
        pc += 1;
    }
    stores
}

/// Element `j` of `v`, `size` bytes wide, as a signed value.
fn elem(v: &[u8], j: usize, size: usize) -> i64 {
    let mut b = v[j * size..(j + 1) * size].to_vec();
    let fill = if b[size - 1] & 0x80 != 0 { 0xff } else { 0 };
    b.resize(8, fill);
    i64::from_le_bytes(b.try_into().unwrap())
}

/// A scatter's stores and its opmask afterwards. `regs` sets registers; the index and data registers are
/// `index` and `data`, and the opmask `k` reads `mask`.
#[allow(clippy::too_many_arguments)]
fn scatter(mode: Mode, bytes: &[u8], text: &str, regs: &[(&str, u64)], index: (&str, Vec<u8>), data: (&str, Vec<u8>), k: &str, mask: u64) -> (Vec<(u64, Vec<u8>)>, u64) {
    let ops = check(mode, bytes, text);
    let mut st = State::default();
    for (name, value) in regs {
        let (off, size) = reg_in(mode, name);
        st.write("register", off, &resize(&value.to_le_bytes(), size as usize));
    }
    st.write("register", reg_in(mode, index.0).0, &index.1);
    st.write("register", reg_in(mode, data.0).0, &data.1);
    st.write("register", reg_in(mode, k).0, &mask.to_le_bytes());
    let stores = run_stores(&ops, &mut st);
    (stores, small(&st.read("register", reg_in(mode, k).0, 8)))
}

/// The stores a scatter of `n` elements makes: element j at addr(index j) when bit j of `mask` is set.
fn expected(n: usize, isz: usize, dsz: usize, index: &[u8], data: &[u8], mask: u64, addr: impl Fn(i64) -> u64) -> Vec<(u64, Vec<u8>)> {
    (0..n).filter(|j| mask >> j & 1 == 1).map(|j| (addr(elem(index, j, isz)), data[j * dsz..(j + 1) * dsz].to_vec())).collect()
}

fn dwords(v: &[i64]) -> Vec<u8> {
    resize(&v.iter().flat_map(|x| (*x as u32).to_le_bytes()).collect::<Vec<_>>(), 64)
}

fn qwords(v: &[u64]) -> Vec<u8> {
    resize(&v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>(), 64)
}

#[test]
fn a_scatter_stores_each_selected_element_at_its_own_address_in_order() {
    // vpscatterdd [rsi+zmm2*4-8]{k1},zmm1: repeated and negative indices; the later element is stored last
    let index = dwords(&[0, 0, 1, -1, 5, 5, 2, 3, -4, 9, 9, 100, 7, 7, 0, -2]);
    let data: Vec<u8> = (0..64u8).map(|i| 0x40 + i).collect();
    let bytes = [0x62, 0xf2, 0x7d, 0x49, 0xa0, 0x4c, 0x96, 0xfe];
    for mask in [0xffff, 0xa5c3, 0x8001, 0] {
        let (stores, k) = scatter(Mode::Long, &bytes, "VPSCATTERDD dword ptr [RSI + ZMM2*0x4 + -0x8]{K1}, ZMM1", &[("RSI", 0x10000)], ("ZMM2", index.clone()), ("ZMM1", data.clone()), "K1", mask);
        assert_eq!(stores, expected(16, 4, 4, &index, &data, mask, |x| (0x10000 - 8 + 4 * x) as u64), "mask={mask:#x}");
        assert_eq!(k, 0, "the opmask reads zero afterwards");
    }
    // vscatterqpd [rdi+zmm0*8]{k1},zmm1: eight qword indices
    let index = qwords(&[3, 0, u64::MAX, 7, 3, 1 << 20, 2, 5]);
    let (stores, _) = scatter(Mode::Long, &[0x62, 0xf2, 0xfd, 0x49, 0xa3, 0x0c, 0xc7], "VSCATTERQPD qword ptr [RDI + ZMM0*0x8]{K1}, ZMM1", &[("RDI", 0x20000)], ("ZMM0", index.clone()), ("ZMM1", data.clone()), "K1", 0xbd);
    assert_eq!(stores, expected(8, 8, 8, &index, &data, 0xbd, |x| (0x20000 + 8 * x) as u64));
    // vpscatterdq [rdi+xmm2*8]{k1},ymm3: four dword indices, four qwords
    let index = dwords(&[-1, 2, 0, 4]);
    let (stores, _) = scatter(Mode::Long, &[0x62, 0xf2, 0xfd, 0x29, 0xa0, 0x1c, 0xd7], "VPSCATTERDQ qword ptr [RDI + XMM2*0x8]{K1}, YMM3", &[("RDI", 0x30000)], ("ZMM2", index.clone()), ("ZMM3", data.clone()), "K1", 0xf);
    assert_eq!(stores, expected(4, 4, 8, &index, &data, 0xf, |x| (0x30000 + 8 * x) as u64));
}

#[test]
fn a_scatter_with_32_bit_addresses_wraps_each_sum_before_adding_the_segment_base() {
    // gs: vpscatterdd [edi+zmm0*4-8]{k1},zmm1 in 64-bit mode: the base is EDI, and each sum wraps to 32 bits
    let index = dwords(&[-20, -21, -22, -23, -24, -25, -26, -27, 1, 2, 3, 4, 5, 6, 7, 8]);
    let data: Vec<u8> = (0..64u8).map(|i| 0x40 + i).collect();
    let bytes = [0x67, 0x65, 0x62, 0xf2, 0x7d, 0x49, 0xa0, 0x4c, 0x87, 0xfe];
    let regs = [("RDI", 0xdead_0000_0000_0010), ("GS_OFFSET", 0x7000_0000_1000)];
    let (stores, _) = scatter(Mode::Long, &bytes, "VPSCATTERDD dword ptr GS:[EDI + ZMM0*0x4 + -0x8]{K1}, ZMM1", &regs, ("ZMM0", index.clone()), ("ZMM1", data.clone()), "K1", 0xffff);
    assert_eq!(stores, expected(16, 4, 4, &index, &data, 0xffff, |x| 0x7000_0000_1000 + ((0x10 - 8 + 4 * x) as u64 & 0xffff_ffff)));
    // vscatterqpd [eax+zmm0*8]{k1},zmm1 outside 64-bit mode: a qword index wraps to 32 bits too
    let index = qwords(&[1 << 32 | 1, 2, u64::MAX, 0x8000_0000_0000_0003, 4, 5, 6, 7]);
    for mode in [Mode::Compat, Mode::Legacy] {
        let (stores, k) = scatter(mode, &[0x62, 0xf2, 0xfd, 0x49, 0xa3, 0x0c, 0xc0], "VSCATTERQPD qword ptr [EAX + ZMM0*0x8]{K1}, ZMM1", &[("EAX", 0x20000)], ("ZMM0", index.clone()), ("ZMM1", data.clone()), "K1", 0xff);
        assert_eq!(stores, expected(8, 8, 8, &index, &data, 0xff, |x| 0x20000u64.wrapping_add((x as u64).wrapping_mul(8)) & 0xffff_ffff), "{mode:?}");
        assert_eq!(k, 0, "{mode:?}");
    }
}

#[test]
fn a_scatter_displacement_takes_the_n_of_its_tuple() {
    // [rsi+zmm2*4-8] with disp8 -2: N is 4 for a dword element and 8 for a qword one, in the text and the stores
    let index = dwords(&[0; 16]);
    let data: Vec<u8> = (0..64u8).collect();
    for (bytes, text, dsz) in [
        (&[0x62, 0xf2, 0x7d, 0x49, 0xa2, 0x4c, 0x96, 0xfe][..], "VSCATTERDPS dword ptr [RSI + ZMM2*0x4 + -0x8]{K1}, ZMM1", 4i64),
        (&[0x62, 0xf2, 0xfd, 0x49, 0xa2, 0x4c, 0x96, 0xfe][..], "VSCATTERDPD qword ptr [RSI + YMM2*0x4 + -0x10]{K1}, ZMM1", 8),
    ] {
        let (stores, _) = scatter(Mode::Long, bytes, text, &[("RSI", 0x10000)], ("ZMM2", index.clone()), ("ZMM1", data.clone()), "K1", 1);
        assert_eq!(stores, vec![(0x10000 - 2 * dsz as u64, data[..dsz as usize].to_vec())], "{text}");
    }
}
