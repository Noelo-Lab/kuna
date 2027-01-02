//! The p-code helpers a Carmel project header defines for its own compiler.
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use kuna_decomp::kuna_wordhelpers::definition;

use crate::common;

const MODEL: &str = r#"
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
typedef uint16_t u16; typedef uint32_t u32; typedef int16_t i16; typedef int32_t i32;
static const uint32_t edges[] = {
  0, 1, 2, 0x7f, 0x80, 0xff, 0x100, 0x7fff, 0x8000, 0x8001, 0xfffe, 0xffff, 0x10000, 0x7fffff, 0x800000,
  0xffffff, 0x1000000, 0x7fffffff, 0x80000000u, 0x80000001u, 0xfffffffeu, 0xffffffffu, 0x12345678, 0xa5a5a5a5u,
};
static uint64_t low(uint64_t x, int size) { return x & ((UINT64_C(1) << 8 * size) - 1); }
static int64_t sign(uint64_t x, int size) {
  int64_t top = INT64_C(1) << (8 * size - 1);
  return ((int64_t)low(x, size) ^ top) - top;
}
static bool fits(int64_t x, int size) { return x == sign((uint64_t)x, size); }
static int zeros(uint64_t x, int size) { int n = 0; while (n < 8 * size && !(x >> (8 * size - 1 - n) & 1)) n++; return n; }
static int failures;
#define CHECK(call, want) do { int64_t got = (int64_t)(call), expected = (int64_t)(want); \
  if (got != expected) { failures++; printf("%s x=%lx y=%lx: %lx, not %lx\n", #call, (long)x, (long)y, (long)got, (long)expected); } } while (0)
"#;

/// Run each definition on a host with the target's widths of `int` and `long`.
/// Every operand has bits above its p-code size, which the helper must ignore.
#[test]
fn every_helper_computes_its_operation_at_the_extremes() {
    if common::process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("skipping: no host C compiler");
        return;
    }
    let mut source = MODEL.to_string();
    let mut checks = String::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut define = |name: String, check: String| {
        writeln!(checks, "    CHECK({check});").unwrap();
        if !seen.insert(name.clone()) {
            return;
        }
        let c = definition(&name).unwrap_or_else(|| panic!("{name} has no definition"));
        let c = c.replace("_inline", "static").replace("unsigned long", "u32").replace("unsigned int", "u16")
            .replace("long", "i32").replace("(int)", "(i16)").replace("static int", "static i16");
        source.push_str(&c);
    };
    for a in 1..=4 {
        define(format!("LZCOUNT{a}"), format!("LZCOUNT{a}(x), zeros(low(x, {a}), {a})"));
        define(format!("CARRY{a}"), format!("CARRY{a}(x, y), (low(x, {a}) + low(y, {a})) >> {}", 8 * a));
        define(format!("SCARRY{a}"), format!("SCARRY{a}(x, y), !fits(sign(x, {a}) + sign(y, {a}), {a})"));
        define(format!("SBORROW{a}"), format!("SBORROW{a}(x, y), !fits(sign(x, {a}) - sign(y, {a}), {a})"));
        for b in 1..=4 {
            if a < b {
                define(format!("ZEXT{a}{b}"), format!("ZEXT{a}{b}(x), low(x, {a})"));
                define(format!("SEXT{a}{b}"), format!("SEXT{a}{b}(x), sign(x, {a})"));
            } else {
                for byte in 0..=a - b {
                    define(format!("SUB{a}{b}"), format!("SUB{a}{b}(x, {byte}), low((uint64_t)x >> {}, {b})", 8 * byte));
                }
            }
            if a + b <= 4 {
                define(format!("CONCAT{a}{b}"), format!("CONCAT{a}{b}(x, y), low(x, {a}) << {} | low(y, {b})", 8 * b));
            }
        }
    }
    write!(source, "int main(void) {{\n  int n = sizeof edges / sizeof *edges;\n  for (int i = 0; i < n * n; i++) {{\n    \
                    uint32_t x = edges[i / n], y = edges[i % n];\n{checks}  }}\n  return failures != 0;\n}}\n").unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("helpers.c"), source).unwrap();
    let built = common::process::required_output(
        Command::new("cc").args(["-std=c99", "-o", "helpers", "helpers.c"]).current_dir(dir.path()),
    );
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let run = common::process::required_output(&mut Command::new(dir.path().join("helpers")));
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));

    for (name, sign) in [("SEXT44", "long "), ("ZEXT44", "unsigned long ")] {
        let c = definition(name).unwrap();
        assert!(c.starts_with(&format!("_inline {sign}{name}(unsigned long x)")) && c.contains("(unsigned int)(x >> 16) << 16"), "{c}");
    }

    // A result or operand of five bytes, no size, or another operation.
    for name in ["CONCAT14", "CONCAT32", "SCARRY5", "SUB54", "SEXT25", "LZCOUNT", "CONCAT2", "SUB24", "halt_baddata", "f2"] {
        assert!(definition(name).is_none(), "{name}");
    }
}

/// 0: `return p[1] << 16 | p[0]`; 4: four words read with `*p++`;
/// 0x10: a sum of two bit fields stored in a third; 0x22: a bare return.
const CODE: [u32; 36] = [
    0xac3940, 0x31d80a, 0x2bd800, 0x2bec00, // join
    0xb18000, 0x2a041e, 0x2bec00, 0x2bec00, 0x2bec00, 0x2bec00, 0x31a6a0, 0x2bec00, 0x6e0214, 0x2bec00, 0x2bd800, 0x2bec00, // walk
    0xb1a680, 0x31a480, 0x8f060a, 0xf72525, 0x8f0300, 0xf53535, 0x922b44, 0x31ab34, 0x8f0703, 0xf80133, 0xabec00, 0x2bec00,
    0x31a680, 0x2bec00, 0x8f0703, 0xf53535, 0xb1aa14, 0x2bd800, // field
    0x2bd800, 0x2bec00,
];

fn export(options: &[&str]) -> (String, String) {
    let bytes: Vec<u8> = CODE.iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    export_image(&bytes, &[&["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0"], options].concat())
}

fn export_image(bytes: &[u8], options: &[&str]) -> (String, String) {
    let file = common::scratch_file("carmel-helpers", "bin");
    std::fs::write(&file, bytes).unwrap();
    let out = tempfile::tempdir().unwrap();
    let mut argv = vec!["decompile-project", file.to_str().unwrap(), "-o", out.path().to_str().unwrap()];
    argv.extend(options);
    let (stdout, stderr, status) = common::run_kuna(&argv);
    assert_eq!(status, 0, "{argv:?}\n{stderr}\n{stdout}");
    let name = file.file_name().unwrap().to_str().unwrap();
    let header = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
    let mut code = String::new();
    read_c(out.path(), &mut code);
    std::fs::remove_file(&file).unwrap();
    (header, code)
}

