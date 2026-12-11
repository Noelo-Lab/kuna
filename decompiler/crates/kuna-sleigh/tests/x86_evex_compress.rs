//! EVEX compress and VCVTPS2PH, run through a small p-code evaluator with integers as wide as a
//! ZMM register. A compress packs the elements its opmask selects, in order, into the low
//! elements of its destination; a memory destination receives only those elements, and a
//! register keeps or zeroes the rest. VCVTPS2PH writes four halves from an XMM source and
//! eight from a YMM source.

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
        "synthetic-x86-evex-compress"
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

/// A small value (a count, an offset or a flag) as an integer.
fn small(bytes: &[u8]) -> u64 {
    assert!(bytes.iter().skip(8).all(|b| *b == 0), "a wide operand where a small one was expected");
    bytes.iter().take(8).rev().fold(0, |acc, b| acc << 8 | *b as u64)
}

fn shl(v: &[u8], n: u64) -> Vec<u8> {
    let bits = 8 * v.len() as u64;
    (0..bits)
        .map(|i| i >= n && v[((i - n) / 8) as usize] >> ((i - n) % 8) & 1 == 1)
        .collect::<Vec<_>>()
        .chunks(8)
        .map(|c| c.iter().enumerate().fold(0u8, |acc, (j, b)| acc | (*b as u8) << j))
        .collect()
}

fn shr(v: &[u8], n: u64) -> Vec<u8> {
    let bits = 8 * v.len() as u64;
    (0..bits)
        .map(|i| i + n < bits && v[((i + n) / 8) as usize] >> ((i + n) % 8) & 1 == 1)
        .collect::<Vec<_>>()
        .chunks(8)
        .map(|c| c.iter().enumerate().fold(0u8, |acc, (j, b)| acc | (*b as u8) << j))
        .collect()
}

fn add(a: &[u8], b: &[u8], negate_b: bool) -> Vec<u8> {
    let mut carry = negate_b as u16;
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            let s = *x as u16 + if negate_b { !*y } else { *y } as u16 + carry;
            carry = s >> 8;
            s as u8
        })
        .collect()
}

