//! A scalar address matches its character-pointer callee in a buffered batch,
//! independently of inference, address order, or worker assignment.
use crate::common;
use common::process;

use object::write::{Object, Relocation, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, RelocationEncoding, RelocationFlags, RelocationKind,
    SectionKind, SymbolFlags, SymbolKind, SymbolScope,
};
use std::path::PathBuf;
use std::process::Command;
use crate::common::process::Capped;

/// One function: its name, its bytes, and the offset of the `call rel32` or
/// `jmp rel32` opcode (`e8` or `e9`) it makes to another function, if any. The
/// offset addresses the opcode; the displacement patched is the four bytes after
/// it. A string reference's offset, in contrast, addresses the displacement field
/// itself (see [`object_with_strings`]).
type Func<'a> = (&'a str, Vec<u8>, Option<(usize, &'a str)>);

/// An x86-64 relocatable object with `funcs` laid out in order and every call
/// resolved to its callee.
fn object(funcs: &[Func]) -> PathBuf {
    object_with_strings(funcs, b"", &[])
}

/// `object`, plus `strings` in a merged string section and, for each
/// `(function, offset, at)` in `refs`, a 32-bit PC-relative reference at that
/// offset of that function (the displacement field's offset, not an opcode's) to
/// byte `at` of the strings.
fn object_with_strings(funcs: &[Func], strings: &[u8], refs: &[(usize, usize, i64)]) -> PathBuf {
    let mut at = Vec::new();
    let mut code = Vec::new();
    for (_, bytes, _) in funcs {
        at.push(code.len());
        code.extend_from_slice(bytes);
    }
    for (i, (_, _, call)) in funcs.iter().enumerate() {
        if let Some((off, callee)) = call {
            let site = at[i] + off;
            let target = at[funcs.iter().position(|f| f.0 == *callee).unwrap()];
            let rel = target as i64 - (site + 5) as i64;
            code[site + 1..site + 5].copy_from_slice(&(rel as i32).to_le_bytes());
        }
    }
    let mut obj = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    let section = obj.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    obj.append_section_data(section, &code, 1);
    for (i, (name, bytes, _)) in funcs.iter().enumerate() {
        obj.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value: at[i] as u64,
            size: bytes.len() as u64,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        });
    }
    if !strings.is_empty() {
        let rodata =
            obj.add_section(Vec::new(), b".rodata.str1.1".to_vec(), SectionKind::ReadOnlyString);
        obj.append_section_data(rodata, strings, 1);
        let base = obj.section_symbol(rodata);
        for &(func, offset, string_at) in refs {
            obj.add_relocation(section, Relocation {
                offset: (at[func] + offset) as u64,
                symbol: base,
                addend: string_at - 4,
                flags: RelocationFlags::Generic {
                    kind: RelocationKind::Relative,
                    encoding: RelocationEncoding::Generic,
                    size: 32,
                },
            })
            .unwrap();
        }
    }
    let path = common::scratch_file("pointer-call", "o");
    std::fs::write(&path, obj.write().unwrap()).unwrap();
    path
}

fn decompile(input: &PathBuf, extra: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(["decompile-all", input.to_str().unwrap()])
        .args(extra)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn compilers() -> Vec<&'static str> {
    let found: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!found.is_empty(), "the round trip requires a C compiler");
    found
}

/// Compile `printed` after `decls` and before `main`, with incompatible
/// pointers as errors, and run it.
fn round_trip(decls: &str, printed: &str, main: &str) {
    let src = common::scratch_file("pointer-call", "c");
    let exe = common::scratch_file("pointer-call", "exe");
    std::fs::write(&src, format!("{decls}\n{printed}\n{main}")).unwrap();
    for cc in compilers() {
        for level in ["-O0", "-O2"] {
            let compile = Command::new(cc)
                .args(["-std=c11", "-Werror=incompatible-pointer-types", level])
                .arg(&src)
                .arg("-o")
                .arg(&exe)
                .capped_output()
                .unwrap();
            assert!(
                compile.status.success(),
                "{cc} {level}: {}\n{printed}",
                String::from_utf8_lossy(&compile.stderr)
            );
            assert!(
                Command::new(&exe).capped_status().unwrap().success(),
                "{cc} {level}: {printed}"
            );
        }
    }
    for file in [src, exe] {
        std::fs::remove_file(file).unwrap();
    }
}