fn read_c(dir: &Path, code: &mut String) {
    for entry in std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()) {
        if entry.is_dir() {
            read_c(&entry, code);
        } else if matches!(entry.extension().and_then(|s| s.to_str()), Some("c" | "h")) {
            let source = std::fs::read_to_string(&entry).unwrap();
            for token in source.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                assert_ne!(token.trim_matches('_'), "asm", "{}", entry.display());
            }
            if entry.extension().is_some_and(|ext| ext == "c") {
                code.push_str(&source);
            }
        }
    }
}

fn defined(header: &str) -> Vec<&str> {
    header.lines().filter_map(|line| {
        let name = line.strip_prefix("_inline ")?.split_once('(')?.0.split(' ').next_back()?;
        Some(name)
    }).collect()
}

#[test]
fn carmel_dialect_selects_the_project_header_not_per_operation_macros() {
    for layout in [&[][..], &["--stream"], &["--layout", "per-function"], &["--layout", "per-function", "--stream"]] {
        for dialect in ["portable", "tasking"] {
            let (header, code) = export(&[&["--addr", "0", "--option", "carmelc", dialect][..], layout].concat());
            // Two words read one after the other are a `long` in DATA. Portable C has other writes to
            // land in between.
            if dialect == "tasking" {
                assert!(defined(&header).is_empty() && code.contains("(unsigned long *a0)\n{\n  return *a0;\n}"), "{code}");
            } else {
                assert_eq!(defined(&header), ["CONCAT22"]);
                assert!(code.contains("CONCAT22("));
            }
            assert!(header.contains("hardware ECFG = 0"));
            assert_eq!(header.contains("#error \"TASKING C requires ccarm"), dialect == "tasking");
            assert_eq!(header.contains("#define _at(address)"), dialect == "portable");
            assert!(header.contains("typedef unsigned int uint2;"));
            assert!(!code.contains("_CCARM") && !code.contains("CARMEL_STORE("), "{code}");
        }
    }
}

#[test]
fn stated_entry_state_keeps_the_word_helpers_in_the_header() {
    for layout in [&[][..], &["--layout", "per-function"]] {
        let options = ["--addr", "0x4", "--option", "carmelc", "tasking",
            "--assert-strict", "--assert", "entry-register * pacfg 2"];
        let (header, code) = export(&[&options[..], layout].concat());
        assert!(header.contains("pacfg = 2"), "{header}");
        assert!(code.contains("ALIGN2(") && defined(&header).contains(&"ALIGN2"), "{code}\n{header}");
    }
}

#[test]
fn every_layout_defines_the_helpers_its_code_calls() {
    let entries = ["--entry", "0", "--entry", "4", "--entry", "0x10", "--entry", "0x22"];
    for options in [
        &[][..], &["--stream"],
        &["--layout", "per-function"], &["--layout", "per-function", "--stream"],
    ] {
        let (header, code) = export(&[&entries[..], options].concat());
        assert_eq!(defined(&header), ["CONCAT22", "LZCOUNT2", "SCARRY2", "SHR2"], "{options:?}: {header}");
        for call in ["CONCAT22(", "LZCOUNT2(", "SCARRY2(", "SHR2("] {
            assert!(code.contains(call), "{options:?}: {code}");
        }
        assert!(!code.contains("LZCOUNT("), "{options:?}: {code}");
        // Another compiler keeps the declaration it can ask for.
        assert!(header.contains("#if !defined(SCARRY2) && !defined(_CCARM)\nextern bool SCARRY2(KUNA_ANY_ARGS);\n"), "{header}");
    }
    // A worker's helpers reach the header its parent writes.
    let image = crate::carmel_data::image_with_code(&crate::carmel_data::TABLE, &CODE[4..16]);
    for options in [&["--jobs", "2"][..], &["--jobs", "2", "--stream"]] {
        for extra in [&[][..], &["--option", "carmelc", "tasking"]] {
            let (header, code) = export_image(&image, &[options, extra].concat());
            assert_eq!(header.contains("#error \"TASKING C requires ccarm"), !extra.is_empty());
            if extra.is_empty() {
                assert!(code.contains("LZCOUNT2("), "{options:?}: {code}");
                assert_eq!(defined(&header), ["LZCOUNT2", "SHR2"], "{options:?}: {header}");
            } else {
                // The contract says that no pointer is circular.
                assert!(code.contains("assumes pacfg = 0 at entry") && defined(&header).is_empty(), "{options:?}: {code}");
            }
        }
    }
    // `v & ~(0xffffU >> LZCOUNT2(m))` starts a circular buffer. One helper of the TASKING dialect says so.
    let (header, code) = export(&["--addr", "0x4", "--option", "carmelc", "tasking", "--assert", "entry-register 0x4 pacfg 2"]);
    assert!(code.contains("ALIGN2("), "{code}");
    assert_eq!(defined(&header), ["ALIGN2"], "{header}");
    // A selection defines only what it calls.
    assert_eq!(defined(&export(&["--addr", "0"]).0), ["CONCAT22"]);
    assert!(defined(&export(&["--addr", "0x22"]).0).is_empty());
}

/// `a0 = *r0++ * *r4++ || a1 = *r0++ * *r4++` reads four words, which one zone of DATA
/// cannot deliver. Whether the pointers share a zone decides what the C has.
#[test]
fn too_many_reads_of_one_zone_enter_vector_2_and_say_what_is_missing() {
    const N: [u32; 2] = [0x2bec00; 2];
    let load = |register: u32, at: u32| [0x800000 | at, 0xc64280 | register << 2];
    let reads = [0x418428, 0x418c28];
    let image = |pointers: Option<(u32, u32)>| -> Vec<u8> {
        let mut code = vec![N; 7];
        if let Some((r0, r4)) = pointers {
            code.extend([load(0, r0), load(4, r4), N, N, N, N]);
        }
        code.extend([reads, N, N, [0x2bd800, 0x2bec00]]);
        code.iter().flatten().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect()
    };
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--entry", "0"];
    for (pointers, checked) in [
        (Some((0x100, 0x8100)), false), // one zone each
        (Some((0x100, 0x200)), true),
        (Some((0x8100, 0x8200)), true),
        (Some((0x100, 0x7fff)), true), // the second read of r4 is in the other zone
        (None, true),
    ] {
        for options in [&[][..], &["--stream"]] {
            let (header, code) = export_image(&image(pointers), &[&raw[..], options].concat());
            assert_eq!(code.contains("dataPortError(2);"), checked, "{pointers:x?}: {code}");
            assert_eq!(defined(&header).contains(&"dataPortError"), checked, "{pointers:x?}: {header}");
            assert_eq!(code.matches("Incomplete where dataPortError is reached").count(), usize::from(checked), "{code}");
        }
    }
}

/// The reads of four words through two unknown pointers and a return, then at 0x16 a
/// function that only returns, and at 0x1a one that calls it.
fn port_check_image() -> Vec<u8> {
    const N: [u32; 2] = [0x2bec00; 2];
    const RETURN: [u32; 2] = [0x2bd800, 0x2bec00];
    let mut code = vec![N; 7];
    code.extend([[0x418428, 0x418c28], N, N, RETURN, N, RETURN]);
    code.extend([[0xbffffc, 0xcf8203], N, RETURN]);
    code.iter().flatten().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect()
}

