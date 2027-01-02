//! `--option carmelc tasking`: saturating arithmetic as `ccarm`'s own functions.
use std::fmt::Write as _;
use std::process::Command;

use crate::common;

const NOP: u32 = 0x2bec00;
/// `return || nop`
const RETURN: [u32; 2] = [0x2bd800, NOP];
/// What is still in the pipeline at the entry, and the mode there.
const EMPTY: [&str; 18] = [
    "wbReadyN", "wbYoungN", "d2P0", "d2P1", "lateD1", "lateD2", "lateDA", "lateOF", "extYoungAt", "extMiddleAt",
    "extReadyAt", "lsaAge", "leaAge", "lcAge", "statusAge", "countAge", "startAge", "ofValid",
];

struct Case {
    name: &'static str,
    code: &'static [u32],
    /// The call in TASKING C.
    call: &'static str,
}

/// `a2 = gm; a1 = gn`, `a2l = gj; a2h = gk` and so on, then the operation, `lim`
/// and a store in `gl` or `gi`.
const CASES: [Case; 7] = [
    Case { name: "add", code: &[0xb8e009, 0xc36229, 0xb8e00b, 0xc36225, 0x930d22, 0x303f24, 0x8ae007, 0xc361e2], call: "_L_add_sat(gm,gn)" },
    Case { name: "sub", code: &[0xb8e009, 0xc36229, 0xb8e00b, 0xc36225, 0x870d14, 0x303f24, 0x8ae007, 0xc361e2], call: "_L_sub_sat(gm,gn)" },
    Case {
        name: "mac",
        code: &[0xb8e007, 0xc36229, 0xb8e004, 0xc36264, 0xb8e005, 0xc36244, 0xd8d592, 0x58d592, 0x303f24, NOP, 0x8ae007, 0xc361e2],
        call: "_L_mac_sat(*(volatile long *)&gl,gi,gj)",
    },
    Case { name: "wadd", code: &[0xb8e005, 0xc36248, 0xb8e006, 0xc36268, 0x9288b4, 0x3e1220, 0x303e24, NOP, 0x92e004, 0xc360e2], call: "_add_sat(gj,gk)" },
    Case { name: "wsub", code: &[0xb8e005, 0xc36264, 0xb8e006, 0xc36244, 0x828a62, 0x3e1220, 0x303e24, NOP, 0x92e004, 0xc360e2], call: "_sub_sat(gj,gk)" },
    Case {
        name: "mulr",
        code: &[0xb8e005, 0xc36268, 0xb8e006, 0xc36248, 0x4165a4, NOP, 0x8f4000, 0x911515, 0x930d24, 0x303e24, 0x92e004, 0xc360e2],
        call: "_mult_r(gj,gk)",
    },
    Case { name: "rnd", code: &[0xb8e009, 0xc36229, 0x8f8000, 0x811515, 0x303e24, NOP, 0x92e004, 0xc360e2], call: "_round(gm)" },
];

/// The header and the C of `code` at 0 in one dialect.
fn export(name: &str, code: &[u32], dialect: &str, mode: Option<&str>) -> (String, String) {
    export_as(name, "void", code, dialect, mode)
}

/// The same for a function with `parameters`.
fn export_as(name: &str, parameters: &str, code: &[u32], dialect: &str, mode: Option<&str>) -> (String, String) {
    export_with(name, parameters, "long gm", code, dialect, mode)
}

/// The same with the declaration of `gm`.
fn export_with(name: &str, parameters: &str, gm: &str, code: &[u32], dialect: &str, mode: Option<&str>) -> (String, String) {
    let words = code.iter().chain(&RETURN);
    let bytes: Vec<u8> = words.flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    let file = common::scratch_file("carmel-tasking", "bin");
    std::fs::write(&file, &bytes).unwrap();
    let out = tempfile::tempdir().unwrap();
    let function = format!("0x0-{:#x}={name}", code.len() + RETURN.len());
    let mut argv: Vec<String> = [
        "decompile-project", file.to_str().unwrap(), "-o", out.path().to_str().unwrap(), "--raw-image", "--target",
        "Carmel:LE:24:default", "--base", "0", "--entry", "0", "--define-function", &function, "--assert-strict",
        "--option", "carmelc", dialect,
    ].map(String::from).to_vec();
    let mut state = |directive: String| argv.extend(["--assert".to_string(), directive]);
    for (at, declaration) in [(0xe004, "int gi"), (0xe005, "int gj"), (0xe006, "int gk"), (0xe007, "long gl"), (0xe009, gm), (0xe00b, "long gn")] {
        state(format!("data [DATA,{at:#x}] {declaration}"));
    }
    state(format!("prototype {name} void {name}({parameters})"));
    for register in EMPTY {
        state(format!("entry-register {name} {register} 0"));
    }
    if let Some(mode) = mode {
        state(format!("entry-register {name} ecfg {mode}"));
    }
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let (stdout, stderr, status) = common::run_kuna(&argv);
    assert_eq!(status, 0, "{stderr}\n{stdout}");
    let image = file.file_name().unwrap().to_str().unwrap();
    let read = |ext: &str| std::fs::read_to_string(out.path().join(format!("{image}.{ext}"))).unwrap();
    let texts = (read("h"), read("c"));
    std::fs::remove_file(&file).unwrap();
    texts
}

