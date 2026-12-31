//! AndeStar V5 EXEC.IT and NEXEC.IT with a known instruction table. Every word
//! is hand-encoded from the ISA specification; no firmware bytes are used.
use std::{cell::RefCell, path::PathBuf, rc::Rc};

use kuna_base::{address::Address, space::AddrSpace};
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulatePcodeCache},
    globalcontext::ContextInternal,
    kuna_mappedimage::{MappedBytes, MappedLoadImage, MappedRegion},
    memstate::{MemoryHashOverlay, MemoryState},
    sleigh::Sleigh,
    translate::Translate,
};

const TABLE: u32 = 0x0003_1000;
/// Above 2 MiB, so a table JAL has site address bits to keep.
const SITE: u32 = 0x0064_2346;
const DATA: u32 = 0x0005_0000;

fn engine(regions: &[(u32, Vec<u8>)], context: &[(&str, u32)]) -> Sleigh {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../specs/Ghidra/Processors/RISCV/data/languages/andestar_v5.sla");
    let mut sleigh = Sleigh::new(Box::new(MappedLoadImage::new("empty", MappedBytes::new(Vec::new()).unwrap())), Box::new(ContextInternal::new()));
    sleigh.initialize_from_sla(&std::fs::read(path).unwrap()).unwrap();
    let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
    let regions = regions.iter().map(|(at, bytes)| MappedRegion::bytes(u64::from(*at), bytes.clone()));
    let mut image = MappedLoadImage::new("table", MappedBytes::new(regions.collect()).unwrap());
    image.attach_to_space(ram);
    sleigh.set_loader(Box::new(image));
    sleigh.set_context_default("MXL", 1);
    for (name, value) in context {
        sleigh.set_context_default(name, *value);
    }
    sleigh
}