/// A consumer finds the incomplete path in the record, not only in the C.
#[test]
fn a_record_lists_the_check_that_the_c_keeps() {
    let file = common::scratch_file("carmel-port-warning", "bin");
    std::fs::write(&file, port_check_image()).unwrap();
    let image = file.to_str().unwrap();
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--json"];
    for argv in [
        &["decompile", image, "0x0", "--addr"][..],
        &["decompile-all", image, "--addr", "0x0", "--addr", "0x16"],
        &["decompile-all", image, "--addr", "0x0", "--addr", "0x16", "--option", "warnstyle", "banner"],
    ] {
        let (stdout, stderr, status) = common::run_kuna(&[argv, &raw[..]].concat());
        assert_eq!(status, 0, "{argv:?}: {stderr}");
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        for record in document["functions"].as_array().unwrap() {
            let found: Vec<_> = record["warnings"].as_array().unwrap().iter().filter(|w| w["kind"] == "data-port-fault").collect();
            if record["address"] != 0 {
                assert!(found.is_empty(), "{record}");
                continue;
            }
            assert_eq!(found.len(), 1, "{record}");
            assert!(record["error"].is_null() && found[0]["address"] == 0, "{record}");
            let message = found[0]["message"].as_str().unwrap();
            assert!(message.starts_with("Incomplete where dataPortError is reached: "), "{message}");
            let line = found[0]["line"].as_u64().unwrap() as usize;
            assert!(record["code"].as_str().unwrap().lines().nth(line - 1).unwrap().contains(message), "{record}");
        }
    }
    std::fs::remove_file(file).unwrap();
}

/// The compiler takes a call of the program's `_trap` for its own, a trap, and accepts
/// a declaration with the same type.
#[test]
fn a_program_function_named_like_the_trap_of_the_compiler_stops_the_build() {
    let image = port_check_image();
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--define-function", "0x16-0x1a=_trap"];
    let prototype = ["--assert", "prototype 0x16 void _trap(int n)"];
    for (selection, stopped) in [
        (&["--addr", "0", "--addr", "0x16"][..], true),
        (&["--addr", "0", "--addr", "0x1a"], true), // only its call is in the export
        (&["--addr", "0x1a"], true), // and no check
        (&["--addr", "0"], false),
        (&["--addr", "0x16"], false),
    ] {
        for options in [&[][..], &["--stream"], &["--layout", "per-function"], &prototype] {
            let (header, code) = export_image(&image, &[&raw[..], selection, options].concat());
            assert_eq!(header.contains("#error \"_trap is a function of the compiler"), stopped, "{selection:?} {options:?}: {header}{code}");
            assert_eq!(header.contains("  _trap(vector);\n"), !stopped && code.contains("dataPortError(2);"), "{selection:?} {options:?}: {header}");
        }
    }
}

/// The calls of a helper would bind to the program's function of that name.
#[test]
fn a_program_name_that_a_helper_needs_stops_the_build() {
    let (header, _) = export(&["--entry", "4", "--define-function", "0x22-0x24=LZCOUNT2"]);
    assert!(!defined(&header).contains(&"LZCOUNT2"), "{header}");
    assert!(header.contains("#ifdef _CCARM\n#error \"LZCOUNT2 is "), "{header}");
    // The name alone is no conflict where the code calls no such helper.
    let (header, _) = export(&["--entry", "0", "--define-function", "0x22-0x24=LZCOUNT2"]);
    assert!(!header.contains("#error"), "{header}");
}

/// Bits 8 and up of a byte stay in its word unless the C drops them.
#[test]
fn a_truncated_byte_is_extended_from_its_own_sign() {
    let file = common::scratch_file("carmel-helpers-byte", "bin");
    // The upper word of `(long)p[0] << 8`, plus `p[1] << 8 >> 8`.
    let code = [0xb1a680u32, 0x31d274, 0xbe1220, 0x3e12f0, 0xa00001, 0xc36248, 0xbd2910, 0x3d2970, 0x920344, 0x2bd800];
    let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    std::fs::write(&file, bytes).unwrap();
    let (c, stderr, status) = common::run_kuna(&[
        "decompile", file.to_str().unwrap(), "0", "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0",
    ]);
    std::fs::remove_file(file).unwrap();
    assert_eq!(status, 0, "{stderr}");
    assert!(c.contains("SEXT12((char)(") && !c.contains("= (char)("), "{c}");
    assert!(c.contains("* 0x100 & 0xffffff;"), "{c}");
}

/// The caller fills the register: a bare return of a narrow parameter must
/// still give that parameter's value.
#[test]
fn a_narrow_parameter_is_extended_once_on_entry() {
    for (declaration, extended) in [
        ("uint1 f(uint1 n)", "  n &= 0xff;\n"),
        ("int1 f(int1 n)", "  n = SEXT12(n);\n"),
        ("uint2 f(uint2 n)", ""),
    ] {
        let (header, code) = export(&["--addr", "0x22", "--assert", &format!("prototype 0x22 {declaration}")]);
        let (body, _) = code.split_once("  return n;\n}").unwrap_or_else(|| panic!("{declaration}: {code}"));
        assert!(body.contains(extended), "{declaration}: {code}");
        let statements = body.matches("  n &= ").count() + body.matches("  n = ").count();
        assert_eq!(statements, usize::from(!extended.is_empty()), "{declaration}: {code}");
        assert_eq!(defined(&header).contains(&"SEXT12"), extended.contains("SEXT12"), "{header}");
        // The statement stays out of every declaration.
        assert!(!header.contains("n &= ") && !header.contains(" n;"), "{header}");
    }
}

/// A `float` in two words, and one handed on as an integer, keep their bits.
#[test]
fn a_float_is_reinterpreted_without_a_union() {
    let prototype = |declaration: &str| export(&["--addr", "0", "--assert", &format!("prototype 0 {declaration}")]);
    let (header, code) = prototype("float f(int *p)");
    assert!(code.contains("return BITS_FLOAT(CONCAT22("), "{code}");
    assert!(!code.contains("union {"), "{code}");
    assert!(header.contains("static float BITS_FLOAT(unsigned long x)\n{"), "{header}");
    let bare = |declaration: &str| export(&["--addr", "0x22", "--assert", &format!("prototype 0x22 {declaration}")]);
    for (declaration, text) in [
        ("uint4 f(float x)", "return FLOAT_BITS(x);"),
        ("long f(float x)", "return (long)FLOAT_BITS(x);"),
        ("float f(long x)", "return BITS_FLOAT(x);"),
    ] {
        let (header, code) = bare(declaration);
        assert!(code.contains(text) && !code.contains("union {"), "{declaration}: {code}");
        let helper = if text.contains("FLOAT_BITS") { "static unsigned long FLOAT_BITS(" } else { "static float BITS_FLOAT(" };
        assert!(header.contains(helper), "{declaration}: {header}");
    }
}