/// The declarations and statements of `name`.
fn body<'c>(c: &'c str, name: &str) -> &'c str {
    let (_, rest) = c.split_once(&format!("void {name}(")).unwrap_or_else(|| panic!("no {name}: {c}"));
    rest.split_once("\n{\n").unwrap().1.split_once("\n}\n").unwrap().0
}

fn calls_builtin(c: &str) -> bool {
    ["_L_add_sat", "_L_sub_sat", "_L_mac_sat", "_add_sat", "_sub_sat", "_mult_r", "_round"].iter().any(|name| c.contains(&format!("{name}(")))
}

#[test]
fn a_limited_sum_is_one_call_in_tasking_c_only() {
    for Case { name, code, call } in CASES {
        let (header, c) = export(name, code, "tasking", Some("0"));
        let tasking = body(&c, name);
        assert!(tasking.contains(call), "{name}: {c}");
        for part in ["ADD5(", "SAR5(", "NEG5(", "EQ5(", "undefined5"] {
            assert!(!tasking.contains(part), "{name}: {part}: {c}");
        }
        // The compiler declares its own functions.
        assert!(!calls_builtin(&header), "{name}: {header}");
        let (_, c) = export(name, code, "portable", Some("0"));
        assert!(!calls_builtin(&c) && body(&c, name).contains("SAR5("), "{name}: {c}");
    }
}