fn known(newer: u32) -> [(&'static str, u32); 3] {
    [("xtable", 1), ("uitb", TABLE >> 2), ("ecdv", newer)]
}

/// EXEC.IT for table entry `index`: 100 imm[10|4:3|8] imm[11] 0 imm[7:6|2|9|5] 00
fn exec_it(index: u32) -> u16 {
    let bit = |n: u32| (index << 2 >> n & 1) as u16;
    0x8000 | bit(10) << 12 | bit(4) << 11 | bit(3) << 10 | bit(8) << 9 | bit(11) << 8
        | bit(7) << 6 | bit(6) << 5 | bit(2) << 4 | bit(9) << 3 | bit(5) << 2
}

/// NEXEC.IT: 100 1 imm[4:3|8] imm[11] imm[10] imm[7:6|2|9|5] 00
fn nexec_it(index: u32) -> u16 {
    exec_it(index) & !(1 << 12) | 1 << 12 | ((index >> 8 & 1) as u16) << 7
}

fn text(engine: &Sleigh, at: u32) -> Result<String, String> {
    let ram = Rc::clone(engine.base().manager().get_space_by_name("ram").unwrap());
    let (mut mnemonic, mut body) = (String::new(), String::new());
    let length = engine
        .print_assembly_into(&Address::new(ram, u64::from(at)), &mut mnemonic, &mut body)
        .map_err(|e| e.explain().to_string())?;
    assert_eq!(length, 2);
    Ok(format!("{mnemonic} {body}"))
}

#[derive(Debug, PartialEq)]
struct Outcome {
    pc: u32,
    registers: Vec<u32>,
    data: Vec<u32>,
    mstatus: u32,
}

const REGISTERS: [&str; 31] = [
    "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4", "a5", "a6",
    "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4", "t5", "t6",
];
const A0: usize = 9;
/// Byte offset of CSR 0x300 in a space of four-byte words.
const MSTATUS: u64 = 0x300 * 4;

/// Execute the instruction at `site` with recognisable registers and data.
fn run(trans: &Rc<Sleigh>, site: u32, [gp, a1, a2]: [u32; 3]) -> Outcome {
    let manager = trans.base().manager_rc();
    let trans: Rc<dyn Translate> = Rc::clone(trans) as _;
    let space = |name: &str| Rc::clone(manager.get_space_by_name(name).unwrap());
    let ram: Rc<AddrSpace> = space("ram");
    let mut state = MemoryState::new(Rc::clone(&trans));
    for name in ["ram", "register", "unique", "csreg"] {
        state.set_memory_bank(Rc::new(RefCell::new(MemoryHashOverlay::new(space(name), 8, 64, 256, None))));
    }
    for (i, name) in REGISTERS.iter().enumerate() {
        state.set_value_by_name(name, 0x8123_4500 + 0x0101_0011 * i as u64).unwrap();
    }
    for (name, value) in [("gp", gp), ("s0", DATA), ("a1", a1), ("a2", a2)] {
        state.set_value_by_name(name, u64::from(value)).unwrap();
    }
    for i in 0..16 {
        state.set_value(&ram, u64::from(DATA) - 32 + i * 4, 4, 0x89ab_cdef ^ (i * 0x1111_1111)).unwrap();
    }
    let csreg = space("csreg");
    state.set_value(&csreg, MSTATUS, 4, 0x1888).unwrap();
    let state = Rc::new(RefCell::new(state));
    let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
    let mut emulator = EmulatePcodeCache::new(trans, Rc::clone(&manager), Rc::clone(&state), breaks);
    emulator.set_execute_address(&Address::new(Rc::clone(&ram), u64::from(site))).unwrap();
    emulator.execute_instruction().unwrap();
    let state = state.borrow();
    Outcome {
        pc: emulator.get_execute_address().get_offset() as u32,
        registers: REGISTERS.iter().map(|name| state.get_value_by_name(name).unwrap() as u32).collect(),
        data: (0..16).map(|i| state.get_value(&ram, u64::from(DATA) - 32 + i * 4, 4).unwrap() as u32).collect(),
        mstatus: state.get_value(&csreg, MSTATUS, 4).unwrap() as u32,
    }
}

/// The emulator lifts the next instruction too, so `c.nop`s follow each one.
fn code(bytes: &[u8]) -> Vec<u8> {
    [bytes, &[1, 0].repeat(16)].concat()
}

/// Execute `word` from table entry 0x155, which may jump to `target`.
fn from_table(word: u32, target: Option<u32>, a1: u32) -> Outcome {
    let mut regions = vec![
        (TABLE + 0x155 * 4, word.to_le_bytes().to_vec()),
        (SITE, code(&exec_it(0x155).to_le_bytes())),
    ];
    regions.extend(target.map(|at| (at, code(&[]))));
    run(&Rc::new(engine(&regions, &known(0))), SITE, [DATA, a1, 0])
}

/// Each case is a table word, the ordinary instruction it must act like, and gp, a1 and a2.
fn assert_acts_like(cases: &[(u32, u32, [u32; 3])]) {
    let site = |n: usize| SITE + 64 * n as u32;
    let each = || cases.iter().enumerate();
    let mut regions = vec![(TABLE, cases.iter().flat_map(|case| case.0.to_le_bytes()).collect())];
    regions.extend(each().map(|(n, _)| (site(n), code(&exec_it(n as u32).to_le_bytes()))));
    let table = Rc::new(engine(&regions, &known(0)));
    let regions: Vec<_> = each().map(|(n, case)| (site(n), code(&case.1.to_le_bytes()))).collect();
    let ordinary = Rc::new(engine(&regions, &[]));
    for (n, &(word, reference, inputs)) in each() {
        let expected = run(&ordinary, site(n), inputs);
        assert_eq!(expected.pc, site(n) + 4, "{reference:08x}");
        let actual = run(&table, site(n), inputs);
        assert_eq!(actual, Outcome { pc: site(n) + 2, ..expected }, "{word:08x} {inputs:x?}");
    }
}

const fn r(op: u32, f3: u32, f7: u32, rd: u32, rs1: u32, rs2: u32) -> u32 {
    f7 << 25 | rs2 << 20 | rs1 << 15 | f3 << 12 | rd << 7 | op
}
const fn i(op: u32, f3: u32, rd: u32, rs1: u32, imm: i32) -> u32 {
    (imm as u32) << 20 | rs1 << 15 | f3 << 12 | rd << 7 | op
}

#[test]
fn each_index_bit_selects_its_own_entry() {
    // li a0,n+1 in entry n
    let table: Vec<u8> = (1..=1024).flat_map(|n| i(0x13, 0, 10, 0, n).to_le_bytes()).collect();
    let indices: Vec<u32> = (0..10).map(|bit| 1 << bit).chain([0, 0x155, 0x2aa, 1023]).collect();
    for (newer, encode, name) in [(0, exec_it as fn(u32) -> u16, "exec.it"), (1, nexec_it, "nexec.it")] {
        let code = indices.iter().flat_map(|&n| encode(n).to_le_bytes()).collect();
        let engine = engine(&[(TABLE, table.clone()), (SITE, code)], &known(newer));
        for (slot, index) in indices.iter().enumerate() {
            assert_eq!(text(&engine, SITE + 2 * slot as u32).unwrap(), format!("{name} li a0,{:#x}", index + 1));
        }
    }
    // The assembler's encodings of the first and last entries.
    assert_eq!((exec_it(0), exec_it(1023), nexec_it(1023)), (0x8000, 0x9f7c, 0x9ffc));
}

#[test]
fn a_table_instruction_acts_as_if_it_stood_at_the_site() {
    let mut words = Vec::new();
    for f3 in 0..8 {
        words.push(r(0x33, f3, 0, 10, 11, 12)); // add .. and
        words.push(r(0x33, f3, 1, 10, 11, 12)); // mul .. remu
        if f3 != 1 && f3 != 5 {
            words.extend([-1, 0, 5, -2048].map(|imm| i(0x13, f3, 10, 11, imm)));
        }
    }
    words.extend([r(0x33, 0, 0x20, 10, 11, 12), r(0x33, 5, 0x20, 10, 11, 12), r(0x33, 0, 0x20, 10, 0, 12)]);
    words.extend([r(0x13, 1, 0, 10, 11, 7), r(0x13, 5, 0, 10, 11, 7), r(0x13, 5, 0x20, 10, 11, 31)]);
    words.extend([0, 1, 2, 4, 5].map(|f3| i(0x03, f3, 10, 8, -20))); // loads from s0
    words.extend([0, 1, 2].map(|f3| r(0x23, f3, 0x7f, 0b01100, 8, 11))); // stores a1 at s0-20
    words.push(r(0x23, 2, 0, 4, 8, 0)); // sw zero,4(s0)
    words.extend([0x8000_1537, 0x8000_1517, 0x7fff_f517]); // lui, auipc, auipc a0
    words.extend([5, 6, 7].map(|f7| r(0x5b, 0, f7, 10, 11, 12))); // lea.h, lea.w, lea.d
    words.push(i(0x13, 0, 0, 11, 1)); // a write to zero is dropped
    // csrrw, csrrs, csrrc and their immediate forms on mstatus; csrr
    words.extend([1, 2, 3, 5, 6, 7].map(|f3| i(0x73, f3, 10, 11, 0x300)));
    words.push(i(0x73, 2, 10, 0, 0x300));
    // The ordinary decoder is the reference, at the same address.
    let inputs = [[DATA, 0x8000_0005, 3], [DATA, 7, 0xffff_ffe1]];
    let cases: Vec<_> = words.iter().flat_map(|&word| inputs.map(|input| (word, word, input))).collect();
    assert_acts_like(&cases);
}

#[test]
fn gp_forms_reach_their_whole_offset_range() {
    let bits = |v: i32, hi: u32, lo: u32| (v as u32) >> lo & ((1 << (hi - lo + 1)) - 1);
    let common = |v: i32| bits(v, 16, 15) << 15 | bits(v, 14, 12) << 17;
    let load = |v| common(v) | bits(v, 17, 17) << 31 | bits(v, 10, 1) << 21 | bits(v, 11, 11) << 20;
    let store = |v| common(v) | bits(v, 17, 17) << 31 | bits(v, 10, 5) << 25 | bits(v, 4, 1) << 8 | bits(v, 11, 11) << 7;
    let load_word = |v| common(v) | bits(v, 18, 18) << 31 | bits(v, 10, 2) << 22 | bits(v, 17, 17) << 21 | bits(v, 11, 11) << 20;
    let store_word = |v| common(v) | bits(v, 18, 18) << 31 | bits(v, 10, 5) << 25 | bits(v, 4, 2) << 9 | bits(v, 17, 17) << 8 | bits(v, 11, 11) << 7;
    // Ordinary loads and stores at s0, which holds gp plus the offset, are the reference.
    let mut cases = Vec::new();
    let mut check = |word: u32, offset: i32, reference: u32| {
        cases.push((word, reference, [DATA.wrapping_sub(offset as u32), 0x89ab_cdef, 0]));
    };
    for bit in 0..19 {
        for offset in [1 << bit, -(1 << bit), (1 << bit) - 1] {
            if (-(1 << 17)..1 << 17).contains(&offset) {
                let byte = bits(offset, 0, 0) << 14;
                check(load(offset) | byte | 10 << 7 | 0x0b, offset, i(0x03, 0, 10, 8, 0));
                check(load(offset) | byte | 2 << 12 | 10 << 7 | 0x0b, offset, i(0x03, 4, 10, 8, 0));
                check(store(offset) | byte | 3 << 12 | 11 << 20 | 0x0b, offset, r(0x23, 0, 0, 0, 8, 11));
                check(load(offset) | byte | 1 << 12 | 10 << 7 | 0x0b, offset, i(0x13, 0, 10, 8, 0)); // addigp
                if offset % 2 == 0 {
                    check(load(offset) | 1 << 12 | 10 << 7 | 0x2b, offset, i(0x03, 1, 10, 8, 0));
                    check(load(offset) | 5 << 12 | 10 << 7 | 0x2b, offset, i(0x03, 5, 10, 8, 0));
                    check(store(offset) | 11 << 20 | 0x2b, offset, r(0x23, 1, 0, 0, 8, 11));
                }
            }
            if offset % 4 == 0 && offset < 1 << 18 {
                check(load_word(offset) | 2 << 12 | 10 << 7 | 0x2b, offset, i(0x03, 2, 10, 8, 0));
                check(store_word(offset) | 4 << 12 | 11 << 20 | 0x2b, offset, r(0x23, 2, 0, 0, 8, 11));
            }
        }
    }
    assert_acts_like(&cases);
}

#[test]
fn a_table_jal_keeps_the_upper_site_address_and_links_two_bytes_on() {
    // J-type bits 20, 10:1, 11 and 19:12 hold target bits 20:1 themselves.
    let jal = |rd: u32, low: u32| {
        (low >> 20 & 1) << 31 | (low >> 1 & 0x3ff) << 21 | (low >> 11 & 1) << 20 | (low >> 12 & 0xff) << 12 | rd << 7 | 0x6f
    };
    for target in [0x0060_0000, 0x0064_2148, 0x006a_a554, 0x0075_5aaa, 0x007f_fffe] {
        for (rd, register) in [(1, "ra"), (5, "t0"), (10, "a0")] {
            let out = from_table(jal(rd, target & 0x1f_ffff), Some(target), 0);
            assert_eq!(out.pc, target);
            let at = REGISTERS.iter().position(|name| *name == register).unwrap();
            assert_eq!(out.registers[at], SITE + 2);
        }
        let out = from_table(jal(0, target & 0x1f_ffff), Some(target), 0);
        assert_eq!((out.pc, out.registers[0]), (target, 0x8123_4500));
    }
}

#[test]
fn bit_field_operations_match_the_specification() {
    // (msb, lsb, source, BFOZ, BFOS)
    for (msb, lsb, source, zero, sign) in [
        (0, 0, 0x8000_0001, 0x0000_0001, 0xffff_ffff), // Rd[lsb] = Rs1[0]
        (0, 4, 0x8000_0001, 0x0000_0010, 0xffff_fff0),
        (0, 31, 0x0000_0001, 0x8000_0000, 0x8000_0000),
        (0, 4, 0x8000_0002, 0x0000_0000, 0x0000_0000),
        (4, 11, 0x1234_56f1, 0x0000_0f10, 0xffff_ff10), // insert eight bits at 4
        (4, 11, 0x1234_5671, 0x0000_0710, 0x0000_0710),
        (14, 7, 0x0000_7f80, 0x0000_00ff, 0xffff_ffff), // extract 14:7
        (14, 7, 0xffff_bfff, 0x0000_007f, 0x0000_007f),
        (31, 0, 0x8765_4321, 0x8765_4321, 0x8765_4321),
        (31, 31, 0x8000_0000, 0x0000_0001, 0xffff_ffff),
    ] {
        for (f3, expected) in [(2, zero), (3, sign)] {
            let out = from_table(msb << 26 | lsb << 20 | 11 << 15 | f3 << 12 | 10 << 7 | 0x5b, None, source);
            assert_eq!(out.registers[A0], expected, "f3 {f3} msb {msb} lsb {lsb} source {source:#x}");
        }
    }
}

#[test]
fn nothing_is_guessed_without_a_whole_supported_entry() {
    let code = || (SITE, [exec_it(0), exec_it(1), exec_it(2)].iter().flat_map(|h| h.to_le_bytes()).collect::<Vec<u8>>());
    // fcsr is valid RISC-V but not a table row; entry 1 is cut short.
    let mut table = 0x0030_9073_u32.to_le_bytes().to_vec();
    table.extend([0x13, 0x05]);
    let known_table = known(0);
    let known = engine(&[(TABLE, table.clone()), code()], &known_table);
    assert_eq!(text(&known, SITE).unwrap(), "exec.it .word 0x309073");
    assert_eq!(text(&known, SITE + 2).unwrap(), "exec.it ?");
    assert_eq!(text(&known, SITE + 4).unwrap(), "exec.it ?");
    let fence = engine(&[(TABLE, 0x0ff0_000f_u32.to_le_bytes().to_vec()), code()], &known_table);
    assert_eq!(text(&fence, SITE).unwrap(), "exec.it fence iorw,iorw");
    // Without a configured table the address space overlay is kept.
    let unknown = engine(&[(TABLE, table), (SITE, exec_it(513).to_le_bytes().to_vec())], &[]);
    assert_eq!(text(&unknown, SITE).unwrap(), "exec.it 0x804");
}

#[test]
fn every_entry_decodes_or_shows_its_word() {
    // Every opcode and funct3, with funct7 0, 1, 0x20 and a value no row uses.
    for f7 in [0, 1, 0x20, 0x5c] {
        let mut words: Vec<u32> = (0..1021).map(|n| r(n >> 3, n & 7, f7, 10, 11, 12)).collect();
        words.extend([0, u32::MAX]);
        let mut table: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        table.extend([0x13, 0x05, 0x10]); // entry 1023 lacks its last byte
        let code = (0..1024).flat_map(|n| exec_it(n).to_le_bytes()).collect();
        let engine = engine(&[(TABLE, table), (SITE, code)], &known(0));
        for (n, &word) in words.iter().enumerate() {
            let text = text(&engine, SITE + 2 * n as u32).unwrap_or_else(|e| panic!("{word:08x}: {e}"));
            // Only a 32-bit instruction is a valid entry, and 0x5c is no OP function.
            let malformed = word & 3 != 3 || word == u32::MAX || (word & 0x7f == 0x33 && f7 == 0x5c);
            if malformed {
                assert_eq!(text, format!("exec.it .word {word:#x}"));
            }
            assert_ne!(text, "exec.it ?", "{word:08x}");
        }
        assert_eq!(text(&engine, SITE + 2 * 1023).unwrap(), "exec.it ?");
    }
}