/// The project of one function, given as its instruction words.
fn export_words(code: &[u32], declaration: &str) -> (String, String) {
    let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    let prototype = format!("prototype 0 {declaration}");
    export_image(&bytes, &[
        "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--addr", "0", "--assert", &prototype,
    ])
}

/// The compiler keeps 40 bits of a `long` sum, through a cast too. Where the
/// original dropped the upper eight, the C has to, if something reads them.
#[test]
fn a_sum_that_wraps_drops_its_guard_bits_where_they_are_read() {
    const N: u32 = 0x2bec00;
    // a2 = gm; a1 = gn or 0x70001235; a2 += a1; a2 <<= 8; a2 <<= -8; *(long*)0xe007 = a2
    let add = [0xb8e009, 0xc36229, 0xb8e00b, 0xc36225, 0x930d22, 0x3e1210, 0x3e12f0, N, 0x8ae007, 0xc361e2, 0x2bd800, N];
    let bytes: Vec<u8> = add.iter().flat_map(|w: &u32| w.to_le_bytes()[..3].to_vec()).collect();
    let run = |mode: &str, dialect: &str| {
        let mode = format!("entry-register f ecfg {mode}");
        // Nothing is left in the pipeline at the entry.
        let empty = [
            "wbReadyN", "wbYoungN", "d2P0", "d2P1", "lateD1", "lateD2", "lateDA", "lateOF", "extYoungAt", "extMiddleAt", "extReadyAt",
            "lsaAge", "leaAge", "lcAge", "statusAge", "countAge", "startAge", "ofValid",
        ].map(|register| format!("entry-register f {register} 0"));
        let mut options = vec![
            "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--entry", "0", "--define-function", "0x0-0xc=f",
            "--option", "carmelc", dialect, "--assert", "prototype f void f(void)", "--assert", "data [DATA,0xe007] long gl",
            "--assert", "data [DATA,0xe009] long gm", "--assert", "data [DATA,0xe00b] long gn", "--assert", &mode,
        ];
        options.extend(empty.iter().flat_map(|fact| ["--assert", fact.as_str()]));
        export_image(&bytes, &options)
    };
    for dialect in ["portable", "tasking"] {
        // ecfg.SR1 halves the stored sum, so bit 31 decides about bit 30.
        let (header, c) = run("0x20", dialect);
        assert!(c.contains("SEXT44((unsigned long)gm + gn)"), "{c}");
        assert!(header.contains("_inline long SEXT44(unsigned long x)"), "{header}");
        // A plain store takes the low 32 bits. The overflow is still not one of a long.
        let (header, c) = run("0", dialect);
        assert!(c.contains("(unsigned long)gm + gn") && !c.contains("EXT44") && !header.contains("EXT44"), "{c}");
    }
}

/// The C of `f`, in a mode without saturation and with nothing left in the
/// pipeline at the entry.
fn export_ready(code: &[u32], facts: &[&str], dialect: &str) -> String {
    let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    let function = format!("0x0-{:#x}=f", code.len());
    let state = [
        "ecfg", "wbReadyN", "wbYoungN", "d2P0", "d2P1", "lateD1", "lateD2", "lateDA", "lateOF", "extYoungAt", "extMiddleAt",
        "extReadyAt", "lsaAge", "leaAge", "lcAge", "statusAge", "countAge", "startAge", "ofValid",
    ].map(|register| format!("entry-register f {register} 0"));
    let mut options = vec![
        "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--entry", "0", "--define-function", &function,
        "--option", "carmelc", dialect,
    ];
    options.extend(facts.iter().copied().chain(state.iter().map(String::as_str)).flat_map(|fact| ["--assert", fact]));
    export_image(&bytes, &options).1
}

/// The compiler returns an unsigned sum with the bits it carries out of the `long`, and a
/// caller that reads the sign of the result sees them. So the C drops them first.
#[test]
fn an_unsigned_sum_drops_its_guard_bits_where_it_is_returned() {
    // a0 += a1; return
    let code = [0x130c02, 0x2bec00, 0x2bd800, 0x2bec00];
    for dialect in ["portable", "tasking"] {
        let c = export_ready(&code, &["prototype f unsigned long f(unsigned long a, unsigned long b)"], dialect);
        assert!(c.contains("return ZEXT44(a + b);"), "{c}");
    }
}

/// The arithmetic that wraps is unsigned in C. What reads the sign of the result
/// inside the same expression has to see a `long` again.
#[test]
fn arithmetic_that_wraps_is_signed_again_where_its_sign_is_read() {
    const N: u32 = 0x2bec00;
    for (shifts, text) in [
        // a0 += a1; a0 <<= 11; a0 <<= -9
        ([0x3e0016, 0x3e00ee], "return (long)(((unsigned long)a + b) * 8) >> 1;"),
        // The last one by -8: a return converts by itself.
        ([0x3e0016, 0x3e00f0], "return ((unsigned long)a + b) * 8;"),
        ([0x3e0010, 0x3e00ee], "return SEXT44((unsigned long)a + b) >> 1;"),
    ] {
        let code = [0x130c02, N, shifts[0], N, shifts[1], N, 0x2bd800, N];
        for dialect in ["portable", "tasking"] {
            let c = export_ready(&code, &["prototype f long f(long a, long b)"], dialect);
            assert!(c.contains(text), "{text}: {c}");
        }
    }
}

/// `a + (b + c)` prints without the parentheses, and C then adds `a + b` first.
/// The first sum that can overflow is unsigned, whatever the machine added first.
#[test]
fn the_first_sum_that_can_overflow_is_unsigned_as_c_groups_it() {
    const N: u32 = 0x2bec00;
    let facts = [
        "prototype f void f(void)", "data [DATA,0xe000] long out", "data [DATA,0xe002] int gi", "data [DATA,0xe003] int gj",
        "data [DATA,0xe004] long gm", "data [DATA,0xe006] long gn", "data [DATA,0xe008] long go",
        "data [DATA,0xe00a] unsigned long gu",
    ];
    // a2 = first; a1 = second; a0 = third; a1 += a0; a2 += a1 or a2 -= a1; out = a2
    let code = |second: u32, third: u32, last: u32| {
        [0xb8e004, 0xc36229, second, 0xc36225, third, 0xc36221, N, N, 0x130c90, N, last, N, 0x8ae000, 0xc361e2, 0x2bd800, N]
    };
    let (add, subtract) = (0x130d22, 0x070d14);
    for dialect in ["portable", "tasking"] {
        for (words, text) in [
            // Only the last term is unsigned by itself.
            (code(0xb8e006, 0xb8e00a, add), "out = (unsigned long)gm + gn + gu;"),
            (code(0xb8e006, 0xb8e008, add), "out = gm + (unsigned long)gn + go;"),
            // The parentheses stay here, and so does the cast inside them.
            (code(0xb8e006, 0xb8e008, subtract), "out = gm - ((unsigned long)gn + go);"),
        ] {
            let c = export_ready(&words, &facts, dialect);
            assert!(c.contains(text), "{text}: {c}");
        }
        // a2 = gi; a1 = gj; a0 = gm; a2 += a1; a1 = gn; a1 += a0; a2 += a1; out = a2
        let safe = [
            0xb8e002, 0xc36228, 0xb8e003, 0xc36224, 0xb8e004, 0xc36221, add, N, 0xb8e006, 0xc36225, 0x930c90, 0x130d22, 0x8ae000,
            0xc361e2, 0x2bd800, N,
        ];
        let c = export_ready(&safe, &facts, dialect);
        assert!(c.contains("out = (long)gi + (long)gj + (unsigned long)gn + gm;"), "{c}");
    }
}