/// A value between the operation and its limit that something else reads, an
/// accumulator whose upper byte counts, a third term, and an unknown mode.
#[test]
fn a_near_miss_keeps_what_the_call_would_lose() {
    // a2 = gm + gn; a1 = lim(a2); gl = a1; *0xe010 = the long in a2
    let live = [0xb8e009, 0xc36229, 0xb8e00b, 0xc36225, 0x930d22, 0x303f14, 0x89e007, 0xc361e2, 0x8ae010, 0xc361e2];
    let (_, c) = export("live", &live, "tasking", Some("0"));
    let c = body(&c, "live");
    assert!(c.contains("_L_add_sat(gm,gn)") && c.contains("ADD5(SEXT45(gm),SEXT45(gn))"), "{c}");
    assert!(!c.contains("SAR5(") && !c.contains("NEG5("), "{c}");

    // a2 += a1 with what the entry holds; a2 = gm + gn + gl.
    let whole = [0x930d22, 0x303f24, 0x8ae007, 0xc361e2];
    let three = [0xb8e009, 0xc36229, 0xb8e00b, 0xc36225, 0xb8e007, 0xc36221, 0x930d22, 0x130d20, 0x303f24, NOP, 0x8ae007, 0xc361e2];
    for (name, code) in [("whole", &whole[..]), ("three", &three[..])] {
        let (_, c) = export(name, code, "tasking", Some("0"));
        assert!(!calls_builtin(&c) && body(&c, name).contains("SAR5("), "{name}: {c}");
    }
    // gl = lim(gm + gn), then gm = lim(gl + gn): the second reads what the first stored.
    let two = [
        0xb8e009, 0xc36229, 0xb8e00b, 0xc36225, 0x930d22, 0x303f24, 0x8ae007, 0xc361e2, NOP, NOP, NOP, NOP,
        0xb8e007, 0xc36229, 0xb8e00b, 0xc36225, 0x930d22, 0x303f24, 0x8ae009, 0xc361e2,
    ];
    let (_, c) = export("two", &two, "tasking", Some("0"));
    let c = body(&c, "two");
    // A long read and two word writes overlap at each object. The volatile
    // casts preserve their widths; both halves must precede the next read.
    let mut rest = c;
    for access in [
        "_L_add_sat(*(volatile long *)&gm,gn)",
        "*(volatile unsigned int *)&gl =",
        "*(volatile unsigned int *)((char *)&gl + 1) =",
        "_L_add_sat(*(volatile long *)&gl,gn)",
        "*(volatile unsigned int *)&gm =",
        "*(volatile unsigned int *)((char *)&gm + 1) =",
    ] {
        rest = rest.split_once(access).unwrap_or_else(|| panic!("missing {access} in {c}")).1;
    }
    assert!(!c.contains("SAR5("), "{c}");

    // a2 = lim(gm + gn); gl = a2; gm = lim(a2 - gn): the difference reads all of a2.
    let accumulator = [
        0xb8e009, 0xc36229, 0xb8e00b, 0xc36225, 0x930d22, 0x303f24, 0x8ae007, 0xc361e2, 0x870d14, 0x303f24, 0x8ae009, 0xc361e2,
    ];
    let (header, c) = export("accumulator", &accumulator, "tasking", Some("0"));
    assert!(body(&c, "accumulator").contains("SEXT45(_L_add_sat(*(volatile long *)&gm,gn))"), "{c}");
    assert!(header.contains("static undefined5 SEXT45(long x)"), "{header}");

    // ALIM, bit 2, limits the sum before `lim` sees it, and bit 5 halves the store.
    // Without a word about the mode the contract says 0. A stated one is taken.
    let (_, assumed) = export("add", CASES[0].code, "tasking", None);
    assert!(assumed.contains("assumes ecfg = 0 at entry") && body(&assumed, "add").contains(CASES[0].call), "{assumed}");
    for mode in [Some("4"), Some("0x20")] {
        let (_, tasking) = export("add", CASES[0].code, "tasking", mode);
        let (_, portable) = export("add", CASES[0].code, "portable", mode);
        if mode != Some("0x20") {
            // The dialects declare their locals differently.
            let statements = |c| body(c, "add").split_once("\n  \n").unwrap().1;
            assert_eq!(statements(&tasking), statements(&portable), "{mode:?}");
        }
        if mode != Some("4") {
            let tasking = body(&tasking, "add");
            assert!(tasking.contains(" >> ") || tasking.contains("SAR5("), "{mode:?}: {tasking}");
        }
    }
}

/// An operand read through a pointer or in part of a global prints in the call,
/// after every statement before it. None of them may write where it was read.
#[test]
fn a_write_between_an_operand_and_the_call_keeps_the_limiter() {
    // gi = _add_sat(*p, *q)
    let read = [0xb1a480, 0x31a688, 0x9288b4, 0x3e1220, 0x303e24, NOP, 0x92e004, 0xc360e2];
    let (_, c) = export_as("read", "int *p, int *q", &read, "tasking", Some("0"));
    assert!(body(&c, "read").contains("gi = _add_sat(*p,*q);"), "{c}");

    // a2 = *p; a1 = gm; gn = a1; gl = lim(a2 + a1): p can point to gn.
    let global = [0x31d900, NOP, 0xb8e009, 0xc36225, 0x89e00b, 0xc361e2, 0x930d22, 0x303f24, 0x8ae007, 0xc361e2];
    // The same with *q = a1 for gn = a1.
    let pointer = [
        0x31d900, NOP, 0xb8e009, 0xc36225, 0xb1e842, NOP, NOP, NOP, 0xb8e009, 0xc36225, 0x930d22, 0x303f24, 0x8ae007, 0xc361e2,
    ];
    // a2 = gm; the low word of gm = gi; gl = lim(a2 + gn)
    let part = [
        0xb8e009, 0xc36229, 0xb8e004, 0xc36264, 0x99e009, 0xc360e2, 0xabec00, NOP, 0xb8e00b, 0xc36225, 0x930d22, 0x303f24,
        0x8ae007, 0xc361e2,
    ];
    for (name, parameters, code) in
        [("global", "long *p", &global[..]), ("pointer", "long *p, long *q", &pointer[..]), ("part", "void", &part[..])]
    {
        let (_, c) = export_as(name, parameters, code, "tasking", Some("0"));
        assert!(!calls_builtin(&c) && body(&c, name).contains("SAR5("), "{name}: {c}");
    }
}

