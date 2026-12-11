//! EVEX stores and blends under an opmask, run through a small p-code evaluator.
//! A masked vector store is modelled as a full-width read-modify-write: it leaves
//! the masked-off elements of memory with their old value, but rewrites them,
//! where the CPU does not access them. A blend takes masked-off lanes from its
//! first source, and the EVEX `VMOVSD` store happens only when mask bit 0 is set
//! (or there is no mask).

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
        "synthetic-x86-evex-masked-store"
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

const RDI: u64 = 0x38;
const K1: u64 = 0x83c;
const MEM: u64 = 0x2000;

fn zmm(n: u64) -> u64 {
    0x1200 + 0x40 * n
}

/// Byte-addressed machine state; a byte never written reads as zero. Also counts the STOREs run.
#[derive(Default)]
struct State(HashMap<(String, u64), u8>, usize);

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

fn int(bytes: &[u8]) -> u128 {
    assert!(bytes.len() <= 16, "{}-byte arithmetic", bytes.len());
    bytes.iter().rev().fold(0, |acc, b| acc << 8 | *b as u128)
}

fn bytes(value: u128, size: u32) -> Vec<u8> {
    (0..size).map(|i| if i < 16 { (value >> (8 * i)) as u8 } else { 0 }).collect()
}

/// Runs one instruction's p-code. A CALLOTHER returns its last operand, which is what the
/// unmasked move, store and blend operations used here compute.
fn run(ops: &[Op], st: &mut State) {
    let mut pc = 0;
    while let Some((code, out, ins)) = ops.get(pc) {
        pc += 1;
        let v: Vec<Vec<u8>> = ins.iter().map(|i| st.value(i)).collect();
        let size = out.as_ref().map_or(0, |o| o.2);
        let mask = |x: u128| if size >= 16 { x } else { x & ((1u128 << (8 * size)) - 1) };
        let r = match code {
            OpCode::CPUI_STORE => {
                st.write("ram", int(&v[1]) as u64, &v[2]);
                st.1 += 1;
                continue;
            }
            // a branch within the instruction: the constant is a signed op offset
            OpCode::CPUI_CBRANCH if ins[0].0 == "const" => {
                if int(&v[1]) != 0 {
                    pc = (pc as i64 - 1 + ins[0].1 as u32 as i32 as i64) as usize;
                }
                continue;
            }
            // space 0 is the constant space: an unmasked AVXOpMask loads its all-ones constant from it
            OpCode::CPUI_LOAD if int(&v[0]) == 0 => resize(&v[1], size as usize),
            OpCode::CPUI_LOAD => st.read("ram", int(&v[1]) as u64, size),
            OpCode::CPUI_CALLOTHER => resize(v.last().unwrap(), size as usize),
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => resize(&v[0], size as usize),
            OpCode::CPUI_SUBPIECE => resize(&v[0][int(&v[1]) as usize..], size as usize),
            OpCode::CPUI_PIECE => [v[1].clone(), v[0].clone()].concat(),
            OpCode::CPUI_INT_AND => bytes(int(&v[0]) & int(&v[1]), size),
            OpCode::CPUI_INT_OR => bytes(int(&v[0]) | int(&v[1]), size),
            OpCode::CPUI_INT_XOR => bytes(int(&v[0]) ^ int(&v[1]), size),
            OpCode::CPUI_INT_NEGATE => bytes(mask(!int(&v[0])), size),
            OpCode::CPUI_INT_2COMP => bytes(mask(int(&v[0]).wrapping_neg()), size),
            OpCode::CPUI_INT_ADD => bytes(mask(int(&v[0]).wrapping_add(int(&v[1]))), size),
            OpCode::CPUI_INT_MULT => bytes(mask(int(&v[0]).wrapping_mul(int(&v[1]))), size),
            OpCode::CPUI_INT_LEFT => bytes(mask(int(&v[0]).checked_shl(int(&v[1]) as u32).unwrap_or(0)), size),
            OpCode::CPUI_INT_RIGHT => bytes(int(&v[0]).checked_shr(int(&v[1]) as u32).unwrap_or(0), size),
            OpCode::CPUI_INT_EQUAL => bytes((int(&v[0]) == int(&v[1])) as u128, size),
            OpCode::CPUI_INT_NOTEQUAL => bytes((int(&v[0]) != int(&v[1])) as u128, size),
            OpCode::CPUI_BOOL_NEGATE => bytes((int(&v[0]) == 0) as u128, size),
            OpCode::CPUI_BOOL_AND => bytes(int(&v[0]) & int(&v[1]) & 1, size),
            OpCode::CPUI_BOOL_OR => bytes((int(&v[0]) | int(&v[1])) & 1, size),
            other => panic!("unhandled {other:?}"),
        };
        let o = out.as_ref().unwrap();
        st.write(&o.0, o.1, &r);
    }
}