fn repeated_words(code: &[u32], dialect: &str, ready: u8) -> String {
    let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes().into_iter().take(3)).collect();
    let function = format!("0-{:#x}=repeat_words", code.len());
    let mut options = vec![
        "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--entry", "0",
        "--define-function", &function, "--option", "carmelc", dialect, "--assert-strict",
    ];
    let assertions = [
        "pendingReadyN", "pendingYoungN", "pendingExtReadyAt", "pendingExtMiddleAt", "pendingExtYoungAt",
        "pendingP0", "pendingP1", "pendingD1", "pendingD2", "pendingDA", "pendingOF", "activeMode", "ecfg", "pstatus",
    ].map(|name| format!("entry-register repeat_words {name} {}", if name == "pendingReadyN" { ready } else { 0 }));
    for assertion in &assertions { options.extend(["--assert", assertion]); }
    let (_, mut c) = export_image(&bytes, &options);
    c.truncate(c.find("\n}\n").unwrap_or_else(|| panic!("{c}")));
    c
}

#[test]
fn a_pair_retires_once_per_iteration_even_with_a_possible_global_alias() {
    // Store a long to DATA before the compiler's `for (i=0; i<13; ++i) *p++ = 0L;`.
    const N: u32 = 0x2bec00;
    let code = [0x8ae007, 0xc361e2, 0x2a0d21, N, N, N, 0x31c400, N, 0x31e804, N, 0x2c2004, N, 0x2bd800, N];
    let c = repeated_words(&code, "portable", 0);
    let (before, rest) = c.split_once("do {").unwrap_or_else(|| panic!("{c}"));
    let (body, after) = rest.split_once("} while").unwrap();
    assert!(before.contains("dat_e007 =") && before.contains("dat_e008 ="), "{c}");
    assert!(body.contains("*a0 = 0;") && body.contains("a0[1] = 0;") && body.contains("&a0[2]"), "{c}");
    assert!(!body.contains("if (") && !after.contains("*a0 =") && !c.contains("pendingReadyA"), "{c}");
    assert!(after.contains("pendingReadyN = 0;") && after.contains("pendingYoungN = 0;"), "{c}");
    // Nothing reads memory in between, so TASKING C stores at once: 12 pairs and the last one.
    let c = repeated_words(&code, "tasking", 0);
    let (before, rest) = c.split_once("while (v1 > 1) {").unwrap_or_else(|| panic!("{c}"));
    assert!(before.contains("v1 = 0xd;") && before.contains("dat_e007 =") && before.contains("dat_e008 ="), "{c}");
    for part in rest.split_once("  }\n").map(|(body, after)| [body, after]).unwrap() {
        assert!(part.contains("*a0 = 0;") && part.contains("a0[1] = 0;"), "{c}");
    }
    assert!(!c.contains("pending"), "{c}");
}

#[test]
fn an_incoming_pair_precedes_the_repeated_clear() {
    const N: u32 = 0x2bec00;
    let code = [0x2a0d21, N, N, N, 0x31c400, N, 0x31e804, N, 0x2c2004, N, 0x2bd800, N];
    let c = repeated_words(&code, "portable", 2);
    let (before, rest) = c.split_once("do {").unwrap_or_else(|| panic!("{c}"));
    assert!(before.contains("*pendingReadyA = pendingReadyV;\n  *pendingReadyB = pendingReadyW;"), "{c}");
    assert!(rest.contains("*a0 = 0;") && rest.contains("a0[1] = 0;") && !rest.contains("pendingReadyA"), "{c}");
}

#[test]
fn a_load_before_the_previous_iterations_store_may_alias_it() {
    // Read a pair through r4, advance r0, issue a pair store at the end of
    // the repeat. Both next-iteration reads still see the old words.
    const N: u32 = 0x2bec00;
    let code = [0x2a0718, N, 0x31d908, N, 0x2c2004, N, 0x31e804, N, 0x2bd800, N];
    for dialect in ["portable", "tasking"] {
        let c = repeated_words(&code, dialect, 0);
        let (_, rest) = c.split_once("do {").unwrap_or_else(|| panic!("{c}"));
        let (body, after) = rest.split_once("} while").unwrap();
        let (_, stores) = body.split_once(" = *a1;").unwrap_or_else(|| panic!("{c}"));
        // TASKING C lands both words of the earlier pass at one place, behind this pass's load.
        assert!(stores.contains(if dialect == "tasking" { "      *(int *)v" } else { "&& (*" }), "{c}");
        assert_eq!(after.lines().filter(|line| line.trim_start().starts_with('*')).count(), 1, "{c}");
    }
}

/// An `int` that can overflow is computed in `unsigned int`. A step by one that a
/// comparison keeps in range stays plain.
#[test]
fn an_int_that_can_overflow_is_unsigned_unless_a_comparison_bounds_it() {
    const N: u32 = 0x2bec00;
    let facts = [
        "prototype f void f(void)", "data [DATA,0xe002] int gi", "data [DATA,0xe003] int gj", "data [DATA,0xe004] int gk",
    ];
    // a2h = gj; gk = a2h; a2l = gi; cmp(a2l, a2h); if (skip) goto end; a2l += 1 or -= 1; gk = a2l
    let step = |skip: u32, by: u32| {
        [
            0xb8e003, 0xc36268, 0x9ae004, 0xc360e2, 0xabec00, N, 0xb8e002, 0xc36248, 0xa09a54, skip, by, N, 0x92e004, 0xc360e2,
            0x2bd800, N,
        ]
    };
    let (ge, gt, le) = (0x281414, 0x281814, 0x282014);
    let (inc, dec) = (0x21aca4, 0x212ca4);
    // a2h = gi; a2h += gk; a2h += gj; gk = a2h
    let sum = [0xb8e002, 0xc36268, 0x9ae004, 0x913471, 0x9ae003, 0x913471, 0x9ae004, 0xc360e2, 0x2bd800, N];
    // a2h = 0xff; a2l = gj & a2h; a2h &= gi; a2 = a2h * a2l; gk = a2l
    let product = [0x8000ff, 0xc64268, 0x9ae003, 0xe648e2, 0x9ae002, 0xe668e2, 0x4165a4, N, 0x92e004, 0xc360e2, 0x2bd800, N];
    for dialect in ["portable", "tasking"] {
        for (words, text) in [
            (&step(ge, inc)[..], "= gi + 1;"),                 // gi < gj
            (&step(gt, inc), "= (unsigned int)gi + 1;"),       // gi <= gj
            (&step(le, dec), "= gi + -1;"),                    // gi > gj
            (&step(ge, dec), "= (unsigned int)gi + -1;"),      // gi < gj
            (&sum, "= gj + (unsigned int)gk + gi;"),
            // The masks are unsigned already.
            (&product, "= (gi & 0xffU) * (gj & 0xffU);"),
        ] {
            let c = export_ready(words, &facts, dialect);
            assert!(c.contains(text), "{text}: {c}");
        }
    }
}