/// The number and the order of volatile reads count. C does not order the arguments
/// of a call, and a call prints after other accesses.
#[test]
fn a_volatile_operand_is_not_read_in_a_call() {
    // gi = lim(*p + *q), and gl = lim(gm + gn)
    let read = [0xb1a480, 0x31a688, 0x9288b4, 0x3e1220, 0x303e24, NOP, 0x92e004, 0xc360e2];
    for parameters in ["volatile int *p, volatile int *q", "volatile int *p, int *q", "int *p, volatile int *q"] {
        let (_, c) = export_as("read", parameters, &read, "tasking", Some("0"));
        assert!(!calls_builtin(&c) && body(&c, "read").contains("SAR5("), "{parameters}: {c}");
    }
    let (_, c) = export_with("add", "void", "volatile long gm", CASES[0].code, "tasking", Some("0"));
    let text = body(&c, "add");
    assert!(!calls_builtin(&c) && text.contains("SAR5(") && text.matches("gm").count() == 1, "{c}");
}

/// `c` with the target's widths on the host.
fn sized(c: &str) -> String {
    let c = c.replace("unsigned long", "uint32_t").replace("unsigned int", "uint16_t").replace("unsigned char", "uint8_t")
        .replace("signed char", "int8_t").replace("_inline", "static");
    let mut out = String::new();
    let mut word = String::new();
    for ch in c.chars().chain([' ']) {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            word.push(ch);
            continue;
        }
        out.push_str(match word.as_str() { "int" => "int16_t", "long" => "int32_t", other => other });
        word.clear();
        out.push(ch);
    }
    out
}

/// Both dialects of the same words give the same DATA for the same inputs.
#[test]
fn both_dialects_compute_the_same_at_the_extremes() {
    if common::process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("skipping: no host C compiler");
        return;
    }
    // ccarm's expansions with the hardware ecfg at zero.
    let mut source = String::from(
        "#include <stdint.h>\n#include <stdio.h>\n#define _CCARM 1\n#define _at(address)\n\
         static int32_t lim(int64_t x) { return x > INT32_MAX ? INT32_MAX : x < INT32_MIN ? INT32_MIN : (int32_t)x; }\n\
         static int32_t _L_add_sat(int32_t a, int32_t b) { return lim((int64_t)a + b); }\n\
         static int32_t _L_sub_sat(int32_t a, int32_t b) { return lim((int64_t)a - b); }\n\
         static int32_t _L_mac_sat(int32_t s, int16_t a, int16_t b) { return lim(s + 2 * ((int64_t)a * b)); }\n\
         static int16_t _add_sat(int16_t a, int16_t b) { return lim(((int64_t)a + b) * 65536) >> 16; }\n\
         static int16_t _sub_sat(int16_t a, int16_t b) { return lim(((int64_t)a - b) * 65536) >> 16; }\n\
         static int16_t _mult_r(int16_t a, int16_t b) { return lim(2 * ((int64_t)a * b + 0x4000)) >> 16; }\n\
         static int16_t _round(int32_t a) { return lim((int64_t)a + 0x8000) >> 16; }\n\
         int16_t gi, gj, gk; int32_t gl, gm, gn;\n",
    );
    let mut checks = String::new();
    let mut types = String::new();
    let mut helpers = std::collections::BTreeSet::new();
    let mut bodies = String::new();
    for Case { name, code, .. } in CASES {
        for dialect in ["portable", "tasking"] {
            let (header, c) = export(name, code, dialect, Some("0"));
            if dialect == "portable" {
                let (_, prelude) = header.split_once("#ifdef _CCARM\n").unwrap();
                types = prelude.split_once("#else").unwrap().0.to_string();
                let (_, block) = header.split_once("/* the p-code helpers the code calls */\n#ifdef _CCARM\n").unwrap();
                let (block, _) = block.split_once("#endif").unwrap();
                helpers.extend(block.split_inclusive("\n}\n").map(String::from));
            }
            writeln!(bodies, "static void {name}_{dialect}(void)\n{{\n{}\n}}", body(&c, name)).unwrap();
        }
        writeln!(checks, "    CHECK({name});").unwrap();
    }
    source.push_str(&sized(&types));
    for text in &helpers {
        source.push_str(&sized(text));
    }
    source.push_str(&sized(&bodies));
    write!(
        source,
        "static const int32_t edges[] = {{ 0, 1, -1, 0x3fff, 0x4000, 0x7fff, 0x8000, -0x8000, -0x8001, 0x7fff7fff, 0x7fff8000,\n  \
         0x7fffffff, -0x7fffffff - 1, -0x7fffffff, 0x12345678, -0x5a5a5a5b }};\n\
         #define SET() (gi = gj = x, gk = y, gl = z, gm = x, gn = y)\n\
         #define CHECK(f) do {{ SET(); f##_portable(); int32_t l = gl; int16_t i = gi; SET(); f##_tasking(); \\\n  \
         if (l != gl || i != gi) {{ bad++; printf(#f \" %x %x %x: %x %x, not %x %x\\n\", x, y, z, gl, gi, l, i); }} }} while (0)\n\
         int main(void) {{\n  int bad = 0, n = sizeof edges / sizeof *edges;\n  for (int k = 0; k < n * n * n; k++) {{\n    \
         int32_t x = edges[k % n], y = edges[k / n % n], z = edges[k / n / n];\n{checks}  }}\n  return bad != 0;\n}}\n"
    ).unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("both.c"), &source).unwrap();
    let built = common::process::required_output(
        Command::new("cc").args(["-std=gnu99", "-w", "-o", "both", "both.c"]).current_dir(dir.path()),
    );
    assert!(built.status.success(), "{}\n{source}", String::from_utf8_lossy(&built.stderr));
    let run = common::process::required_output(&mut Command::new(dir.path().join("both")));
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));
}

