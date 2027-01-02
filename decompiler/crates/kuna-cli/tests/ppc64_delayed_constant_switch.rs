//! A PPC64 switch whose index a call writes keeps every case of its table.

use crate::common;

use object::write::{Object, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, FileFlags, SectionKind, SymbolFlags, SymbolKind,
    SymbolScope,
};
use std::process::Command;

/// `select` stores 0 to a stack slot, passes its address to `get_state`, which
/// writes it, then reads the slot back, guards it and dispatches through a
/// five-entry relative table (`base + sext(table[i])`, entries 0 and 4 sharing
/// a target). The base is `bcl`/`mflr` plus `addis`/`addi`, a constant expression
/// several ops deep. Each case returns its own constant.
const SELECT: [u32; 45] = [
    0x7c0802a6, 0xf8010010, 0xf821ff71, 0x39200000, 0x38a10070, 0x91210070, 0x48000091,
    0x2f83000b, 0x419e0074, 0x81210070, 0x2b890004, 0x419d0060, 0x7d2a4b78, 0x429f0005,
    0x7d0802a6, 0x3d080000, 0x39080020, 0x794a1764, 0x7d2852aa, 0x7d294214, 0x7d2903a6,
    0x4e800420, 0x00000014, 0x0000001c, 0x00000024, 0x0000002c, 0x00000014, 0x38600028,
    0x48000028, 0x38600029, 0x48000020, 0x3860002a, 0x48000018, 0x3860002b, 0x48000010,
    0x38600063, 0x48000008, 0x38600001, 0x38210090, 0xe8010010, 0x7c0803a6, 0x4e800020,
    0x90850000, 0x38600000, 0x4e800020,
];

/// [`SELECT`] with the slot stored as 6 and the guard `5 <= i && i <= 9` over a
/// ten-entry table whose rows 0 to 4 also hold mapped targets (returning 40 to
/// 44). Those rows never reach the switch, so they must not become cases.
const LOWER_BOUND: [u32; 64] = [
    0x7c0802a6, 0xf8010010, 0xf821ff71, 0x39200006, 0x38a10070, 0x91210070, 0x480000dd,
    0x2f83000b, 0x419e00c0, 0x81210070, 0x2b890005, 0x419c00ac, 0x2b890009, 0x419d00a4,
    0x7d2a4b78, 0x429f0005, 0x7d0802a6, 0x3d080000, 0x39080020, 0x794a1764, 0x7d2852aa,
    0x7d294214, 0x7d2903a6, 0x4e800420, 0x28, 0x30, 0x38, 0x40, 0x48, 0x50, 0x58, 0x60, 0x68,
    0x70, 0x38600028, 0x48000058, 0x38600029, 0x48000050, 0x3860002a, 0x48000048, 0x3860002b,
    0x48000040, 0x3860002c, 0x48000038, 0x3860002d, 0x48000030, 0x3860002e, 0x48000028,
    0x3860002f, 0x48000020, 0x38600030, 0x48000018, 0x38600031, 0x48000010, 0x38600063,
    0x48000008, 0x38600001, 0x38210090, 0xe8010010, 0x7c0803a6, 0x4e800020, 0x90850000,
    0x38600000, 0x4e800020,
];