/// A left shift of a number that can be negative, or into the sign, is unsigned. The
/// type of the count has no part in that.
#[test]
fn a_left_shift_is_unsigned_unless_its_bits_stay_below_the_sign() {
    const N: u32 = 0x2bec00;
    let facts = [
        "prototype f void f(void)", "data [DATA,0xe002] int gi", "data [DATA,0xe003] int gj", "data [DATA,0xe004] int gk",
    ];
    // a1l = 3; a0l = gj << a1l; gk = a0l
    let any = [0x318206, N, 0x91e003, 0xf32071, 0x90e004, 0xc360e2, 0x2bd800, N];
    // a2h = gj; a2l = gi; a2l &= 0xff; a2h &= 7; a2h = a2l << a2h; gk = a2h
    let small = [
        0xb8e003, 0xc36268, 0xb8e002, 0xc36248, 0x8f00ff, 0xe64a4a, 0x8f0007, 0xe66a6a, 0x3eea54, N, 0x9ae004, 0xc360e2, 0x2bd800, N,
    ];
    for dialect in ["portable", "tasking"] {
        for (words, text) in [(&any[..], "gk = (unsigned int)gj << 3;"), (&small, "gk = (gi & 0xffU) << (gj & 7U);")] {
            let c = export_ready(words, &facts, dialect);
            assert!(c.contains(text), "{text}: {c}");
        }
    }
}

/// In the TASKING dialect the locals of a type share a line, without their registers.
/// Portable C has one line for each.
#[test]
fn the_locals_of_a_type_share_a_line_in_tasking_c() {
    const N: u32 = 0x2bec00;
    let words = [0x2a0718, N, 0x31d908, N, 0x2c2004, N, 0x31e804, N, 0x2bd800, N];
    for dialect in ["portable", "tasking"] {
        let code = repeated_words(&words, dialect, 0);
        let (locals, statements) = code.split_once("\n{\n").unwrap().1.split_once("\n  \n").unwrap();
        let (mut types, mut names) = (Vec::new(), Vec::new());
        for line in locals.lines() {
            let line = line.split(" // ").next().unwrap().trim().trim_end_matches(';');
            let first = line.split(',').next().unwrap();
            types.push(first[..first.rfind([' ', '*']).unwrap()].trim_end_matches([' ', '*']));
            names.extend(line.split(',').map(|one| one.rsplit([' ', '*']).next().unwrap()));
        }
        let lines = types.len();
        types.sort();
        types.dedup();
        assert_eq!(lines, if dialect == "tasking" { types.len() } else { names.len() }, "{code}");
        assert!(lines < names.len() || dialect == "portable", "{code}");
        for used in statements.split(|c: char| !c.is_ascii_alphanumeric()) {
            let local = used.strip_prefix('v').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            assert!(!local || names.contains(&used), "{used}: {code}");
        }
    }
}

/// The machine shifts by up to 63. Counts through 31 can use an unsigned long,
/// but a count that can reach 32 needs a helper even before truncation.
#[test]
fn a_shift_by_the_width_or_more_prints_as_a_call() {
    const N: u32 = 0x2bec00;
    let facts = [
        "prototype f void f(void)", "data [DATA,0xe002] int gi", "data [DATA,0xe003] int gj", "data [DATA,0xe004] int gk",
    ];
    // a2h = gj; a2l = gi; a2l &= 0xff; a2h &= mask; a2h = a2l << a2h; gk = a2h
    let shift = |mask: u32| {
        [
            0xb8e003, 0xc36268, 0xb8e002, 0xc36248, 0x8f00ff, 0xe64a4a, 0x8f0000 | mask, 0xe66a6a, 0x3eea54, N, 0x9ae004, 0xc360e2,
            0x2bd800, N,
        ]
    };
    for dialect in ["portable", "tasking"] {
        for mask in [0xf, 0x10, 0x11, 0x1f, 0x20, 0x3f] {
            let c = export_ready(&shift(mask), &facts, dialect);
            let operation = match mask {
                0..=15 => "(gi & 0xffU) << (gj &",
                16..=31 => "(unsigned long)(gi & 0xff) << ",
                _ => "SHL4((unsigned long)(gi & 0xff),",
            };
            assert!(c.contains(operation), "{mask:#x}: {c}");
            assert_eq!(c.contains("SHL"), mask >= 32, "{mask:#x}: {c}");
        }
    }
}

/// `a0 <<= 1` takes the guard byte from what entered the function.
#[test]
fn a_guard_byte_needs_state_from_the_original_caller() {
    let bytes: Vec<u8> = [0x3e0002u32, 0x2bd800].iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    for layout in [&[][..], &["--stream"], &["--layout", "per-function"], &["--layout", "per-function", "--stream"]] {
        let mut options = vec!["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--addr", "0"];
        options.extend_from_slice(layout);
        if !layout.contains(&"--stream") {
            options.extend(["--assert", "prototype 0 unsigned long f(unsigned long x)"]);
        }
        let (header, c) = export_image(&bytes, &options);
        let lines = |text: &str, line: &str| text.lines().filter(|l| *l == line).count();
        assert_eq!(lines(&header, "extern unsigned int entryGuard0;"), 1, "{layout:?}: {header}");
        assert_eq!(lines(&c, "unsigned int entryGuard0;"), 0, "{layout:?}: {c}");
        assert!(c.contains("/* WARNING: Incomplete without entry state. The caller sets entryGuard0 to bits 39 to 32 of a0 for each entry. */"), "{c}");
        for text in [&header, &c] {
            assert!(!text.contains("asm(") && !text.contains("#pragma asm") && !text.contains("entryGuard0("), "{layout:?}: {text}");
            assert!(!text.contains("entryGuard1"), "{layout:?}: {text}");
        }
    }
}

#[test]
fn a_guard_parameter_supplies_only_its_own_accumulator() {
    let bytes: Vec<u8> = [0x930c02u32, 0x2bec00, 0x2bd800, 0x2bec00].iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    let (_, c) = export_image(&bytes, &[
        "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--addr", "0",
        "--option", "carmelc", "tasking", "--assert-strict",
        "--assert", "entry-register 0x0 ecfg 4",
        "--assert", "prototype 0 unsigned long sub_0(unsigned long x,unsigned long y,uint1 upper)",
        "--assert", "param sub_0::0 [register,0,4] unsigned long x",
        "--assert", "param sub_0::1 [register,8,4] unsigned long y",
        "--assert", "param sub_0::2 gb0 uint1 upper",
    ]);
    assert!(c.contains("CONCAT14(upper,x)") && c.contains("entryGuard1"), "{c}");
    assert!(!c.contains("entryGuard0") && !c.contains("entryStateUnknown"), "{c}");
}