/// `compiled-entry.assert` leaves nothing of the caller to land. It states no mode.
#[test]
fn a_function_entered_as_compiled_code_has_no_entry_state() {
    const N: u32 = 0x2bec00;
    // a2 = gm; a1 = gn; a2 += a1; *(long*)0xe007 = a2; return
    let code = [0xb8e009, 0xc36229, 0xb8e00b, 0xc36225, 0x930d22, N, 0x8ae007, 0xc361e2, 0x2bd800, N];
    let bytes: Vec<u8> = code.iter().flat_map(|w: &u32| w.to_le_bytes()[..3].to_vec()).collect();
    let facts = format!("@{}", common::repo_root().join("specs/Ghidra/Processors/Carmel/compiled-entry.assert").display());
    let file = common::scratch_file("carmel-compiled-entry", "bin");
    std::fs::write(&file, &bytes).unwrap();
    for dialect in ["portable", "tasking"] {
        let run = |more: &[&str]| {
            let mut argv = vec![
                "decompile-all", file.to_str().unwrap(), "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0",
                "--entry", "0", "--define-function", "0x0-0xa=f", "--option", "carmelc", dialect, "--assert-strict",
            ];
            argv.extend(more);
            let (c, stderr, status) = common::run_kuna(&argv);
            assert_eq!(status, 0, "{stderr}");
            c
        };
        assert!(dialect == "tasking" || run(&[]).contains("pending"));
        let c = run(&["--assert", &facts]);
        let (stated, code) = c.split_once("*/").unwrap();
        assert!(stated.contains("at the entry of every function: wbReadyN = 0") && !stated.contains("cfg"), "{c}");
        assert!(!code.contains("pending"), "{dialect}: {c}");
        let c = run(&["--assert", &facts, "--assert", "entry-register f lateD1 0x10001"]);
        assert!(c.contains("over the above, lateD1 = 0x10001 at the entry of f"), "{c}");
    }
    std::fs::remove_file(&file).unwrap();
}

/// A conditional store on its way at the return lands with two tests: is there one, and is there a
/// second one. With a declared global in the condition the second test stayed, and wrote to address 0.
#[test]
fn a_store_that_may_be_on_its_way_lands_once() {
    // a2l = 5; a2h = 9; rep(3) block { swap the globals } rep(4) block { a0l = first_word; a0h = *b; a2h = *b }
    // if (a0l <= 1) first_word = a0l; return { *a = a0l, three times; a2l = *b++; a0l += a2h }
    let code = "b1840a 319412 2a0330 2bec00 b8e810 c36268 b8e811 c36260 2bec00 2bec00 9ae811 c360e2 98e810 c360e2 2bec00 2bec00 \
        2a0430 2bec00 b8e810 c36240 2bec00 2bec00 31a608 2bec00 2bec00 2bec00 31a688 2bec00 2bec00 2bec00 8f0001 c24242 \
        281810 2bec00 90e810 c360e2 2bd80a 2bec00 315000 2bec00 315000 2bec00 315000 2bec00 31a4a8 2bec00 120214 2bec00";
    let bytes: Vec<u8> = code.split_whitespace().flat_map(|w| u32::from_str_radix(w, 16).unwrap().to_le_bytes()[..3].to_vec()).collect();
    let file = common::scratch_file("carmel-lands-once", "bin");
    std::fs::write(&file, &bytes).unwrap();
    let (c, stderr, status) = common::run_kuna(&[
        "decompile-all", file.to_str().unwrap(), "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0",
        "--entry", "0", "--define-function", "0x0-0x30=f", "--option", "carmelc", "tasking", "--assert-strict",
        "--assert", "prototype f int f(int *a, int *b, int c, int d)",
        "--assert", "data [DATA,0xe810] int first_word", "--assert", "data [DATA,0xe811] int second_word",
    ]);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(status, 0, "{stderr}");
    assert!(c.contains(" <= 1)\n    first_word = ") && !c.contains("dat_0") && c.matches("if (").count() == 2, "{c}");
}