/// ZMM0-3 hold distinct bytes, K1 holds `k`, RDI points at MEM, and MEM holds 64 distinct bytes.
fn start(k: u64) -> State {
    let mut st = State::default();
    for n in 0..4u64 {
        let z: Vec<u8> = (0..64u64).map(|i| (0x10 + 0x40 * n + i) as u8).collect();
        st.write("register", zmm(n), &z);
    }
    st.write("register", K1, &k.to_le_bytes());
    st.write("register", RDI, &MEM.to_le_bytes());
    st.write("ram", MEM, &(0..64u8).map(|i| 0xc0 ^ i).collect::<Vec<_>>());
    st
}

/// Decodes `bytes` in 64-bit mode, checks its text, and runs it from `start(k)`.
fn exec(bytes: &[u8], text: &str, k: u64) -> State {
    let (length, t, ops) = decode(Mode::Long, bytes).unwrap_or_else(|| panic!("{bytes:02x?} does not decode"));
    assert_eq!((length as usize, t.as_str()), (bytes.len(), text));
    let mut st = start(k);
    run(&ops, &mut st);
    st
}

/// The expected bytes: element i of `size`-byte elements comes from `set` when bit i of `k` is set,
/// otherwise from `clear`.
fn merge(set: &[u8], clear: &[u8], size: usize, k: u64) -> Vec<u8> {
    (0..set.len()).map(|i| if k >> (i / size) & 1 == 1 { set[i] } else { clear[i] }).collect()
}

// (mnemonic, prefix byte 2 (pp|W), element size) of the EVEX 0F 7F stores
const STORES: [(&str, u8, usize); 6] = [
    ("VMOVDQA32", 0x7d, 4),
    ("VMOVDQA64", 0xfd, 8),
    ("VMOVDQU8", 0x7f, 1),
    ("VMOVDQU16", 0xff, 2),
    ("VMOVDQU32", 0x7e, 4),
    ("VMOVDQU64", 0xfe, 8),
];

/// The ram LOADs and STOREs of one instruction's p-code, as (count, size of the first).
fn memory_ops(ops: &[Op], code: OpCode) -> (usize, u32) {
    let ram = |v: &(String, u64, u32)| v.0 == "const" && v.1 != 0;
    let hits: Vec<u32> = ops
        .iter()
        .filter(|(c, _, ins)| *c == code && ram(&ins[0]))
        .map(|(_, out, ins)| out.as_ref().map_or_else(|| ins[2].2, |o| o.2))
        .collect();
    (hits.len(), hits.first().copied().unwrap_or(0))
}

// A masked vector store is a full-width read-modify-write: the masked-off elements keep their
// old value, but they appear as rewrites, where the CPU does not access them.
#[test]
fn a_masked_0x7f_store_merges_the_selected_elements_into_memory() {
    for (mn, p1, size) in STORES {
        for k in [0x0000_0000_0000_8001u64, 0x5a, 0x3, 0] {
            let st = exec(&[0x62, 0xf1, p1, 0x09, 0x7f, 0x07], &format!("{mn} xmmword ptr [RDI]{{K1}}, XMM0"), k);
            let want = merge(&start(0).read("register", zmm(0), 16), &start(0).read("ram", MEM, 16), size, k);
            assert_eq!(st.read("ram", MEM, 64), [want, start(0).read("ram", MEM + 16, 48)].concat(), "{mn} k={k:#x}");
        }
        let ops = decode(Mode::Long, &[0x62, 0xf1, p1, 0x09, 0x7f, 0x07]).unwrap().2;
        assert_eq!(memory_ops(&ops, OpCode::CPUI_LOAD), (1, 16), "{mn} reads the whole vector");
        assert_eq!(memory_ops(&ops, OpCode::CPUI_STORE), (1, 16), "{mn} writes the whole vector");
        let st = exec(&[0x62, 0xf1, p1, 0x08, 0x7f, 0x07], &format!("{mn} xmmword ptr [RDI], XMM0"), 0);
        assert_eq!(st.read("ram", MEM, 16), start(0).read("register", zmm(0), 16), "{mn} unmasked");
    }
}

#[test]
fn a_masked_512_bit_store_merges_through_one_full_width_mask() {
    // vmovdqu8/16/32/64 zmmword ptr [rdi]{k1}, zmm0: one merge of the whole vector, not one per element
    for (mn, p1) in [("VMOVDQU8", 0x7f), ("VMOVDQU16", 0xff), ("VMOVDQU32", 0x7e), ("VMOVDQU64", 0xfe)] {
        let bytes = [0x62, 0xf1, p1, 0x49, 0x7f, 0x07];
        let (length, text, ops) = decode(Mode::Long, &bytes).unwrap();
        assert_eq!((length as usize, text.as_str()), (bytes.len(), format!("{mn} zmmword ptr [RDI]{{K1}}, ZMM0").as_str()));
        assert_eq!(memory_ops(&ops, OpCode::CPUI_LOAD), (1, 64), "{mn}");
        assert_eq!(memory_ops(&ops, OpCode::CPUI_STORE), (1, 64), "{mn}");
        let merges = ops.iter().filter(|(c, o, _)| *c == OpCode::CPUI_INT_OR && o.as_ref().is_some_and(|o| o.2 == 64)).count();
        // 7 ORs assemble the 64-byte mask from its qwords, and 1 merges
        assert_eq!(merges, 8, "{mn}: {ops:?}");
        assert!(ops.len() < 120, "{mn}: {} ops", ops.len());
    }
}