/// `a0 += a1` needs two guard bytes. The TASKING dialect says so in one comment and records
/// the same warnings as portable C, which has a comment for each.
#[test]
fn tasking_c_names_what_the_entry_supplies_in_one_comment() {
    let bytes: Vec<u8> = [0x930c02u32, 0x2bec00, 0x2bd800, 0x2bec00].iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    let file = common::scratch_file("carmel-entry-line", "bin");
    std::fs::write(&file, bytes).unwrap();
    let run = |dialect: &str| {
        let (stdout, stderr, status) = common::run_kuna(&[
            "decompile", file.to_str().unwrap(), "0x0", "--addr", "--json", "--raw-image", "--target", "Carmel:LE:24:default",
            "--base", "0", "--option", "carmelc", dialect, "--assert", "entry-register 0x0 ecfg 4",
        ]);
        assert_eq!(status, 0, "{stderr}");
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let function = &document["functions"][0];
        let said: Vec<String> = function["warnings"].as_array().unwrap().iter()
            .filter(|w| w["kind"] == "entry-guard").map(|w| w["message"].to_string()).collect();
        (function["code"].as_str().unwrap().to_owned(), said)
    };
    let ((portable, all), (tasking, same)) = (run("portable"), run("tasking"));
    std::fs::remove_file(&file).unwrap();
    assert!(all.len() == 2 && all == same, "{all:?} {same:?}");
    assert_eq!(portable.matches("Incomplete without entry state").count(), 2, "{portable}");
    assert_eq!(tasking.matches("Incomplete without entry state").count(), 1, "{tasking}");
    assert!(tasking.contains("The caller sets entryGuard0 (bits 39 to 32 of a0), entryGuard1 (bits 39 to 32 of a1). */"), "{tasking}");
}

/// `push(gb5); push(a5)`, two nops and the pops, beside a function that has the
/// name of the local that keeps the first provider's result.
#[test]
fn a_snapshot_of_an_accumulator_takes_no_name_of_the_program() {
    let bytes: Vec<u8> = [0xb0275au32, 0x30378a, 0x2bec00, 0x2bec00, 0xabec00, 0x30338a, 0xb0265a, 0x2bd800, 0x2bd800, 0x2bec00]
        .iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--entry", "0"];
    for layout in [&[][..], &["--stream"], &["--layout", "per-function"]] {
        let (_, c) = export_image(&bytes, &[&raw[..], layout].concat());
        assert!(c.contains("  unsigned long a5AtEntry = entryA5();"), "{layout:?}: {c}");
        assert_eq!(c.matches("entryA5();").count(), 1, "{layout:?}: {c}");
        let (header, c) = export_image(&bytes, &[&raw[..], layout, &["--define-function", "0x8-0xa=a5AtEntry"]].concat());
        assert!(!header.contains("#error"), "{header}");
        assert!(!c.contains(" a5AtEntry = entryA5();"), "{layout:?}: {c}");
        let local = c.lines().find_map(|l| l.trim().strip_prefix("unsigned long ")?.strip_suffix(" = entryA5();")).unwrap();
        assert!(local.starts_with("a5AtEntry") && c.matches(local).count() > 1, "{layout:?}: {c}");
    }
}

/// Data with a provider's name would be read, or called, in its place.
#[test]
fn data_of_the_program_cannot_take_the_name_of_a_provider() {
    let bytes = [0x00, 0xec, 0x2b, 0x00, 0xec, 0x2b, 0x00, 0x50, 0xa6, 0xe2, 0x60, 0xc3, 0x00, 0xd8, 0x2b, 0x00, 0xec, 0x2b];
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--entry", "0"];
    let (header, c) = export_image(&bytes, &[&raw[..], &["--assert", "data [DATA,0x5000] unsigned short entryR6"]].concat());
    assert!(header.contains("#error \"entryR6 is "), "{header}\n{c}");
}

/// The compiler's `-x` is a library call that keeps the sign of zeros and
/// denormalized numbers, and it has no exact literal for either.
#[test]
fn a_float_keeps_bits_that_its_arithmetic_would_lose() {
    // a2 = 0x80000000; a0 = a0 ^ a2. a2 = 0x7fffffff; a0 = a0 & a2.
    let negate = [0x808000, 0xc64228, 0xbe1220, 0x6f0c04, 0x2bd800, 0x2bec00];
    let absolute = [0x80ffff, 0xc6c228, 0x807fff, 0xc64268, 0xe30c04, 0x2bd800];
    for (code, text) in [(negate, "^ 0x80000000"), (absolute, "& 0x7fffffff")] {
        let (header, c) = export_words(&code, "float f(float x)");
        assert!(c.contains(&format!("return BITS_FLOAT(FLOAT_BITS(x) {text});")), "{c}");
        assert!(header.contains("static float BITS_FLOAT(") && header.contains("static unsigned long FLOAT_BITS("), "{header}");
    }
    for (code, text) in [
        (&[0x808000, 0xc64220, 0xbe0020, 0x2bd800][..], "return BITS_FLOAT(0x80000000);"),
        (&[0xb1c002, 0x2bd800], "return BITS_FLOAT(1);"),
        (&[0x80cccd, 0xc6c220, 0x803dcc, 0xc64260, 0x2bd800, 0x2bec00], "return 0.1f;"),
    ] {
        let (_, c) = export_words(code, "float f(void)");
        assert!(c.contains(text), "{c}");
    }
}

/// The compiler has no eight-byte integer and no compound literal.
#[test]
fn a_double_moves_as_two_longs() {
    // a0 = a1, the upper half of the argument.
    let (header, c) = export_words(&[0xb1d042, 0x2bd800], "uint4 f(double x)");
    assert!(c.contains("return SUB84(DOUBLE_BITS(x),4);"), "{c}");
    assert!(header.contains("static undefined8 DOUBLE_BITS(double x)\n{"), "{header}");
    let (_, c) = export_words(&[0xb1d040, 0x2bd800], "uint4 f(double x)");
    assert!(c.contains("return SUB84(DOUBLE_BITS(x),0);"), "{c}");
    // a0 = *(long *)r0; a1 = *(long *)(r0 + 2).
    let load = [0x31d800, 0x2bec00, 0xa00002, 0xc36225, 0x2bd800, 0x2bec00];
    let (header, c) = export_words(&load, "double f(double *p)");
    assert!(c.contains("return BITS_DOUBLE(CONCAT44(") && !c.contains("union {"), "{c}");
    for helper in ["static double BITS_DOUBLE(undefined8 x)\n{", "static undefined8 CONCAT44(unsigned long high, "] {
        assert!(header.contains(helper), "{header}");
    }
}