/// `n` copies of [`SELECT`]'s dispatch in a chain: case 1 of stage `k` runs
/// stage `k + 1`, so each restart reveals one more switch. Stage `k`'s cases
/// return `100 + 10k`, `+ 2`, `+ 3`, and its default `+ 9`.
fn nested(n: usize) -> Vec<u32> {
    const STAGE: usize = 31;
    let out = 3 + n * STAGE + 1;
    let get_state = out + 4;
    let branch = |op: u32, from: usize, to: usize| op | ((to as i64 - from as i64) as u32 * 4 & 0x03ff_fffc);
    let mut code = vec![0x7c0802a6, 0xf8010010, 0xf821ff71];
    for k in 0..n {
        let s = code.len();
        let value = |v: usize| 0x38600000 | (100 + 10 * k + v) as u32;
        code.extend([0x39200000, 0x38a10070, 0x91210070, branch(0x48000001, s + 3, get_state)]);
        code.extend([0x81210070, 0x2b890004, 0x419d0058, 0x7d2a4b78, 0x429f0005, 0x7d0802a6]);
        code.extend([0x3d080000, 0x39080020, 0x794a1764, 0x7d2852aa, 0x7d294214, 0x7d2903a6]);
        code.extend([0x4e800420, 0x14, 0x34, 0x1c, 0x24, 0x14]);
        for (slot, v) in [(22, 0), (24, 2), (26, 3), (28, 9)] {
            code.extend([value(v), branch(0x48000000, s + slot + 1, out)]);
        }
        if k + 1 < n {
            code.push(branch(0x48000000, s + 30, s + STAGE));
        } else {
            code.extend([0x38600007, branch(0x48000000, s + 31, out)]);
        }
    }
    assert_eq!(code.len(), out);
    code.extend([0x38210090, 0xe8010010, 0x7c0803a6, 0x4e800020]);
    code.extend([0x90850000, 0x38600000, 0x4e800020]);
    code
}

fn image(endian: Endianness, words: &[u32]) -> Vec<u8> {
    let mut object = Object::new(BinaryFormat::Elf, Architecture::PowerPc64, endian);
    object.flags = FileFlags::Elf { os_abi: 0, abi_version: 0, e_flags: 2 };
    let code: Vec<u8> = words
        .iter()
        .flat_map(|&n| match endian {
            Endianness::Big => n.to_be_bytes(),
            Endianness::Little => n.to_le_bytes(),
        })
        .collect();
    let text = object.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    object.append_section_data(text, &code, 4);
    let helper = code.len() as u64 - 12;
    for (name, value, size) in [("select", 0, helper), ("get_state", helper, 12)] {
        object.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value,
            size,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(text),
            flags: SymbolFlags::None,
        });
    }
    object.write().unwrap()
}