#[test]
fn a_byte_writing_callee_casts_its_callers_full_width_local_in_either_address_order() {
    // sink: xor byte [rdi],1; ret.  change: push rdi; mov rdi,rsp; call sink;
    // pop rax; ret.  Only the low byte of the pushed word changes.
    let sink: Func = ("sink", vec![0x80, 0x37, 1, 0xc3], None);
    let change: Func = (
        "change",
        vec![0x57, 0x48, 0x89, 0xe7, 0xe8, 0, 0, 0, 0, 0x58, 0xc3],
        Some((4, "sink")),
    );
    let main = r#"
int main(void) {
    unsigned long values[] = {0, 1, 0x123456789abcdef0UL, ~0UL, 0x8000000000000000UL};
    for (unsigned i = 0; i < sizeof(values)/sizeof(*values); ++i)
        if (change(values[i]) != (values[i] ^ 1)) return 1;
    return 0;
}
"#;
    for layout in [
        [sink.clone(), change.clone()],
        [change.clone(), sink.clone()],
    ] {
        let input = object(&layout);
        let assert = [
            "--assert",
            "prototype change unsigned long change(unsigned long)",
            "--assert-strict",
        ];
        let printed = decompile(&input, &assert);
        assert!(printed.contains("sink((unsigned char *)&"), "{printed}");
        assert!(printed.contains("unsigned long v"), "{printed}");
        round_trip("void sink(unsigned char *);", &printed, main);
        let mut off = vec!["--option", "protoorder", "off"];
        off.extend_from_slice(&assert);
        let serial = decompile(&input, &off);
        assert!(serial.contains("sink((unsigned char *)&"), "{serial}");
        assert!(serial.contains("unsigned long v"), "{serial}");
        round_trip("void sink(unsigned char *);", &serial, main);
        for extra in [
            vec!["--functions", "change,sink"],
            vec!["--functions", "change,sink", "--option", "protoorder", "types"],
            vec!["--option", "protoorder", "off", "--jobs", "2", "--jobs-chunk", "1"],
        ] {
            let mut args = extra;
            if !args.contains(&"--jobs") {
                args.extend_from_slice(&assert);
            }
            let printed = decompile(&input, &args);
            assert!(printed.contains("sink((unsigned char *)&"), "{printed}");
            round_trip("void sink(unsigned char *);", &printed, main);
            if args.contains(&"--jobs") {
                assert_eq!(printed, decompile(&input, &["--option", "protoorder", "off"]),
                    "worker scheduling changed the buffered C");
            }
        }
        for jobs in ["1", "2"] {
            let dir = common::scratch_file("pointer-project", "dir");
            let out = Command::new(env!("CARGO_BIN_EXE_kuna"))
                .args(["decompile-project", input.to_str().unwrap(), "-o", dir.to_str().unwrap(),
                    "--functions", "change,sink", "--option", "protoorder", "off", "--jobs", jobs,
                    "--jobs-chunk", "1"])
                .output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
            let c = files.iter().find(|p| p.extension().is_some_and(|e| e == "c")).unwrap();
            let printed = std::fs::read_to_string(c).unwrap();
            assert!(printed.contains("sink((unsigned char *)&"), "{printed}");
            let printed = printed.lines().filter(|line| !line.starts_with("#include"))
                .collect::<Vec<_>>().join("\n");
            round_trip("void sink(unsigned char *);", &printed, main);
            std::fs::remove_dir_all(dir).unwrap();
        }
        let mut caller_only = vec!["--functions", "change"];
        caller_only.extend_from_slice(&assert);
        let printed = decompile(&input, &caller_only);
        assert!(printed.contains("sink(&v"), "{printed}");
        std::fs::remove_file(input).unwrap();
    }
}