/// The bound of a size that is stored in a union stays a number, also where the union covers the
/// address of that value.
#[test]
fn the_bound_of_a_size_is_no_address() {
    // if (a1l >= 0xff) a1l = 0xff; *0x40 = a1l; return
    let code: [u32; 10] = [0x8f00ff, 0xc24646, 0x282610, 0x2bec00, 0x8000ff, 0xc64244, 0x910040, 0xc360e2, 0x2bd800, 0x2bec00];
    let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    let file = common::scratch_file("carmel-bound", "bin");
    std::fs::write(&file, &bytes).unwrap();
    let (c, stderr, status) = common::run_kuna(&[
        "decompile-all", file.to_str().unwrap(), "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0",
        "--entry", "0", "--define-function", "0x0-0xa=f", "--option", "carmelc", "tasking", "--assert-strict",
        "--assert", "typedef union u { char *name; int errno; int words[0x100]; } u", "--assert", "data [DATA,0x40] u object",
    ]);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(status, 0, "{stderr}");
    assert!(c.contains("if (0xff <= a1)\n    a1 = 0xff;") && !c.contains("&object"), "{c}");
}

#[test]
fn a_typed_cursor_can_start_at_the_incoming_stack_pointer() {
    // link(r7,-7); r3 = r7; r6 = r7+1; while (r3 != r7-4) *--r6 = *--r3;
    // load the last pair; leave(r7); return.
    let code: [u32; 24] = [
        0xbffff9, 0xc6029f, 0xabec00, 0x2bec00, 0xac38ce, 0x2c39ae, 0x2b0030, 0x2bec00,
        0xaca266, 0x31a686, 0x3150d4, 0x2bec00, 0x80fffc, 0xc04e94, 0xb1a28a, 0x20b874,
        0x281fe0, 0x2bec00, 0xa700ff, 0xc36221, 0x2c580e, 0x2bec00, 0x2bd800, 0x2bec00,
    ];
    let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes().into_iter().take(3)).collect();
    let file = common::scratch_file("carmel-entry-cursor", "bin");
    std::fs::write(&file, bytes).unwrap();
    let (c, stderr, status) = common::run_kuna(&[
        "decompile-all", file.to_str().unwrap(), "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x40",
        "--entry", "0x40", "--define-function", "0x40-0x58=f", "--option", "carmelc", "tasking",
    ]);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(c.matches("entryStackPointer()").count(), 1, "{c}");
    assert!(c.contains("*)entryStack;") && !c.contains("Register0074"), "{c}");
}

/// Registers saved in the first pass of a loop go through pointers that start at the entry stack
/// pointer. No local is there, and C has no name for the storage.
#[test]
fn a_pointer_that_starts_at_the_entry_stack_pointer_asks_the_environment() {
    // push(gb3) || rep(3) block {1}; push(a3); a2l = *r0++; a0l += a2l; } pop(a3); pop(gb3); return
    let code: [u32; 12] = [
        0x302756, 0x2a0319, 0x303786, 0x2bec00, 0x31a4a0, 0x2bec00, 0x120204, 0x2bec00, 0xb03386, 0x302656, 0x2bd800, 0x2bec00,
    ];
    let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    let file = common::scratch_file("carmel-entry-stack", "bin");
    std::fs::write(&file, &bytes).unwrap();
    let (c, stderr, status) = common::run_kuna(&[
        "decompile-all", file.to_str().unwrap(), "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0",
        "--entry", "0", "--define-function", "0x0-0xc=f", "--option", "carmelc", "tasking",
    ]);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(status, 0, "{stderr}");
    assert!(c.contains("void *entryStack = entryStackPointer();") && !c.contains("Stack0000"), "{c}");
}