/// Decompile `select` from `words` in both byte orders, flattening whitespace.
fn decompile_both(name: &str, words: &[u32]) -> Vec<(Endianness, String, String)> {
    let path = common::scratch_file(name, "o");
    let mut results = Vec::new();
    for endian in [Endianness::Big, Endianness::Little] {
        std::fs::write(&path, image(endian, words)).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
            .args(["decompile", path.to_str().unwrap(), "select"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let code = String::from_utf8(output.stdout).unwrap();
        let flat = code.split_whitespace().collect::<Vec<_>>().join(" ");
        results.push((endian, code, flat));
    }
    std::fs::remove_file(path).unwrap();
    results
}

#[test]
fn a_call_written_switch_index_keeps_every_table_case() {
    for (endian, code, flat) in decompile_both("ppc64-delayed-constant-switch", &SELECT) {
        assert!(!code.contains("does not reproduce the recovered table"), "{endian:?}: {code}");
        for body in [
            "case 0: case 4: return 0x28;",
            "case 1: return 0x29;",
            "case 2: return 0x2a;",
            "case 3: return 0x2b;",
            "default: return 99;",
        ] {
            assert!(flat.contains(body), "{endian:?}: lost `{body}`: {code}");
        }
    }
}

#[test]
fn rows_a_lower_bound_guard_excludes_do_not_become_cases() {
    for (endian, code, flat) in decompile_both("ppc64-delayed-lower-bound", &LOWER_BOUND) {
        assert!(flat.contains("5 <="), "{endian:?}: dropped the lower bound: {code}");
        for value in 0x28..=0x2c {
            assert!(!flat.contains(&format!(": return {value:#x};")), "{endian:?}: row of {value:#x} became a case: {code}");
        }
    }
}

#[test]
fn an_exhausted_restart_budget_keeps_the_analyzed_body() {
    for (endian, code, _) in decompile_both("ppc64-delayed-nested-switch", &nested(9)) {
        assert!(!code.contains("structuring declined"), "{endian:?}: lost the body: {code}");
        assert!(code.contains("Exceeded maximum restarts with more pending"), "{endian:?}: {code}");
        assert!(code.matches("switch(").count() >= 8, "{endian:?}: {code}");
    }
}

/// In both medium-model images the address of the compare is also
/// its file offset. Keep the six imported values paired with their keys.
#[test]
fn a_word_guard_can_bound_an_extended_ppc64_argument() {
    let path = common::scratch_file("ppc64-argument-switch", "so");
    for (image, at, be) in [
        ("toc_switch_ppc64_medium.so", 0x330, true),
        ("toc_switch_ppc64le_medium.so", 0x328, false),
    ] {
        let original = std::fs::read(common::fixture(image)).unwrap();
        let run = |changes: &[(usize, u32)], options: &[&str]| {
            let mut bytes = original.clone();
            for &(offset, word) in changes {
                let encoding = if be { word.to_be_bytes() } else { word.to_le_bytes() };
                bytes[offset..offset + 4].copy_from_slice(&encoding);
            }
            std::fs::write(&path, bytes).unwrap();
            let mut args = vec!["decompile", path.to_str().unwrap(), "choose"];
            args.extend(options);
            let (code, err, status) = common::run_kuna(&args);
            assert_eq!(status, 0, "{image}: {err}");
            code.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let off = ["--option", "switchextent", "off"];
        let wide = ["--assert-strict", "--assert", "prototype choose int choose(unsigned long key)"];
        let word = ["--assert-strict", "--assert", "prototype choose int choose(unsigned int key)"];
        for code in [run(&[], &[]), run(&[], &word), run(&[(at, 0x2823_0005)], &off)] {
            assert_eq!(code.matches("case ").count(), 6, "{image}: {code}");
            for i in 0..6 {
                let body = format!("case {i}: return *dat_{:x};", 0x1f08 + 8 * i);
                assert!(code.contains(&body), "{image}: {body} missing in {code}");
            }
            assert!(code.contains("default: return -1;"), "{image}: {code}");
        }
        if be {
            // Turn .comment into a single packed relative relocation
            // covering two rows, and the last program header into a
            // second, writable mapping of the code.
            let packed = [(0x148c, 19), (0x14ac, 8), (0x14c4, 8), (0xf38, 0), (0xf3c, 0x358)];
            let mapping = |at, size, flags| vec![
                (0xe8, 1), (0xec, flags), (0xf4, at), (0xfc, at), (0x104, at),
                (0x10c, size), (0x114, size), (0x11c, 0x1000),
            ];
            let mut split = mapping(0x390, 0xa8, 4);
            split.extend([(0x64, 0x390), (0x6c, 0x390)]); // case bodies outside RX
            for changes in [
                packed.to_vec(), mapping(0, 0x438, 6), mapping(0x438, 16, 7), split,
                vec![(0x44, 1)], // execute only
                // Move the descriptor entry and guard to 0x410. A backward
                // dispatch no longer lies in the protected span.
                vec![
                    (0x27c, 0x410), (0xeec, 0x410), (0x410, 0x2803_0005),
                    (0x414, 0x4081_ff24), (0x418, 0x3860_ffff), (0x41c, 0x4e80_0020),
                    (0x360, 0xcc), (0x420, 0x3860_0001), (0x424, 0x4e80_0020),
                ],
            ] {
                let code = run(&changes, &[]);
                assert!(code.contains("jump-as-call"), "{image}: {code}");
            }
            // R_PPC64_NONE at offset zero does not modify the RX segment.
            let code = run(&[(0x29c, 0), (0x2a4, 0)], &[]);
            assert_eq!(code.matches("case ").count(), 6, "{image}: {code}");

            // Insert mr r11,r3 and scale the copy. Move the table by four.
            let word_at = |pos| u32::from_be_bytes(original[pos..pos + 4].try_into().unwrap());
            let mut copy = vec![
                (0x338, 0x7c6b_1b78), (0x33c, word_at(0x338)),
                (0x340, 0x7963_1764), (0x344, word_at(0x340) + 4),
            ];
            for pos in (0x344..0x36c).step_by(4) {
                copy.push((pos + 4, word_at(pos) - if pos < 0x354 { 0 } else { 4 }));
            }
            let code = run(&copy, &[]);
            assert_eq!(code.matches("case ").count(), 6, "{image}: {code}");

            // Move the dispatch forward two instructions and put the
            // default return in the gap. Case 1 shares that return.
            let mut shared = vec![(0x334, 0x4081_000c), (0x338, 0x3860_ffff), (0x33c, 0x4e80_0020)];
            for pos in (0x338..0x36c).step_by(4) {
                let word = word_at(pos);
                let moved = match pos {
                    0x340 => word + 8, // addi materializes the new table address
                    0x364 => 0x34, // share the target at 0x390
                    0x354.. => word - 8,
                    _ => word,
                };
                shared.push((pos + 8, moved));
            }
            shared.push((0x3d0, 0x4bff_ff68));
            let code = run(&shared, &[]);
            assert!(code.contains("switch(a0)") && code.contains("case 1:"), "{image}: {code}");
            let code = run(&[], &["--target", "PowerPC:BE:64:default:elfv2"]);
            assert_eq!(code.matches("case ").count(), 6, "{image}: {code}");
        }
        let table = at + 0x24;
        // Six labels alternating between two destinations fit a two-target cap.
        let rows: Vec<_> = (0..6).map(|i| {
            let dest = if i % 2 == 0 { 0x3b0 } else { 0x3d0 };
            (table + 4 * i, (dest - table) as u32)
        }).collect();
        let code = run(&rows, &["--option", "jumptablemax", "2"]);
        assert_eq!(code.matches("case ").count(), 6, "{image}: {code}");
        assert!(run(&[], &["--option", "jumptablemax", "2"]).contains("jump-as-call"));

        // Change the low half of the first import's R_PPC64_ADDR64 offset.
        let fixup = if be { 0x29c } else { 0x288 };
        // Case 1 sets r3 to 6 and branches past the guard. The seventh
        // row reaches a separate return. Keep an open indirect fallback.
        let reenter = [
            (0x3d8, 0x3860_0006),
            (0x3dc, 0x4800_0000 | ((at as u32 + 8).wrapping_sub(0x3dc) & 0x03ff_fffc)),
            (table + 24, (0x3e0 - table) as u32),
            (0x3e0, 0x3860_0037),
            (0x3e4, 0x4e80_0020),
        ];
        let code = run(&reenter, &[]);
        assert!(code.contains("jump-as-call") && code.contains("return *dat_1f08;"), "{image}: {code}");
        for code in [
            // A link-time literal equal to the table does not move with the image.
            run(&[(at + 8, 0x6000_0000), (at + 16, 0x3940_0000 | table as u32)], &[]),
            run(&[(fixup, table as u32 + 4)], &[]),
            run(&[(0x44, 7)], &[]), // executable PT_LOAD becomes writable
            run(&[], &off),
            run(&[], &wide),
            run(&[], &["--assert-strict", "--assert", "prototype choose int choose(void)"]),
            run(&[(at, 0x2804_0005)], &[]), // compare r4, index r3
            run(&[(at, 0x280b_0005), (at + 12, 0x7963_1764)], &[]), // compare and scale r11
            run(&[(at, 0x2803_0006)], &[]), // bound reaches padding
            run(&[(at + 0x28, 8)], &[]), // second target inside the table
            run(&[(at + 0x38, 0x7fff_ffff)], &[]), // last target outside the image
        ] {
            assert!(code.contains("jump-as-call"), "{image}: {code}");
        }
    }
    std::fs::remove_file(path).unwrap();
}