/// Runs one instruction's p-code. A CALLOTHER returns 0xab in every byte.
fn run(ops: &[Op], st: &mut State) {
    let mut pc = 0;
    let mut steps = 0;
    while let Some((code, out, ins)) = ops.get(pc) {
        pc += 1;
        steps += 1;
        assert!(steps < 100_000, "the p-code does not terminate");
        let v: Vec<Vec<u8>> = ins.iter().map(|i| st.value(i)).collect();
        let size = out.as_ref().map_or(0, |o| o.2) as usize;
        let bitwise = |f: fn(u8, u8) -> u8| v[0].iter().zip(&v[1]).map(|(a, b)| f(*a, *b)).collect::<Vec<u8>>();
        let r = match code {
            OpCode::CPUI_STORE => {
                st.write("ram", small(&v[1]), &v[2]);
                st.1 += 1;
                continue;
            }
            // a branch within the instruction: the constant is a signed op offset
            OpCode::CPUI_CBRANCH if ins[0].0 == "const" => {
                if small(&v[1]) != 0 {
                    pc = (pc as i64 - 1 + ins[0].1 as u32 as i32 as i64) as usize;
                }
                continue;
            }
            // space 0 is the constant space: an unmasked AVXOpMask loads its all-ones constant from it
            OpCode::CPUI_LOAD if small(&v[0]) == 0 => resize(&v[1], size),
            OpCode::CPUI_LOAD => st.read("ram", small(&v[1]), size as u32),
            OpCode::CPUI_CALLOTHER => vec![0xab; size],
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => resize(&v[0], size),
            OpCode::CPUI_SUBPIECE => resize(&v[0][small(&v[1]) as usize..], size),
            OpCode::CPUI_PIECE => [v[1].clone(), v[0].clone()].concat(),
            OpCode::CPUI_INT_AND => bitwise(|a, b| a & b),
            OpCode::CPUI_INT_OR => bitwise(|a, b| a | b),
            OpCode::CPUI_INT_XOR => bitwise(|a, b| a ^ b),
            OpCode::CPUI_INT_NEGATE => v[0].iter().map(|a| !a).collect(),
            OpCode::CPUI_INT_ADD => add(&v[0], &v[1], false),
            OpCode::CPUI_INT_SUB => add(&v[0], &v[1], true),
            OpCode::CPUI_INT_MULT => resize(&small(&v[0]).wrapping_mul(small(&v[1])).to_le_bytes(), size),
            OpCode::CPUI_INT_LEFT => shl(&v[0], small(&v[1])),
            OpCode::CPUI_INT_RIGHT => shr(&v[0], small(&v[1])),
            OpCode::CPUI_INT_EQUAL => vec![(v[0] == v[1]) as u8],
            OpCode::CPUI_INT_NOTEQUAL => vec![(v[0] != v[1]) as u8],
            OpCode::CPUI_INT_LESS => vec![(small(&v[0]) < small(&v[1])) as u8],
            OpCode::CPUI_BOOL_NEGATE => vec![(small(&v[0]) == 0) as u8],
            other => panic!("unhandled {other:?}"),
        };
        let o = out.as_ref().unwrap();
        st.write(&o.0, o.1, &resize(&r, size));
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

/// Decodes `bytes` in `mode`, checks its text, and runs it from `start(k)`.
fn exec(mode: Mode, bytes: &[u8], text: &str, k: u64) -> State {
    let (length, t, ops) = decode(mode, bytes).unwrap_or_else(|| panic!("{bytes:02x?} does not decode"));
    assert_eq!((length as usize, t.as_str()), (bytes.len(), text));
    let mut st = start(k);
    run(&ops, &mut st);
    st
}

/// The elements of `src` (`size` bytes each) whose bit of `k` is set, in order.
fn packed(src: &[u8], size: usize, k: u64) -> Vec<u8> {
    src.chunks(size).enumerate().filter(|(i, _)| k >> i & 1 == 1).flat_map(|(_, e)| e.to_vec()).collect()
}

// (mnemonic, EVEX map byte, pp|W byte, opcode, element size)
const COMPRESSES: [(&str, u8, u8, usize); 6] = [
    ("VPCOMPRESSB", 0x7d, 0x63, 1),
    ("VPCOMPRESSW", 0xfd, 0x63, 2),
    ("VPCOMPRESSD", 0x7d, 0x8b, 4),
    ("VPCOMPRESSQ", 0xfd, 0x8b, 8),
    ("VCOMPRESSPS", 0x7d, 0x8a, 4),
    ("VCOMPRESSPD", 0xfd, 0x8a, 8),
];

const MASKS: [u64; 5] = [0x5a5a_5a5a_5a5a_5a5a, 0x8000_0000_0000_0001, 0xffff_ffff_ffff_ffff, 0, 0x0123_4567_89ab_cdef];

const WIDTHS: [(u8, &str, &str, usize); 3] = [(0x00, "xmmword", "XMM", 16), (0x20, "ymmword", "YMM", 32), (0x40, "zmmword", "ZMM", 64)];

#[test]
fn a_compress_store_writes_only_the_selected_elements_packed() {
    for (mn, p1, op, size) in COMPRESSES {
        for (l, ptr, reg, vl) in WIDTHS {
            for k in MASKS {
                let k = if vl / size == 64 { k } else { k & ((1 << (vl / size)) - 1) };
                let st = exec(Mode::Long, &[0x62, 0xf2, p1, 0x09 | l, op, 0x07], &format!("{mn} {ptr} ptr [RDI]{{K1}}, {reg}0"), k);
                let want = packed(&start(0).read("register", zmm(0), vl as u32), size, k);
                let old = start(0).read("ram", MEM, 64);
                assert_eq!(st.read("ram", MEM, 64), [want.clone(), old[want.len()..].to_vec()].concat(), "{mn} {reg} k={k:#x}");
                assert_eq!(st.1, want.len() / size, "{mn} {reg} k={k:#x}: one store per selected element");
            }
        }
    }
}

#[test]
fn a_register_compress_packs_and_keeps_or_zeroes_the_rest() {
    for (mn, p1, op, size) in COMPRESSES {
        for (l, _, reg, vl) in WIDTHS {
            for k in MASKS {
                let k = if vl / size == 64 { k } else { k & ((1 << (vl / size)) - 1) };
                let src = start(0).read("register", zmm(1), vl as u32);
                let want = packed(&src, size, k);
                let st = exec(Mode::Long, &[0x62, 0xf2, p1, 0x09 | l, op, 0xcb], &format!("{mn} {reg}3{{K1}}, {reg}1"), k);
                let old = start(0).read("register", zmm(3), vl as u32);
                let merged = [want.clone(), old[want.len()..].to_vec()].concat();
                assert_eq!(st.read("register", zmm(3), 64), resize(&merged, 64), "{mn} {reg} k={k:#x} merge");
                let st = exec(Mode::Long, &[0x62, 0xf2, p1, 0x89 | l, op, 0xcb], &format!("{mn} {reg}3{{K1}}{{z}}, {reg}1"), k);
                assert_eq!(st.read("register", zmm(3), 64), resize(&want, 64), "{mn} {reg} k={k:#x} zero");
            }
            // without a mask a compress copies its source
            let st = exec(Mode::Long, &[0x62, 0xf2, p1, 0x08 | l, op, 0xcb], &format!("{mn} {reg}3, {reg}1"), 0);
            assert_eq!(st.read("register", zmm(3), 64), resize(&start(0).read("register", zmm(1), vl as u32), 64), "{mn} {reg}");
        }
    }
}

#[test]
fn a_compress_runs_the_same_outside_64_bit_mode() {
    for mode in [Mode::Compat, Mode::Legacy] {
        let (length, text, ops) = decode(mode, &[0x62, 0xf2, 0x7d, 0x49, 0x8b, 0x07]).unwrap();
        assert_eq!((length, text.as_str()), (6, "VPCOMPRESSD zmmword ptr [EDI]{K1}, ZMM0"));
        let mut st = start(0x8005);
        // x86.sla keeps EDI at 0x1c; x86-64.sla reads it from the low half of RDI
        st.write("register", 0x1c, &(MEM as u32).to_le_bytes());
        run(&ops, &mut st);
        let want = packed(&start(0).read("register", zmm(0), 64), 4, 0x8005);
        assert_eq!(st.read("ram", MEM, 12), want, "{mode:?}");
        assert_eq!(st.read("ram", MEM + 12, 4), start(0).read("ram", MEM + 12, 4), "{mode:?}");
    }
}

#[test]
fn vcvtps2ph_writes_four_halves_from_xmm_and_eight_from_ymm() {
    let halves = |n: usize| [vec![0xab; 2 * n], vec![0; 64 - 2 * n]].concat();
    // VEX: vcvtps2ph xmm3, xmm1, 0 / [rdi], xmm1 / xmm3, ymm1
    let st = exec(Mode::Long, &[0xc4, 0xe3, 0x79, 0x1d, 0xcb, 0x00], "VCVTPS2PH XMM3, XMM1, 0x0", 0);
    assert_eq!(st.read("register", zmm(3), 64), halves(4));
    let st = exec(Mode::Long, &[0xc4, 0xe3, 0x79, 0x1d, 0x0f, 0x00], "VCVTPS2PH qword ptr [RDI], XMM1, 0x0", 0);
    assert_eq!((st.read("ram", MEM, 16), st.1), ([vec![0xab; 8], start(0).read("ram", MEM + 8, 8)].concat(), 1));
    let st = exec(Mode::Long, &[0xc4, 0xe3, 0x7d, 0x1d, 0xcb, 0x00], "VCVTPS2PH XMM3, YMM1, 0x0", 0);
    assert_eq!(st.read("register", zmm(3), 64), halves(8));
    // EVEX: vcvtps2ph xmm3, xmm1 / xmm3, ymm1 / ymm3, zmm1
    let st = exec(Mode::Long, &[0x62, 0xf3, 0x7d, 0x08, 0x1d, 0xcb, 0x00], "VCVTPS2PH XMM3, XMM1, 0x0", 0);
    assert_eq!(st.read("register", zmm(3), 64), halves(4));
    let st = exec(Mode::Long, &[0x62, 0xf3, 0x7d, 0x28, 0x1d, 0xcb, 0x00], "VCVTPS2PH XMM3, YMM1, 0x0", 0);
    assert_eq!(st.read("register", zmm(3), 64), halves(8));
    let st = exec(Mode::Long, &[0x62, 0xf3, 0x7d, 0x48, 0x1d, 0xcb, 0x00], "VCVTPS2PH YMM3, ZMM1, 0x0", 0);
    assert_eq!(st.read("register", zmm(3), 64), halves(16));
}
