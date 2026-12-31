//! `--asm`: every instruction of the function once, beside unchanged C.

use crate::common;

const X64: &str = "x86:LE:64:default:gcc";
/// test edi,edi; jz 7; mov eax,esi; ret; 7: xor eax,eax; ret
const CHOICE: &[u8] = b"\x85\xff\x74\x03\x89\xf0\xc3\x31\xc0\xc3";

fn run(command: &str, target: &str, code: &[u8], args: &[&str]) -> (String, String, i32) {
    let file = common::scratch_file("asm-beside-c", "bin");
    std::fs::write(&file, code).unwrap();
    let mut argv = vec![command, file.to_str().unwrap()];
    argv.extend(args);
    argv.extend(["--raw-image", "--target", target, "--base", "0x1000"]);
    let out = common::run_kuna(&argv);
    std::fs::remove_file(file).unwrap();
    out
}

fn ok(out: (String, String, i32)) -> String {
    assert_eq!(out.2, 0, "{}", out.1);
    out.0
}

/// The address, the mark and the instruction of a row, if `line` is one.
fn row(line: &str) -> Option<(u64, bool, &str)> {
    let (at, rest) = line.trim_start().strip_prefix("// ")?.trim_start().split_once(' ')?;
    let (mark, text) = rest.split_at_checked(2)?;
    Some((u64::from_str_radix(at, 16).ok()?, mark == "- ", text)).filter(|_| mark == "- " || mark == "  ")
}

/// The C without the rows, and the rows.
fn split(text: &str) -> (String, Vec<(u64, bool, &str)>) {
    let mut c = String::new();
    let mut rows = Vec::new();
    for line in text.lines() {
        if let Some(found) = row(line) {
            rows.push(found);
        } else if !line.starts_with("// ") || !line.contains(" without a line of C of their own") {
            c += line.split("  // also ").next().unwrap();
            c.push('\n');
        }
    }
    (c, rows)
}

#[test]
fn the_c_is_unchanged_and_each_instruction_stands_once() {
    let words = |words: &[u32]| words.iter().flat_map(|word| word.to_be_bytes()).collect::<Vec<u8>>();
    // a2 = gm; a1 = gn; a2 += a1 || nop; *(long*)0xe007 = a2; return || nop
    let packets = [
        0xb8e009u32, 0xc36229, 0xb8e00b, 0xc36225, 0x930d22, 0x2bec00, 0x8ae007, 0xc361e2, 0x2bd800, 0x2bec00,
    ].iter().flat_map(|word| word.to_le_bytes()[..3].to_vec()).collect::<Vec<u8>>();
    for (target, unit, code) in [
        ("Carmel:LE:24:default", 3, packets),
        (X64, 1, CHOICE.to_vec()),
        // beq a0,zero,0x1010; move v0,a1 in its slot; jr ra; addiu v0,v0,1 in its slot;
        // 0x1010: jr ra; li v0,7 in its slot
        ("MIPS:BE:32:default", 1, words(&[0x1080_0003, 0x00a0_1025, 0x03e0_0008, 0x2442_0001, 0x03e0_0008, 0x2402_0007])),
    ] {
        let end = format!("0x1000-{:#x}", 0x1000 + code.len() / unit);
        let listed = ok(run("disassemble", target, &code, &[&end, "--json"]));
        let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
        let mut expected: Vec<(u64, String)> = listed["instructions"].as_array().unwrap().iter()
            .map(|row| (row["address"].as_u64().unwrap(), row["text"].as_str().unwrap().to_owned()))
            .collect();
        expected.sort();
        for (command, select) in [("decompile", &["0x1000"][..]), ("decompile-all", &["--addr", "0x1000"])] {
            let plain = ok(run(command, target, &code, select));
            let text = ok(run(command, target, &code, &[select, &["--asm"]].concat()));
            let (c, rows) = split(&text);
            assert_eq!(c, plain, "{target}: {text}");
            let mut found: Vec<(u64, String)> = rows.iter().map(|&(at, _, text)| (at, text.to_owned())).collect();
            found.sort();
            assert_eq!(found, expected, "{target}: {text}");
            let alone = rows.iter().filter(|row| row.1).count();
            let last = format!("// {} instructions, {alone} without a line of C of their own\n", rows.len());
            assert!(text.trim_end().ends_with(last.trim_end()), "{target}: {text}");
        }
    }
}

#[test]
fn a_return_stands_above_its_statement() {
    let text = ok(run("decompile", X64, CHOICE, &["0x1000", "--asm"]));
    let lines: Vec<&str> = text.lines().collect();
    let zero = lines.iter().position(|line| line.trim() == "return 0;").unwrap_or_else(|| panic!("{text}"));
    let above: Vec<u64> = lines[..zero].iter().rev().map_while(|line| row(line)).map(|row| row.0).collect();
    assert_eq!(above, [0x1009], "{text}");
}

/// Also where the condition closes a loop.
#[test]
fn a_conditional_branch_stands_above_its_condition() {
    // test edi,edi; jz 1014; 1004: mov eax,[rsi]; add rsi,4; cmp eax,edi; jnz 1004; mov eax,1; ret;
    // 1014: xor eax,eax; ret
    let code = b"\x85\xff\x74\x10\x8b\x06\x48\x83\xc6\x04\x39\xf8\x75\xf6\xb8\x01\x00\x00\x00\xc3\x31\xc0\xc3";
    let text = ok(run("decompile", X64, code, &["0x1000", "--asm"]));
    let lines: Vec<&str> = text.lines().collect();
    let line_of = |at: u64| {
        let from = lines.iter().position(|line| row(line).is_some_and(|row| row.0 == at)).unwrap();
        lines[from..].iter().find(|line| row(line).is_none()).unwrap().trim()
    };
    assert!(line_of(0x1002).starts_with("if (") && line_of(0x100c).contains("while ("), "{text}");
}
#[test]
fn a_request_that_has_no_such_text_is_refused() {
    for (command, args, reason) in [
        ("decompile", &["0x1000", "--asm", "--json"][..], "line_mappings"),
        ("decompile-all", &["--addr", "0x1000", "--asm", "--json"], "line_mappings"),
        ("decompile-all", &["--addr", "0x1000", "--asm", "--jobs", "2"], "--jobs"),
        ("decompile", &["0x1000", "--asm", "--regions"], "--asm"),
    ] {
        let (stdout, stderr, status) = run(command, X64, CHOICE, args);
        assert!(status != 0 && stdout.is_empty() && stderr.contains(reason), "{args:?}: {stdout}{stderr}");
    }
}