#[test]
fn a_0x7f_register_destination_merges_or_zeroes_and_clears_the_upper_bits() {
    for (mn, p1, size) in STORES {
        let k = 0x5a;
        let st = exec(&[0x62, 0xf1, p1, 0x09, 0x7f, 0xcb], &format!("{mn} XMM3{{K1}}, XMM1"), k);
        let want = merge(&start(0).read("register", zmm(1), 16), &start(0).read("register", zmm(3), 16), size, k);
        assert_eq!(st.read("register", zmm(3), 64), resize(&want, 64), "{mn} merge");
        let st = exec(&[0x62, 0xf1, p1, 0x89, 0x7f, 0xcb], &format!("{mn} XMM3{{K1}}{{z}}, XMM1"), k);
        let want = merge(&start(0).read("register", zmm(1), 16), &[0; 16], size, k);
        assert_eq!(st.read("register", zmm(3), 64), resize(&want, 64), "{mn} zero");
    }
}

#[test]
fn a_blend_takes_masked_off_lanes_from_its_first_source() {
    // vpblendm*/vblendmp* xmm2{k1}, xmm0, xmm1
    for (mn, op, w, size) in [
        ("VPBLENDMB", 0x66, 0x7d, 1),
        ("VPBLENDMW", 0x66, 0xfd, 2),
        ("VPBLENDMD", 0x64, 0x7d, 4),
        ("VPBLENDMQ", 0x64, 0xfd, 8),
        ("VBLENDMPS", 0x65, 0x7d, 4),
        ("VBLENDMPD", 0x65, 0xfd, 8),
    ] {
        for k in [0x5a, 0x1, 0] {
            let st = exec(&[0x62, 0xf2, w, 0x09, op, 0xd1], &format!("{mn} XMM2{{K1}}, XMM0, XMM1"), k);
            let want = merge(&start(0).read("register", zmm(1), 16), &start(0).read("register", zmm(0), 16), size, k);
            assert_eq!(st.read("register", zmm(2), 64), resize(&want, 64), "{mn} k={k:#x}");
        }
    }
}

#[test]
fn the_evex_vmovsd_store_happens_only_when_mask_bit_0_is_set() {
    let src = start(0).read("register", zmm(0), 8);
    let old = start(0).read("ram", MEM, 8);
    let st = exec(&[0x62, 0xf1, 0xff, 0x08, 0x11, 0x07], "VMOVSD qword ptr [RDI], XMM0", 0);
    assert_eq!((st.read("ram", MEM, 8), st.1), (src.clone(), 1));
    let ops = decode(Mode::Long, &[0x62, 0xf1, 0xff, 0x08, 0x11, 0x07]).unwrap().2;
    assert_eq!(memory_ops(&ops, OpCode::CPUI_LOAD).0, 0, "an unmasked store reads nothing: {ops:?}");
    for (k, want, stores) in [(1u64, &src, 1), (0, &old, 0), (0xfe, &old, 0)] {
        let st = exec(&[0x62, 0xf1, 0xff, 0x09, 0x11, 0x07], "VMOVSD qword ptr [RDI]{K1}, XMM0", k);
        assert_eq!((&st.read("ram", MEM, 8), st.1), (want, stores), "k={k:#x}");
    }
    // vmovsd xmm3, xmm2, xmm1 (0x11 form): ModRM.rm is the destination
    let st = exec(&[0x62, 0xf1, 0xef, 0x08, 0x11, 0xcb], "VMOVSD XMM3, XMM2, XMM1", 0);
    let want = [start(0).read("register", zmm(1), 8), start(0).read("register", zmm(2) + 8, 8)].concat();
    assert_eq!(st.read("register", zmm(3), 64), resize(&want, 64));
    assert_eq!(st.read("register", zmm(1), 64), start(0).read("register", zmm(1), 64));
}

#[test]
fn the_512_bit_0x11_register_forms_name_zmm_registers() {
    for (mn, p1) in [("VMOVUPS", 0x7c), ("VMOVUPD", 0xfd)] {
        let st = exec(&[0x62, 0xf1, p1, 0x48, 0x11, 0xcb], &format!("{mn} ZMM3, ZMM1"), 0);
        assert_eq!(st.read("register", zmm(3), 64), start(0).read("register", zmm(1), 64), "{mn}");
    }
}