/// Every buffered document reconciles: `decompile-graph` prints the call as
/// `decompile-all` does, serially and with workers. A streamed export writes
/// each body before its callees are final, so it records nothing to apply.
#[test]
fn every_buffered_document_prints_the_same_call() {
    let sink: Func = ("sink", vec![0x80, 0x37, 1, 0xc3], None);
    let change: Func = (
        "change",
        vec![0x57, 0x48, 0x89, 0xe7, 0xe8, 0, 0, 0, 0, 0x58, 0xc3],
        Some((4, "sink")),
    );
    let input = object(&[change, sink]);
    let all = decompile(&input, &["--option", "protoorder", "off"]);
    assert!(all.contains("sink((unsigned char *)&"), "{all}");
    for jobs in ["1", "2"] {
        let out = Command::new(env!("CARGO_BIN_EXE_kuna"))
            .args(["decompile-graph", input.to_str().unwrap(), "--jobs", jobs, "--jobs-chunk", "1"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let graph = String::from_utf8(out.stdout).unwrap();
        assert!(graph.contains("sink((unsigned char *)&"), "--jobs {jobs}: {graph}");
    }
    let dir = common::scratch_file("pointer-stream", "dir");
    let out = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(["decompile-project", input.to_str().unwrap(), "-o", dir.to_str().unwrap(), "--stream"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "c"))
        .unwrap();
    let streamed = std::fs::read_to_string(c).unwrap();
    assert!(streamed.contains("sink(&v"), "{streamed}");
    std::fs::remove_dir_all(dir).unwrap();
    std::fs::remove_file(input).unwrap();
}

#[test]
fn only_a_byte_of_another_signedness_or_width_decides_the_cast() {
    // byte_sink: a signed byte local passed to sink's `unsigned char *` -- the
    // same byte of the other signedness, so no cast.  word_wr: a 32-bit local
    // passed to wr, whose undefined byte prints as `char *` -- a cast.
    let byte_sink: Func = (
        "byte_sink",
        vec![
            0x55, 0x48, 0x89, 0xe5, 0x48, 0x83, 0xec, 0x10, 0x40, 0x88, 0x7d, 0xff, 0x48, 0x8d,
            0x7d, 0xff, 0xe8, 0, 0, 0, 0, 0x0f, 0xbe, 0x45, 0xff, 0xc9, 0xc3,
        ],
        Some((16, "sink")),
    );
    let word_wr: Func = (
        "word_wr",
        vec![
            0x55, 0x48, 0x89, 0xe5, 0x48, 0x83, 0xec, 0x10, 0x89, 0x7d, 0xfc, 0x48, 0x8d, 0x7d,
            0xfc, 0xe8, 0, 0, 0, 0, 0x8b, 0x45, 0xfc, 0xc9, 0xc3,
        ],
        Some((15, "wr")),
    );
    let sink: Func = ("sink", vec![0x80, 0x37, 1, 0xc3], None);
    let wr: Func = ("wr", vec![0xc6, 0x07, 7, 0xc3], None);
    let input = object(&[byte_sink, word_wr, sink, wr]);
    let printed = decompile(&input, &[]);
    assert!(
        printed.contains("void sink(unsigned char *a0)"),
        "{printed}"
    );
    assert!(printed.contains("void wr(char *a0)"), "{printed}");
    assert!(
        printed.contains("char v1;") && printed.contains("  sink(&v1);"),
        "{printed}"
    );
    assert!(
        printed.contains("unsigned int v1;") && printed.contains("  wr((char *)&v1);"),
        "{printed}"
    );
    round_trip(
        "void sink(unsigned char *);\nvoid wr(char *);",
        &printed,
        r#"
int main(void) {
    unsigned values[] = {0, 1, 0x7f, 0x80, 0xfe, 0xff, 0x12345678, ~0u};
    for (unsigned i = 0; i < sizeof(values)/sizeof(*values); ++i) {
        if (byte_sink((char)values[i]) != (char)((unsigned char)values[i] ^ 1)) return 1;
        if (word_wr(values[i]) != ((values[i] & ~0xffu) | 7)) return 2;
    }
    return 0;
}
"#,
    );
    std::fs::remove_file(input).unwrap();
}

#[test]
fn an_array_or_a_pointer_passed_to_an_integer_parameter_is_cast_to_it() {
    // put: if (rdi) { rsi += 1; [rdi+rsi-1] = 'A'; [rdi+rsi] = 0; } return rsi.
    // Kuna reads both registers as integers, so put takes (long, long).
    let put: Func = (
        "put",
        vec![
            0x48, 0x85, 0xff, 0x74, 0x0d, 0x48, 0x83, 0xc6, 0x01, 0xc6, 0x44, 0x37, 0xff, 0x41,
            0xc6, 0x04, 0x37, 0x00, 0x48, 0x89, 0xf0, 0xc3,
        ],
        None,
    );
    // caller: sub rsp,0x48; mov rdi,rsp; mov esi,3; call put; add rsp,0x48; ret.
    // It passes a local buffer, which prints as an array.
    let caller: Func = (
        "caller",
        vec![
            0x48, 0x83, 0xec, 0x48, 0x48, 0x89, 0xe7, 0xbe, 3, 0, 0, 0, 0xe8, 0, 0, 0, 0, 0x48,
            0x83, 0xc4, 0x48, 0xc3,
        ],
        Some((12, "put")),
    );
    // through: push rbx; mov rbx,rdi; mov esi,3; call put; movzx eax,[rbx]; pop rbx;
    // ret.  It passes on a pointer it also reads through.
    let through: Func = (
        "through",
        vec![0x53, 0x48, 0x89, 0xfb, 0xbe, 3, 0, 0, 0, 0xe8, 0, 0, 0, 0, 0x0f, 0xb6, 0x03, 0x5b, 0xc3],
        Some((9, "put")),
    );
    let main = r#"
int main(void) {
    char b[8] = "xyzw";
    caller();
    if ((unsigned char)through((void *)b) != 'x' || b[3] != 'A' || b[4] != 0) return 1;
    return 0;
}
"#;
    let input = object(&[put, caller, through]);
    for extra in [vec![], vec!["--option", "protoorder", "off", "--jobs", "2", "--jobs-chunk", "1"]] {
        let printed = decompile(&input, &extra);
        assert!(printed.contains("long put(long a0,long a1)"), "{printed}");
        assert!(printed.contains("put((long)v1,3)"), "an array local: {printed}");
        assert!(printed.contains("put((long)a0,3)"), "{printed}");
        round_trip("", &printed, main);
    }
}

/// A string literal passed to an integer parameter is cast to it, whether its
/// address starts a string or, as a linker's tail merging leaves it, falls
/// inside one.
#[test]
fn a_string_literal_passed_to_an_integer_parameter_is_cast_to_it() {
    // put: as above, (long, long).
    let put: Func = (
        "put",
        vec![
            0x48, 0x85, 0xff, 0x74, 0x0d, 0x48, 0x83, 0xc6, 0x01, 0xc6, 0x44, 0x37, 0xff, 0x41,
            0xc6, 0x04, 0x37, 0x00, 0x48, 0x89, 0xf0, 0xc3,
        ],
        None,
    );
    // whole, inner: lea rdi,[rip+s]; mov esi,3; jmp put.  whole passes the string,
    // inner the string one byte in.
    let lea_jmp = vec![0x48, 0x8d, 0x3d, 0, 0, 0, 0, 0xbe, 3, 0, 0, 0, 0xe9, 0, 0, 0, 0];
    let whole: Func = ("whole", lea_jmp.clone(), Some((12, "put")));
    let inner: Func = ("inner", lea_jmp, Some((12, "put")));
    let input = object_with_strings(
        &[put, whole, inner],
        b".Too many IDATs found\0",
        &[(1, 3, 0), (2, 3, 1)],
    );
    let main = "int main(void) { return 0; }";
    for extra in [vec![], vec!["--option", "protoorder", "off", "--jobs", "2", "--jobs-chunk", "1"]] {
        let printed = decompile(&input, &extra);
        assert!(printed.contains("long put(long a0,long a1)"), "{printed}");
        assert!(printed.contains(r#"put((long)".Too many IDATs found",3)"#), "{printed}");
        assert!(printed.contains(r#"put((long)"Too many IDATs found",3)"#), "an inner address: {printed}");
        round_trip("", &printed, main);
    }
    std::fs::remove_file(input).unwrap();
}

/// A local the printer names on its own takes the cast as a parameter does.
#[test]
fn a_pointer_local_passed_to_an_integer_parameter_is_cast_to_it() {
    // put: as above, (long, long).
    let put: Func = (
        "put",
        vec![
            0x48, 0x85, 0xff, 0x74, 0x0d, 0x48, 0x83, 0xc6, 0x01, 0xc6, 0x44, 0x37, 0xff, 0x41,
            0xc6, 0x04, 0x37, 0x00, 0x48, 0x89, 0xf0, 0xc3,
        ],
        None,
    );
    // held: push rbx; mov rbx,[rdi+8]; mov rdi,rbx; mov esi,3; call put;
    // movzx eax,[rbx]; pop rbx; ret.  It loads a char pointer into a local, passes
    // it to put and reads through it.
    let held: Func = (
        "held",
        vec![
            0x53, 0x48, 0x8b, 0x5f, 0x08, 0x48, 0x89, 0xdf, 0xbe, 3, 0, 0, 0, 0xe8, 0, 0, 0, 0,
            0x0f, 0xb6, 0x03, 0x5b, 0xc3,
        ],
        Some((13, "put")),
    );
    let main = r#"
int main(void) {
    char b[8] = "xyzw";
    char *p[2] = {0, b};
    if ((unsigned char)held((void *)p) != 'x' || b[3] != 'A' || b[4] != 0) return 1;
    return 0;
}
"#;
    let input = object(&[put, held]);
    for extra in [vec![], vec!["--option", "protoorder", "off", "--jobs", "2", "--jobs-chunk", "1"]] {
        let printed = decompile(&input, &extra);
        assert!(printed.contains("long put(long a0,long a1)"), "{printed}");
        assert!(printed.contains("put((long)v1,3)"), "a local: {printed}");
        round_trip("", &printed, main);
        // `nocastprinting` suppresses the pass's new casts as it does the printer's.
        let mut off = extra.clone();
        off.extend(["--option", "nocastprinting", "on"]);
        let bare = decompile(&input, &off);
        assert!(bare.contains("put(") && !bare.contains("(long)v1"), "nocastprinting: {bare}");
    }
    std::fs::remove_file(input).unwrap();
}

/// A global passed by its name keeps the call as printed: the export declares
/// it at the type its accesses settle (`unsigned long *G`, which `main` indexes),
/// not at its 8-byte symbol's, so no cast states an integer it is not.
#[test]
fn a_global_passed_by_its_name_is_not_cast() {
    let input = PathBuf::from(common::fixture("callbacktype_width_x86_64"));
    for extra in [vec![], vec!["--option", "protoorder", "off", "--jobs", "2", "--jobs-chunk", "1"]] {
        let printed = decompile(&input, &extra);
        assert!(printed.contains("void cleanup(struct_0 *a0)"), "{printed}");
        assert!(printed.contains("  cleanup(G);\n"), "{extra:?}: {printed}");
    }
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

/// A variadic callee's fixed parameters take the same casts; the arguments its
/// `...` takes have no parameter to meet.
#[test]
fn a_variadic_callees_fixed_integer_parameter_casts_a_string_literal() {
    // vsink: lea rax,[rdi+rsi]; ret, so no pointer type reaches report.
    // report(tag, fmt, ...): gcc 11.4 -O2, as in tests/stages/kuna-varargsave.xml,
    // hands its va_list to vsink and prints with two integer parameters and `...`.
    let vsink: Func = ("vsink", hex("488d0437c390662e0f1f840000000000"), None);
    let report: Func = (
        "report",
        hex(concat!(
            "4881ecd8000000488954243048894c24384c894424404c894c244884c074370f294424500f294c24600f295424700f29",
            "9c24800000000f29a424900000000f29ac24a00000000f29b424b00000000f29bc24c0000000488d8424e0000000488d",
            "542408c7442408100000004889442410488d442420c744240c300000004889442418e869ffffff4881c4d8000000c390",
        )),
        Some((0x82, "vsink")),
    );
    // logger: lea rsi,[rip+s]; lea rdx,[rip+t]; mov edi,7; jmp report.  t goes to
    // the `...` and stays as it is.
    let logger: Func = (
        "logger",
        vec![
            0x48, 0x8d, 0x35, 0, 0, 0, 0, 0x48, 0x8d, 0x15, 0, 0, 0, 0, 0xbf, 7, 0, 0, 0, 0xe9, 0,
            0, 0, 0,
        ],
        Some((19, "report")),
    );
    let input = object_with_strings(
        &[vsink, report, logger],
        b"Integer overflow in %s\0TIFFReadDirectory\0",
        &[(2, 3, 0), (2, 10, 23)],
    );
    for extra in [vec![], vec!["--jobs", "2", "--jobs-chunk", "1"]] {
        let printed = decompile(&input, &extra);
        let fmt = printed
            .lines()
            .find_map(|line| line.strip_suffix(" a1,...)")?.split_once("void report(")?.1.split_once(" a0,"))
            .map(|(_, fmt)| fmt.to_string())
            .unwrap_or_else(|| panic!("report is variadic after two parameters: {printed}"));
        assert!(fmt.ends_with("long"), "{printed}");
        assert!(
            printed.contains(&format!(r#"report(7,({fmt})"Integer overflow in %s","TIFFReadDirectory")"#)),
            "{printed}"
        );
    }
    std::fs::remove_file(input).unwrap();
}

#[test]
fn a_union_fields_address_matches_the_final_integer_pointer_parameter() {
    // mov edi,0x402004; call sink; ret. sink: add dword [rdi],1; ret.
    let input = object(&[
        ("change", vec![0xbf, 4, 0x20, 0x40, 0, 0xe8, 0, 0, 0, 0, 0xc3], Some((5, "sink"))),
        ("sink", vec![0x83, 7, 1, 0xc3], None),
    ]);
    let pair = "typedef union Pair { int current; int other; } Pair;";
    let container = "typedef struct Box { int count; Pair value; } Box;";
    let decls = format!("{pair} {container} Box item; void sink(int *);");
    let run = |order: &str, extra: &[&str]| {
        let mut args = vec![
            "--option", "protoorder", order, "--assert", pair, "--assert", container,
            "--assert", "data 0x402000 Box item", "--assert-strict",
        ];
        args.extend_from_slice(extra);
        decompile(&input, &args)
    };
    for order in ["types", "lock"] {
        let printed = run(order, &[]);
        let expected = if order == "types" { "sink((int *)&item.value)" } else { "sink(&item.value.current)" };
        assert!(printed.contains(expected), "{printed}");
        round_trip(&decls, &printed, r#"
int main(void) {
    item.count = 17;
    item.value.current = 41;
    change();
    return item.count != 17 || item.value.current != 42;
}
"#);
    }
    for extra in [
        &["--assert", "prototype sink void sink(Pair *p)"][..],
        &["--option", "nocastprinting", "on"],
    ] {
        let printed = run("types", extra);
        assert!(printed.contains("sink(&item.value)"), "{printed}");
    }
    std::fs::remove_file(input).unwrap();
}