/// `double f(double x) { return x; }` without optimization stores both halves of
/// the argument. In a saturating mode a store depends on the accumulator's upper
/// byte, which is not part of `x`.
#[test]
fn the_byte_above_half_a_double_is_not_the_parameter() {
    let (_, c) = export_words(&[
        0xbffffb, 0xc6029f, 0x8800fd, 0xc3619e, 0x8900ff, 0xc3619e, 0xabec00, 0x2bec00, 0xa700fd, 0xc36221, 0xa700ff,
        0xc36225, 0x2c580e, 0x2bec00, 0x2bd800, 0x2bec00,
    ], "double f(double x)");
    assert!(!c.contains("x._") && !c.contains("SLT5(x,") && !c.contains("SUB54(x,"), "{c}");
    for name in ["x_1", "x_2"] {
        assert!(c.contains(&format!("undefined5 {name};")) && c.contains(&format!("SLT5({name},ZEXT45(0))")), "{c}");
    }
}

/// `a0h = c; *(long*)r4++ = a0h << 15` halves the forty bits when bit 5 of `ecfg`
/// is set. The five-byte constant is converted, and the long is stored at once.
#[test]
fn a_shifted_five_byte_constant_is_converted() {
    for (high, wide) in [
        (0x0200, "ZEXT45(0x1000000L)"),
        (0x7fff, "ZEXT45(0x3fff8000L)"),
        (0x8000, "SEXT45(-0x40000000L)"),
        (0xffff, "SEXT45(-0x8000L)"),
    ] {
        let mut code = vec![0x800000 | high, 0xc64260];
        code.extend([0x2bec00; 12]);
        code.extend([0x8f000f, 0xf2a931]);
        code.extend([0x2bec00; 8]);
        code.extend([0x2bd800, 0x2bec00]);
        code.extend([0x2bec00; 12]);
        let (header, c) = export_words(&code, "void f(int *a, uint4 *p)");
        assert!(c.contains(&format!("  *p = SUB54(SAR5({wide},(ecfg & 0x20) != 0),0);")), "{c}");
        assert!(header.contains(&format!("static undefined5 {}(", &wide[..wide.find('(').unwrap()])), "{header}");
    }
}

/// `if (a < b) a0 = x; else a0 = y; return a0;` with constants of an accumulator.
#[test]
fn a_negative_int_beside_an_unsigned_word_keeps_its_sign() {
    let choose = |x: [u32; 2], y: [u32; 2], declaration: &str| {
        let mut code = vec![0x209a02, 0x2bec00]; // cmp(a0l,a1l)
        code.extend([0x2bec00; 14]);
        code.extend([0x282438, 0x2bec00]); // 16: if (lt1) goto 30
        code.extend(y);
        code.extend([0x2bec00; 8]);
        code.extend([0x2b0060, 0x2bec00]); // 28: goto 40
        code.extend(x);
        code.extend([0x2bec00; 20]);
        code.extend([0x2bd800, 0x2bec00]);
        export_words(&code, declaration).1
    };
    let signed = |value: u32| [0x800000 | value, 0xc64220];
    let unsigned = |value: u32| [0x800000 | value, 0xc6c220];
    let c = choose(signed(0xffff), unsigned(0x8000), "int4 f(int2 a, int2 h, int2 b)");
    assert!(c.contains("(b <= a) ? 0x8000L : -1;"), "{c}");
    for (x, y) in [(signed(0xffff), unsigned(0x7fff)), (signed(1), unsigned(0x8000)), (signed(0x8000), unsigned(0x8000))] {
        let c = choose(x, y, "int4 f(int2 a, int2 h, int2 b)");
        assert!(!c.contains(" 0x8000L") && !c.contains("0x7fffL"), "{c}");
    }
}

#[test]
fn computed_device_calls_mask_the_address_and_evaluate_each_operand_once() {
    if common::process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("skipping: no host C compiler");
        return;
    }
    let (header, _) = export(&["--entry", "0"]);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ports.h"), header).unwrap();
    std::fs::write(dir.path().join("ports.c"), r#"
#include "ports.h"
static unsigned long address;
static unsigned int word;
void ext_write(unsigned int n, unsigned int v) { address = n; word = v; }
void io_write(unsigned long n, unsigned int v) { address = n; word = v; }
unsigned int io_read(unsigned long n) { return n == address ? word : 0; }
unsigned int ext_read(unsigned int n) { return n == address ? word : 0; }
int main(void) {
    unsigned int e = 0xffff, v = 41;
    unsigned long n = 0x80640047UL;
    ext_write_port(e--, v++);
    if (address != 0x1ff || word != 41 || v != 42 || e != 0xfffe) return 1;
    if (ext_read_port(++e) != 41 || e != 0xffff) return 2;
    io_write_port(n++, v++);
    if (address != 0x640047 || word != 42 || v != 43 || n != 0x80640048UL) return 3;
    if (io_read_port(--n) != 42 || n != 0x80640047UL) return 4;
    return 0;
}
"#).unwrap();
    let built = common::process::required_output(
        Command::new("cc").args(["-std=c99", "-o", "ports", "ports.c"]).current_dir(dir.path()),
    );
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let run = common::process::required_output(&mut Command::new(dir.path().join("ports")));
    assert!(run.status.success(), "{}", run.status);
}

/// Two nops, then `*0x5000 = r6`. The program has a function at 0x20 as well.
#[test]
fn a_preserved_register_is_declared_once_and_never_bound_to_the_program() {
    let mut bytes = vec![0x00, 0xec, 0x2b, 0x00, 0xec, 0x2b, 0x00, 0x50, 0xa6, 0xe2, 0x60, 0xc3, 0x00, 0xd8, 0x2b, 0x00, 0xec, 0x2b];
    bytes.extend([0x00, 0xd8, 0x2b, 0x00, 0xec, 0x2b]);
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--entry", "0"];
    let (header, c) = export_image(&bytes, &raw);
    assert_eq!(header.matches("extern unsigned int entryR6(void);").count(), 1, "{header}");
    assert!(header.contains("0 is not a default") && !header.contains("#error \"entryR6"), "{header}");
    assert!(c.contains(" = entryR6();") && !c.contains("entryR6(void)"), "{c}");
    let (header, _) = export_image(&bytes, &[&raw[..], &["--define-function", "0x6-0x8=entryR6"]].concat());
    assert!(header.contains("#error \"entryR6 is "), "{header}");
}

#[test]
fn a_guard_read_is_reported_and_never_binds_to_a_program_function() {
    let bytes = [2, 0, 0x3e, 0, 0xd8, 0x2b, 0, 0xd8, 0x2b];
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0"];
    let (header, _) = export_image(&bytes, &[&raw[..], &["--entry", "0", "--define-function", "0x2-0x3=entryGuard0"]].concat());
    assert!(header.contains("#error \"entryGuard0 is "), "{header}");
    let file = common::scratch_file("carmel-guard-warning", "bin");
    std::fs::write(&file, bytes).unwrap();
    let (stdout, stderr, status) = common::run_kuna(&[
        &["decompile", file.to_str().unwrap(), "0x0", "--addr", "--json"][..], &raw,
    ].concat());
    std::fs::remove_file(file).unwrap();
    assert_eq!(status, 0, "{stderr}");
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let warnings = document["functions"][0]["warnings"].as_array().unwrap();
    assert!(warnings.iter().any(|w| w["kind"] == "entry-guard"), "{stdout}");
}
