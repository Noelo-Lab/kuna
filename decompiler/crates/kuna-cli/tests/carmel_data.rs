//! DATA definitions in a project export, from a hand-written located image.
use std::path::Path;

use crate::common;

const DATA: u16 = 0x102;
const CODE: u16 = 0x181;

fn number(value: u32) -> Vec<u8> {
    [&[0x84][..], &value.to_be_bytes()].concat()
}

fn text(name: &str) -> Vec<u8> {
    [&[name.len() as u8][..], name.as_bytes()].concat()
}

fn block(kind: u8, name: &str, body: &[Vec<u8>]) -> Vec<u8> {
    let body = [text(name), body.concat()].concat();
    [&[0xf8, kind][..], &number(body.len() as u32 + 8), &body, &[0xf9]].concat()
}

/// Type 0x100 + `index`.
fn ty(index: u8, name: &str, body: &[u8]) -> Vec<u8> {
    [&[0xf0, 0x20][..], &text(name), &[0xf2, 0x82, 1, index, 0xce, 0x20], body].concat()
}

fn symbol(name: &str, ty: u16, kind: u8, class: u16, word: u32) -> Vec<u8> {
    let (ty, class) = (ty.to_be_bytes(), class.to_be_bytes());
    let head = [&[0xf0, 0x40][..], &text(name), &[0xf1, 0xce, 0x40, 0x82], &ty, &[kind, 0x82], &class].concat();
    [&head[..], &[0xe2, 0xce, 0x40], &number(word)].concat()
}

fn global(name: &str, ty: u16, word: u32) -> Vec<u8> {
    symbol(name, ty, 8, DATA, word)
}

/// Load words at `word` of section `section`, each `width` bytes.
fn load(section: u8, word: u32, width: usize, words: &[u32]) -> Vec<u8> {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()[4 - width..].to_vec()).collect();
    [&[0xe5, section, 0xe2, 0xd0, section][..], &number(word), &[0xed, bytes.len() as u8], &bytes].concat()
}

/// `_main` at CODE 0x40, the startup table at 0x60 and the copy at 0x80.
fn image(table: &[u32]) -> Vec<u8> {
    image_with_code(table, &[0xb18054, 0x2bd800]) // a0l = 42; return
}

pub(crate) fn image_with_code(table: &[u32], code: &[u32]) -> Vec<u8> {
    located(table, code, "_main", 0x40, &[])
}

fn located(table: &[u32], code: &[u32], public: &str, address: u8, functions: &[Vec<u8>]) -> Vec<u8> {
    let copy: [u16; 33] = [
        0xfff9, 0x7960, 0xfffe, // count, total
        1, 2, 0, 0, // table
        0x68, 0x3f, 0x3f, 0x22, 0, 0, // text
        0, 0x3fc0, 0, 0, 0, 0x7ff8, // ratio, huge
        7, 0x39, 0x40, 0, 0x126, 5, // nodes[0]
        8, 0x35, 0x99, 0, 0, 3, // nodes[1]
        0x0d, 0, // either
    ];
    let bytes: Vec<u8> = copy.iter().flat_map(|w| w.to_le_bytes()).collect();
    let copy: Vec<u32> = bytes.chunks_exact(3).map(|b| u32::from_le_bytes([b[0], b[1], b[2], 0])).collect();
    let types = [
        ty(1, "", b"Z\x10\x03"),
        ty(2, "", b"Z\x02\x05"),
        ty(3, "", b"n\x03\x82\x01\x05\x82\x01\x02"),
        ty(4, "", b"P\x82\x01\x03"),
        // struct node { shade color; struct node *next; void (*run)(void); int low:3, :2, high:4, tail; }
        ty(5, "node", b"S\x06\x02id\x82\x01\x09\x00\x04next\x82\x01\x04\x01\x03run\x82\x01\x08\x02\
                        \x03low\x82\x01\x0a\x40\x04high\x82\x01\x0b\x45\x04tail\x10\x05"),
        ty(6, "", b"x\x00\x00\x00\x01\x00\x00"),
        ty(7, "", b"n\x03\x82\x01\x06\x82\x01\x81"),
        ty(8, "", b"P\x82\x01\x07"),
        ty(9, "shade", b"N\x04GREY\x07\x04DARK\x09"),
        ty(10, "", b"g\x01\x03"),
        ty(11, "", b"g\x00\x04"),
        ty(12, "", b"Z\x82\x01\x05\x01"),
        ty(13, "either", b"U\x02\x01c\x02\x00\x01l\x06\x00"),
        ty(14, "", b"Z\x82\x01\x0d\x01"),
        ty(15, "", b"n\x03\x10\x82\x01\x02"),
        ty(16, "", b"P\x82\x01\x0f"),
        ty(17, "tagged", b"S\x04\x03tag\x82\x01\x12\x00\x04more\x82\x01\x0d\x02"),
        ty(18, "", b"Z\x02\x01"),
        ty(19, "", b"x\0\0\0\x10\x03\x10\x06\x82\x01\x10\0"),
        ty(20, "", b"x\0\0\0\x10\0\0"),
        ty(21, "", b"x\0\0\0\x10\x01\x10\0"),
        ty(22, "", b"Z\x10\x00"),
        ty(23, "single", b"U\x01\x01i\x10\x00\x01c\x02\x00"),
        ty(24, "boxed", b"S\x01\x01i\x10\x00"),
    ];
    let debug = [
        block(1, "m", &types),
        block(3, "m", &[
            global("count", 0x10, 0x20), global("total", 0x06, 0x21), global("table", 0x101, 0x23),
            global("text", 0x102, 0x27), global("ratio", 0x0a, 0x2d), global("bad", 0x0a, 0x31),
            global("nodes", 0x10c, 0x33), global("one", 0x10d, 0x3f),
            global("cleared", 0x101, 0x41), global("missing", 0x10, 0x45), global("half", 0x06, 0x46),
            symbol("near", 0x110, 3, 0x105, 0x48), global("other", 0x10d, 0x49),
            global("whole", 0x06, 0x4b), global("inner", 0x10, 0x4c),
            global("mark", 0x111, 0x50), functions.concat(),
        ]),
        block(10, "__lc_", &[vec![0, 0], symbol("__lc_cp", 0, 0x13, CODE, 0x60)]),
    ].concat();
    let section = |n: u8, name: &str, mode: u8, words: u32| {
        [&[0xe6, n, 0xc1, 0xd3][..], &text(name), &[mode, 0xe2, 0xcc, n, 0, 0xe2, 0xd3, n], &number(words)].concat()
    };
    let parts = [
        b"\xf0\x20\x00\xf1\xce\x20\x00\x26\x01".to_vec(),
        Vec::new(),
        [section(1, "CODE", 3, 0x100), section(2, "DATA", 2, 0x100)].concat(),
        [&[0xe8, 0x20][..], &text(public), b"\xf1\xc9\x20\x00\x08\x82\x01\x81\xe2\xc9\x20", &[address],
            &[0xe8, 0x21], &text("_port"), b"\xf1\xc9\x21\x00\x08\x82\x01\x02\xe2\xc9\x21\x61"].concat(),
        debug,
        [
            load(1, 0x40, 3, code), load(1, 0x60, 3, table), load(1, 0x80, 3, &copy),
            // half, near, other and one word nothing declares
            load(2, 0x46, 2, &[0x1234]), load(2, 0x48, 2, &[0x25, 1, 2]), load(2, 0x60, 2, &[0xbeef]),
            load(2, 0x50, 2, &[0x61, 0, 5, 0]),
        ].concat(),
        b"\xe2\xc7\xbe\x40\xbf".to_vec(),
        b"\xe1".to_vec(),
    ];
    let mut out = b"\xe0\x06carmel\x05a.abs\xec\x18\x01\xcc".to_vec();
    let mut offset = out.len() + 8 * parts.len();
    for (n, part) in parts.iter().enumerate() {
        out.extend([0xe2, 0xd7, n as u8]);
        out.extend(number(if part.is_empty() { 0 } else { offset as u32 }));
        offset += part.len();
    }
    out.extend(parts.concat());
    out
}

fn export(image: &Path, options: &[&str]) -> (tempfile::TempDir, String) {
    let out = tempfile::tempdir().unwrap();
    let mut argv = vec!["decompile-project", image.to_str().unwrap(), "-o", out.path().to_str().unwrap()];
    argv.extend(options);
    let (stdout, stderr, status) = common::run_kuna(&argv);
    assert_eq!(status, 0, "{argv:?}\n{stderr}\n{stdout}");
    (out, stderr)
}

pub(crate) const TABLE: [u32; 9] = [0x020001, 0x20, 0x80, 33, 0x020002, 0x41, 0, 4, 0];

/// `mark` has no string literal: the compiler misreads a union after one.
const DEFINITIONS: &str = r#"/* DATA objects at their word addresses */
extern int table[4];
extern node nodes[2];
int count _at(0x20) = -7;
long total _at(0x21) = -100000;
int table[4] _at(0x23) = {1, 2};
char text[6] _at(0x27) = "h?\?\"";
float ratio _at(0x2d) = 1.5;
float bad _at(0x31); /* initial value is not a floating-point constant: 0x0000 0x7ff8 */
node nodes[2] _at(0x33) = {{GREY, &nodes[1], (code *)_main, -2, 9, 5}, {(shade)8, (node *)0x35, (code *)0x99, 0, 0, 3}};
either one _at(0x3f) = {13};
int cleared[4] _at(0x41) = {0};
int missing _at(0x45); /* initial value is not in the image */
long half _at(0x46); /* initial value is known only in part: 0x1234 ? */
int *near _at(0x48) = &table[2]; /* declared _asp */
either other _at(0x49); /* initial value is not that of the first member of a union: 0x0001 0x0002 */
tagged mark _at(0x50) = {{97}, {5}};
unsigned int data_words_2f[2] _at(0x2f) = {0x0};
unsigned int data_words_60[1] _at(0x60) = {0xbeef};
"#;

fn function(name: &str, index: u8, start: u8, last: u8) -> Vec<u8> {
    let mut b = block(4, name, &[vec![0, 0x82, 1, index, start]]);
    b[6] += 1; // the end record also states the last CODE word
    b.push(last);
    b
}

#[test]
fn a_debug_callee_without_arguments_does_not_take_a_live_half() {
    // a2l = *0x20; call 0x46; return || nop; return || nop.
    let code = [0xb80020, 0xc36248, 0x800004, 0xcf8200, 0x2bd800, 0x2bec00, 0x2bd800, 0x2bec00];
    let functions = [function("sender", 6, 0x40, 0x45), function("sink", 6, 0x46, 0x47)];
    let file = common::scratch_file("carmel-debug-call", "abs");
    std::fs::write(&file, located(&TABLE, &code, "_sink", 0x46, &functions)).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    for options in [&[][..], &["--stream"], &["--jobs", "2"], &["--functions", "_sink"]] {
        let (out, _) = export(&file, options);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
        assert!(c.contains("void sink(void)") && h.contains("void sink(void);"), "{options:?}: {c}\n{h}");
        if !options.contains(&"--functions") {
            assert!(c.contains("void sender(void)") && c.contains("sink();"), "{options:?}: {c}");
        }
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn custom_registers_override_the_standard_locations_of_a_debug_signature() {
    const N: u32 = 0x2bec00;
    // The caller sets a2l = 23 and a0l = 7, calls mix and returns a1l.
    // The callee copies a2l to a1l. Neither is the default slot for an int.
    let code = [0x31842e, N, 0x31800e, N, 0x800006, 0xcf8200, 0x31aa02, N,
        0x2bd800, N, 0x31aa24, N, 0x2bd800, N];
    let functions = [function("sender", 20, 0x40, 0x49), function("mix", 21, 0x4a, 0x4d)];
    let file = common::scratch_file("carmel-debug-storage", "abs");
    std::fs::write(&file, located(&TABLE, &code, "_mix", 0x4a, &functions)).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let (out, _) = export(&file, &["--assert", "param mix::0 %a2l int value", "--assert", "return mix::%a1l int"]);
    let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
    assert!(c.contains("mix(23)") || c.contains("mix(0x17)"), "{c}");
    assert!(c.contains("return value;"), "{c}");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_typed_call_uses_the_long_and_pointer_banks_in_declaration_order() {
    const N: u32 = 0x2bec00;
    // r0 = &count; a1 = total; a0l = count; call blend; return its a0l.
    let code = [N, N, N, N, 0xb10040, N, 0xb80021, 0xc36225, 0xb80020, 0xc36240,
        0x800004, 0xcf8200, 0x2bd800, N, 0x2bd800, N];
    let functions = [function("sender", 20, 0x40, 0x4d), function("blend", 19, 0x4e, 0x4f)];
    let file = common::scratch_file("carmel-debug-mixed", "abs");
    std::fs::write(&file, located(&TABLE, &code, "blend", 0x4e, &functions)).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    for options in [&[][..], &["--stream"]] {
        let (out, _) = export(&file, options);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        assert!(c.contains("int blend(int ") && c.contains(",long ") && c.contains(",int *"), "{c}");
        assert!(c.contains("blend(count,total,&count)") && c.contains("int sender(void)"), "{c}");
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_callee_can_share_its_public_label_with_a_pipeline_register() {
    const N: u32 = 0x2bec00;
    let code = [
        N, N, N, N, 0x2b2042, N, 0xb10046, 0x2b0018, 0xb18054, 0x2bd800,
        0xb1801a, 0x2bd800, 0x31027c, 0x2bd800,
    ];
    let file = common::scratch_file("carmel-callee", "abs");
    std::fs::write(&file, located(&TABLE, &code, "pendingReadyA", 0x4c, &[])).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    for options in [&[][..], &["--stream"], &["--functions", "pendingReadyA"]] {
        let (out, _) = export(&file, options);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
        let selected = options.contains(&"--functions");
        assert_eq!(c.matches("pendingReadyA_4c(").count(), if selected { 1 } else { 2 }, "{c}");
        assert!(h.contains("pendingReadyA_4c(") && !h.contains("pendingReadyA("), "{h}");
        assert_eq!(h.matches("extern int *pendingReadyA;").count(), 1, "{h}");
        assert_eq!(c.lines().filter(|line| *line == "int *pendingReadyA;").count(), 1, "{c}");
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_critical_section_compiles_to_the_instructions_that_bound_it() {
    const N: u32 = 0x2bec00;
    // disi || a1l = *r0; *r0 = a0l; eni || a0l = a1l; disi; eni; return
    let code = [
        N, N, N, N, 0x2b2042, N, N, N, 0x2bd800, N, N, N,
        0x2be802, 0x31a440, 0x315000, N, 0x2be800, 0x31aa02, 0x2be802, N, 0x2be800, N, 0x2bd800, N,
    ];
    let file = common::scratch_file("carmel-mask", "abs");
    std::fs::write(&file, located(&TABLE, &code, "guarded", 0x4c, &[])).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    for options in [&[][..], &["--stream"], &["--functions", "guarded"]] {
        let (out, _) = export(&file, options);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
        // The load of its own issue and the store before eni stay inside, and
        // the mask is open for a moment between the two sections.
        let mut rest = c.as_str();
        for text in [
            "#pragma optimize RH\n", "guarded(", "  _disable();\n", " = *", "  *a0 = ", "  _enable();\n",
            "  _disable();\n", "  _enable();\n", "  return v", "}\n#pragma endoptimize\n",
        ] {
            let at = rest.find(text).unwrap_or_else(|| panic!("{options:?}, {text:?}: {c}"));
            rest = &rest[at + text.len()..];
        }
        // The caller keeps the options that the compiler was started with.
        assert_eq!((c.matches("#pragma optimize").count(), c.matches("#pragma endoptimize").count()), (1, 1), "{c}");
        assert!(c.contains("  interruptMask = 1;\n") && c.contains("  interruptMask = 0;\n"), "{c}");
        assert_eq!(h.matches("extern volatile unsigned int interruptMask;").count(), 1, "{h}");
        assert_eq!(c.lines().filter(|line| *line == "volatile unsigned int interruptMask;").count(), 1, "{c}");
    }
    std::fs::remove_file(file).unwrap();
}

/// The names a header's register block declares.
fn declared_registers(h: &str) -> Vec<String> {
    let (_, block) = h.split_once("/* the registers the code names as variables */\n").unwrap();
    block.lines().take_while(|line| line.starts_with("extern "))
        .map(|line| line["extern ".len()..].to_string()).collect()
}

#[test]
fn a_callee_reads_the_control_registers_its_caller_set() {
    const N: u32 = 0x2bec00;
    // rm0 = 7; rm2 = 5; rf0 = 9; ecfg = 4; call 0x54; rm2 = ecfg = 0; return.
    // a3l = *r1++; *r1++ = r1; a0l = inc(a0l); return. The first step can
    // wrap at the window that rm0 gives before the store uses it, and ecfg
    // makes the increment stop at 0x7fff.
    let code = [
        N, N, N, N, 0x800007, 0xc642c8, 0x800005, 0xc642cc, 0x800009, 0xc642e0,
        0x800004, 0xc64300, 0x800008, 0xcf8200, 0x800000, 0xc642cc, 0x800000, 0xc64300, 0x2bd800, N,
        0x910000, 0xc3624c, 0x314442, N, 0xa1ac20, 0x2bd800,
    ];
    let file = common::scratch_file("carmel-control", "abs");
    std::fs::write(&file, image_with_code(&TABLE, &code)).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    for options in [&[][..], &["--stream"], &["--jobs", "2"], &["--addr", "0x40"], &["--layout", "per-function"]] {
        let (out, _) = export(&file, options);
        let mut c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        if options.contains(&"per-function") {
            for path in ["funcs/0x0/0x40.c", "funcs/0x0/0x54.c"] {
                c.push_str(&std::fs::read_to_string(out.path().join(path)).unwrap());
            }
        }
        let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
        let body = |at: &str| {
            let (_, rest) = c.split_once(&format!(" @ {at}\n")).unwrap_or_else(|| panic!("{options:?}: {c}"));
            rest.split_once("\n}\n").unwrap().0
        };
        let (before, after) = body("0x40").split_once("sub_54(").unwrap_or_else(|| panic!("{options:?}: {c}"));
        for setting in ["rm0 = 7;", "rm2 = 5;", "rf0 = 9;", "ecfg = 4;"] {
            assert!(before.contains(setting), "{options:?}: {c}");
        }
        assert!(after.contains("rm2 = 0;") && after.contains("ecfg = 0;"), "{options:?}: {c}");
        if !options.contains(&"--addr") {
            let callee = body("0x54");
            assert!(callee.contains("rm0") && callee.contains("ecfg & 4"), "{options:?}: {c}");
            assert!(!callee.contains("rm0 = ") && !callee.contains("ecfg = "), "{options:?}: {c}");
        }
        let declared = declared_registers(&h);
        for register in ["unsigned int rm0;", "unsigned int rm2;", "unsigned int rf0;", "unsigned int ecfg;"] {
            assert!(declared.iter().any(|d| d == register), "{options:?}: {h}");
        }
        for register in declared {
            assert_eq!(c.lines().filter(|line| *line == register).count(), 1, "{options:?}: {register}\n{c}");
        }
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_block_keeps_its_word_addresses_and_condition_mode() {
    // Push a condition and pop it into ccfg1. A three-pass block then
    // starts at 0x4c and ends at 0x50, counting CODE words, not bytes.
    const N: u32 = 0x2bec00;
    let code = [
        0x8ff888, 0xcb0006, N, N, 0x302644, N, 0xb18050, 0x318204,
        0x2a0321, N, N, N, N, N, N, N, 0x21ac20, N, 0x2bd800, N,
    ];
    let file = common::scratch_file("carmel-loop-control", "abs");
    std::fs::write(&file, image_with_code(&TABLE, &code)).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let (out, _) = export(&file, &[]);
    let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
    let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
    for (register, values) in [("lsa", ["0x4c", "76"]), ("lea", ["0x50", "80"])] {
        assert!(h.contains(&format!("extern unsigned long {register};")), "{h}");
        assert!(values.iter().any(|v| c.contains(&format!("{register} = {v};"))), "{c}");
    }
    assert!(c.contains("ccfg1 and ccfg2 are 0x1000"), "{c}");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn an_interrupt_mask_opens_only_on_the_way_that_opened_it() {
    const N: u32 = 0x2bec00;
    let store = " = a1";
    let cases = [
        // disi; if (neq1) goto L {0}; *r0 = a0l; eni; L: a0l = a1l; nop; return
        (
            vec![0x2be802, N, 0x281e18, N, 0x315000, N, 0x2be800, N, 0x31aa02, N, N, N, 0x2bd800, N],
            vec!["  _disable();\n", store, "  interruptMask = 0;\n", ")\n    _enable();\n"],
        ),
        // disi; if (neq1) goto L {0}; *r0 = a0l; goto L {2}; nop; eni; L: nop; return
        (
            vec![0x2be802, N, 0x281e28, N, 0x315000, N, 0x2b0034, N, N, N, 0x2be800, N, N, N, 0x2bd800, N],
            vec!["  _disable();\n", store, "  interruptMask = 0;\n", ")\n    _enable();\n"],
        ),
        // disi; *r0 = a0l || eni; disi; nop; eni; return: the store stands before the window.
        (
            vec![0x2be802, N, 0x315000, 0x2be800, 0x2be802, N, N, N, 0x2be800, N, 0x2bd800, N],
            vec!["\n  _disable();\n", "  *a0 = a1", "\n  _enable();\n", "  _disable();\n", "\n  _enable();\n"],
        ),
    ];
    for (code, order) in cases {
        let file = common::scratch_file("carmel-mask-path", "abs");
        let caller = [N, N, N, N, 0x2b2042, N, N, N, 0x2bd800, N, N, N];
        std::fs::write(&file, located(&TABLE, &[&caller[..], &code].concat(), "guarded", 0x4c, &[])).unwrap();
        let name = file.file_name().unwrap().to_str().unwrap();
        let (out, _) = export(&file, &["--functions", "guarded"]);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        let mut rest = c.as_str();
        for text in &order {
            let at = rest.find(text).unwrap_or_else(|| panic!("{text:?} in {order:?}: {c}"));
            rest = &rest[at + text.len()..];
        }
        let enables = order.iter().filter(|text| text.contains("_enable")).count();
        assert_eq!(c.matches("_enable();").count(), enables, "{c}");
        std::fs::remove_file(file).unwrap();
    }
}

#[test]
fn a_project_defines_its_data_in_every_layout() {
    let file = common::scratch_file("carmel-data", "abs");
    std::fs::write(&file, image(&TABLE)).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let mut found = Vec::new();
    for options in [
        &[][..], &["--stream"], &["--progress"], &["--jobs", "2"], &["--jobs", "2", "--stream"],
        &["--layout", "per-function"], &["--layout", "per-function", "--stream"],
    ] {
        let (out, _) = export(&file, options);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        let start = c.find("/* DATA objects").unwrap_or_else(|| panic!("{options:?}: {c}"));
        let code = c[..start].contains("return 0x2a;");
        assert_eq!(code, !options.contains(&"per-function"), "{options:?}: {c}");
        let readme = std::fs::read_to_string(out.path().join("README.md")).unwrap();
        assert!(readme.contains("DATA definitions"), "{options:?}: {readme}");
        assert_eq!(readme.contains("written separately"), !code, "{options:?}: {readme}");
        found.push(c[start..].to_string());
        // Every recorded function is still where the index says.
        for row in std::fs::read_to_string(out.path().join("index.jsonl")).unwrap_or_default().lines() {
            let row: serde_json::Value = serde_json::from_str(row).unwrap();
            if let (Some(at), Some(len)) = (row["c_offset"].as_u64(), row["c_len"].as_u64()) {
                assert!(c[at as usize..][..len as usize].starts_with("// Function: "), "{options:?}: {row}");
            }
        }
    }
    for text in found {
        assert_eq!(text, DEFINITIONS);
    }
    std::fs::remove_file(file).unwrap();
}

/// Stores at words 0xc, 0xe and 0xf of one record: members at those words, with
/// the one between them declared.
#[test]
fn a_synthesized_record_keeps_the_word_between_two_members() {
    const N: u32 = 0x2bec00;
    // *(r0+0xc) = a0l; *(r0+0xe) = a1l; *(r0+0xf) = a0l; return
    let code = [
        N, N, N, N, N, N, N, N, 0x90000c, 0xc36082, 0x91000e, 0xc36082, 0x90000f, 0xc36082,
        N, N, N, N, N, N, 0x2bd800, N, N, N,
    ];
    let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect();
    let file = common::scratch_file("carmel-record", "bin");
    std::fs::write(&file, bytes).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--addr", "0"];
    let (out, _) = export(&file, &raw);
    let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
    let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
    let record = h.split("struct struct_0 {").nth(1).and_then(|t| t.split('}').next()).unwrap_or_else(|| panic!("{h}\n{c}"));
    let members: Vec<&str> = record.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    assert_eq!(members.len(), 5, "{h}");
    assert!(members[0].ends_with(" field_0x0[12];"), "{h}");
    assert!(members[1].ends_with(" field_0x18;") && members[2].ends_with(" field_0x1a[1];"), "{h}");
    assert!(members[3].ends_with(" field_0x1c;") && members[4].ends_with(" field_0x1e;"), "{h}");
    for member in ["->field_0x18 = ", "->field_0x1c = ", "->field_0x1e = "] {
        assert_eq!(c.matches(member).count(), 1, "{c}");
    }
    std::fs::remove_file(file).unwrap();
}

/// A function that names no object gets none, and the compiler the export is
/// for reads declarations of its own widths.
#[test]
fn a_selection_defines_only_what_it_names() {
    let file = common::scratch_file("carmel-data-selected", "abs");
    std::fs::write(&file, image(&TABLE)).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    for options in [&["--addr", "0x40"][..], &["--addr", "0x40", "--stream"]] {
        let (out, _) = export(&file, options);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        assert!(c.contains("return 0x2a;") && !c.contains("_at("), "{c}");
        let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
        let (own, other) = h.split_once("#else\n").unwrap();
        assert!(own.contains("#ifdef _CCARM\n") && own.contains("typedef long int4;\n"), "{h}");
        assert!(other.contains("typedef int int4;\n") && other.contains("#define _at(address)\n"), "{h}");
        assert!(h.contains("    int low : 3;\n    unsigned int : 2;\n    unsigned int high : 4;\n    int tail;\n"), "{h}");
    }
    std::fs::remove_file(file).unwrap();
}

/// The issue that loads `*word` into a register, or stores it.
fn move_word(load: bool, long: bool, register: u32, word: u32) -> [u32; 2] {
    let (memory, register) = (if long { 0x78 } else { 0x38 }, if long { 0x88 } else { 0x90 } + register);
    let (to, from) = if load { (register, memory) } else { (memory, register) };
    [0x800000 | (from & 0x3f) << 16 | word, 0xc36000 | to << 2 | from >> 6]
}

/// The definitions of `c`, which must not define a word twice.
fn placed(c: &str) -> Vec<&str> {
    let lines: Vec<&str> = c.lines().filter(|line| line.contains("_at(0x")).collect();
    let mut places: Vec<_> = lines.iter().map(|line| line.split_once("_at(").unwrap().1.split_once(')').unwrap().0).collect();
    places.sort_unstable();
    places.dedup();
    assert_eq!(places.len(), lines.len(), "{lines:?}");
    lines
}

#[test]
fn a_code_only_image_places_the_words_it_names() {
    const N: [u32; 2] = [0x2bec00; 2];
    const RETURN: [u32; 2] = [0x2bd800, 0x2bec00];
    // Each function's long words overlap single words of the other.
    let code = [
        N, N, move_word(true, false, 2, 0x40), move_word(false, false, 2, 0x41),
        move_word(true, true, 1, 0x44), move_word(false, true, 1, 0x48), N, RETURN,
        N, N, move_word(true, false, 0, 0x45), move_word(false, false, 0, 0x40),
        move_word(true, true, 1, 0x40), move_word(false, true, 1, 0x4a), N, RETURN,
    ];
    let bytes: Vec<u8> = code.iter().flatten().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect();
    let file = common::scratch_file("carmel-raw-words", "bin");
    std::fs::write(&file, bytes).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x0"];
    let note = "/* initial value is not in the image */";
    let words = |at: &[u32]| -> Vec<String> {
        at.iter().map(|at| format!("volatile unsigned int dat_{at:x} _at({at:#x}); {note}")).collect()
    };
    // The pipeline limits these stored longs, so each is written as two words.
    let (first, second, both) = ([0x40, 0x41, 0x48, 0x49], [0x40, 0x45, 0x4a, 0x4b], [0x40, 0x41, 0x45, 0x48, 0x49, 0x4a, 0x4b]);
    for (options, expected) in [
        (&["--addr", "0x0", "--addr", "0x10"][..], &both[..]),
        (&["--addr", "0x0", "--addr", "0x10", "--stream"], &both),
        (&["--addr", "0x0", "--addr", "0x10", "--layout", "per-function"], &both),
        (&["--addr", "0x0"], &first),
        (&["--addr", "0x10"], &second),
    ] {
        let (out, _) = export(&file, &[&raw[..], options].concat());
        let mut c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
        assert_eq!(placed(&c), words(expected), "{options:?}: {c}");
        for at in expected {
            assert_eq!(h.matches(&format!("extern volatile unsigned int dat_{at:x};")).count(), 1, "{options:?}: {h}");
        }
        assert_eq!(h.matches("extern volatile unsigned int dat_").count(), expected.len(), "{options:?}: {h}");
        if options.contains(&"per-function") {
            continue;
        }
        c.truncate(c.find("/* DATA objects").unwrap());
        // A long is not an access of a word's object, and a numeric address counts words.
        for (at, used) in [(0x44, "0x0"), (0x40, "0x10")] {
            assert_eq!(c.contains(&format!(" *){at:#x}")), options.contains(&used), "{options:?}: {c}");
        }
        assert!(!c.contains("dat_44"), "{options:?}: {c}");
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_conditional_long_read_supplies_both_halves_once() {
    const N: [u32; 2] = [0x2bec00; 2];
    // cmpu(a2h, 2); if (neq1) goto return. Only the fallthrough reads
    // the pair, then stores its low and high halves separately.
    let code = [
        N, N, N, [0x8f0002, 0xc2466a], [0x800010, 0xce403c],
        move_word(true, true, 1, 0x40), N, move_word(false, false, 1, 0x48),
        move_word(false, false, 9, 0x49), N, N, N, [0x2bd800, 0x2bec00],
    ];
    let file = common::scratch_file("carmel-conditional-pair", "bin");
    let bytes: Vec<u8> = code.iter().flatten().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect();
    std::fs::write(&file, bytes).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    for mode in ["portable", "tasking"] {
        let (out, _) = export(&file, &[
            "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x40",
            "--entry", "0x40", "--addr", "0x40", "--option", "carmelc", mode,
        ]);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        let (before, after) = c.split_once(" *)0x40").unwrap_or_else(|| panic!("{c}"));
        assert!(before.ends_with(" = *(volatile unsigned long") && !after.contains(" *)0x40"), "{c}");
        assert!(before.lines().rev().nth(1).unwrap().ends_with(" == 2) {"), "{c}");
        let stores = after.split_once('}').unwrap().0;
        assert!(stores.contains("dat_48 = ") && stores.contains("dat_49 = "), "{c}");
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_second_read_sees_the_overwritten_high_word_without_changing_the_first() {
    const N: [u32; 2] = [0x2bec00; 2];
    // Replace the high word with the low one, reload, then save the original
    // high half and the new high half. The first value must outlive the write.
    let code = [
        N, N, N, move_word(true, true, 1, 0x40), N, N, move_word(false, false, 1, 0x41),
        N, N, N, N, move_word(true, true, 2, 0x40), N, N,
        move_word(false, false, 9, 0x49), move_word(false, false, 10, 0x4a), N, N, N, [0x2bd800, 0x2bec00],
    ];
    let file = common::scratch_file("carmel-reload-pair", "bin");
    let bytes: Vec<u8> = code.iter().flatten().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect();
    std::fs::write(&file, bytes).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let (out, _) = export(&file, &[
        "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x40", "--entry", "0x40", "--addr", "0x40",
    ]);
    let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
    let (before, after) = c.split_once("dat_41 = ").unwrap_or_else(|| panic!("{c}"));
    for side in [before, after] {
        assert_eq!(side.matches(" *)0x40").count(), 1, "{c}");
    }
    assert!(after.contains("dat_49 = ") && after.contains("dat_4a = "), "{c}");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn an_intervening_word_read_keeps_the_first_store_live() {
    const N: [u32; 2] = [0x2bec00; 2];
    let code = [
        N, N, N, move_word(false, false, 0, 0x40), N, N, N, move_word(true, false, 1, 0x40),
        N, N, N, move_word(false, false, 2, 0x40), N, N, N, move_word(false, false, 1, 0x48),
        N, N, N, [0x2bd800, 0x2bec00],
    ];
    let file = common::scratch_file("carmel-reload-word", "bin");
    let bytes: Vec<u8> = code.iter().flatten().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect();
    std::fs::write(&file, bytes).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let (out, _) = export(&file, &[
        "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x40", "--entry", "0x40", "--addr", "0x40",
    ]);
    let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
    let (before, after) = c.split_once("dat_40;").unwrap_or_else(|| panic!("{c}"));
    assert_eq!(before.matches("dat_40 = ").count(), 1, "{c}");
    let (between, _) = after.split_once("dat_48 = ").unwrap_or_else(|| panic!("{c}"));
    assert_eq!(between.matches("dat_40 = ").count(), 1, "{c}");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_long_read_observes_the_last_word_write_and_precedes_the_next() {
    const N: [u32; 2] = [0x2bec00; 2];
    for first_write in [true, false] {
        let code = [
            if first_write { move_word(false, false, 0, 0x20) } else { N }, N, N, N, N,
            move_word(true, true, 1, 0x1f), N, N, N, N,
            move_word(false, false, 2, 0x20), N, N, N,
            move_word(false, true, 1, 0x66), N, N, N, [0x2bd800, 0x2bec00],
        ];
        let file = common::scratch_file("carmel-word-order", "bin");
        let bytes: Vec<u8> = code.iter().flatten().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect();
        std::fs::write(&file, bytes).unwrap();
        let name = file.file_name().unwrap().to_str().unwrap();
        let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x40", "--entry", "0x40"];
        for (word, options) in [("*(volatile int *)&w", &["--assert", "data [DATA,0x20] int w"][..]), ("dat_20", &[][..])] {
            let (out, _) = export(&file, &[&raw[..], options].concat());
            let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
            let store = format!("  {word} = ");
            let (before, after) = c.split_once("*(volatile unsigned long *)0x1f").unwrap_or_else(|| panic!("{c}"));
            assert_eq!(before.matches(&store).count(), usize::from(first_write), "{c}");
            assert_eq!(after.matches(&store).count(), 1, "{c}");
            assert!(!c.contains("0x1f = "), "{c}");
        }
        std::fs::remove_file(file).unwrap();
    }
}

#[test]
fn a_wide_access_does_not_cache_a_declared_word_it_overlaps() {
    const N: [u32; 2] = [0x2bec00; 2];
    for (at, overlap) in [(0x1e, false), (0x1f, true)] {
        for load in [false, true] {
            let code = [
                N, N, move_word(!load, false, 0, 0x20), move_word(false, false, 0, 0x60),
                N, N, move_word(load, true, 1, at), N, N, move_word(false, true, 1, 0x66),
                move_word(true, false, 0, 0x20), N, N, [0x2bd800, 0x2bec00],
            ];
            let file = common::scratch_file("carmel-overlap", "abs");
            std::fs::write(&file, image_with_code(&TABLE, code.as_flattened())).unwrap();
            let name = file.file_name().unwrap().to_str().unwrap();
            let (out, _) = export(&file, &["--stream"]);
            let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
            let word = "*(volatile int *)&count";
            if load {
                assert!(c.contains(&format!("*(volatile unsigned long *){at:#x}")), "{c}");
                assert_eq!(c.contains(&format!("{word} = ")), overlap, "{c}");
                assert_eq!(c.contains(&format!("return {word};")), overlap, "{c}");
            } else {
                // The store retires as two words. Its upper write must reach
                // the named variable itself, not an unrelated second object.
                assert_eq!(c.contains("count = (int)((unsigned long)"), overlap, "{c}");
                assert!(c.contains("return count;"), "{c}");
            }
            assert!(c.contains("int count _at(0x20) = -7;"), "{c}");
            std::fs::remove_file(file).unwrap();
        }
    }
}

/// The object keeps its declaration, and an access that one of another width
/// overlaps is volatile, at the type of the member it names. The target's
/// compiler otherwise moves the first read of `table[1]` past a wider store.
#[test]
fn a_wide_access_reaches_part_of_a_declared_object() {
    const N: [u32; 2] = [0x2bec00; 2];
    let objects = [global("cell", 0x116, 0x70), global("only", 0x117, 0x72), global("box", 0x118, 0x74)];
    for (word, at, write, read) in [
        (0x70, 0x6f, "*(volatile int *)&cell = ", "return *(volatile int *)&cell[0];"),
        (0x72, 0x71, "*(volatile int *)&only = ", "return *(volatile int *)&only.i;"),
        (0x74, 0x73, "*(volatile int *)&box = ", "return *(volatile int *)&box.i;"),
        (0x74, 0x74, "*(volatile int *)&box = ", "return *(volatile int *)&box.i;"),
        (0x23, 0x22, "*(volatile int *)&table = ", "return *(volatile int *)&table[0];"),
        (0x26, 0x26, "*(volatile int *)((char *)&table + 3) = ", "return *(volatile int *)&table[3];"),
        (0x21, 0x20, "*(volatile int *)&total = ", "return (unsigned int)*(volatile long *)&total;"),
        (0x22, 0x22, "*(volatile int *)((char *)&total + 1) = ", "return ((volatile unsigned int *)&total)[1];"),
        (0x24, 0x24, "*(volatile int *)((char *)&table + 1) = ", "return *(volatile int *)&table[1];"),
        (0x21, 0x21, "*(volatile int *)&total = ", "return (unsigned int)*(volatile long *)&total;"),
        // It reaches the array, but not this element.
        (0x24, 0x22, " table[1] = ", "return table[1];"),
    ] {
        let code = [
            N, N, move_word(false, false, 0, word), N, N, move_word(true, true, 1, at),
            N, N, move_word(false, true, 1, 0x66), move_word(true, false, 0, word), N, N, [0x2bd800, 0x2bec00],
        ];
        let file = common::scratch_file("carmel-overlap-part", "abs");
        std::fs::write(&file, located(&TABLE, code.as_flattened(), "_main", 0x40, &objects)).unwrap();
        let name = file.file_name().unwrap().to_str().unwrap();
        let (out, _) = export(&file, &["--stream"]);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        let wide = match at {
            0x21 => "*(volatile long *)&total".to_string(),
            0x24 => "*(volatile unsigned long *)((char *)&table + 1)".to_string(),
            _ => format!("*(volatile unsigned long *){at:#x}"),
        };
        assert!(c.contains(&wide), "{wide}: {c}");
        assert!(c.contains(write) && c.contains(read), "{word:#x} {at:#x}: {c}");
        for declared in ["long total _at(0x21)", "int table[4] _at(0x23)", "int cell[1] _at(0x70)", "single only _at(0x72)", "boxed box _at(0x74)"] {
            assert!(c.contains(&format!("\n{declared}")), "{declared}: {c}");
        }
        std::fs::remove_file(file).unwrap();
    }
}

/// `push gb3, gb4, gb5, a4; call 0x5c; if (neq1) goto L; a2h = 24; *0 = a2h; goto M;
/// L: a2h = 23; *0 = a2h; M: nop ...; return`, then the callee.
/// The store behind L reaches memory past M. With the pushes on their way before the
/// call, its address becomes a constant only when the word already has SSA form.
const LATE_STORE: [u32; 30] = {
    const N: u32 = 0x2bec00;
    [
        0xb02756, 0x302758, 0xb0275a, 0x303788, 0x800018, 0xcf8200, 0x281e20, N,
        0x319430, N, 0x9a0000, 0xc360e2, 0x2b0030, N, 0x31942e, N, 0x9a0000, 0xc360e2,
        N, N, N, N, N, N, N, N, 0x2bd800, N,
        0x2bd800, N,
    ]
};

/// The C of `_main` in an image with the public label `_zero` at DATA word `label`.
fn main_with_label(code: &[u32], label: u8, objects: &[Vec<u8>], options: &[&str]) -> String {
    let mut bytes = located(&TABLE, code, "_main", 0x40, objects);
    let place = b"\xe2\xc9\x21\x61";
    let at = bytes.windows(place.len()).position(|w| w == place).unwrap();
    bytes[at + 3] = label;
    let at = bytes.windows(5).position(|w| w == b"_port").unwrap();
    bytes[at..at + 5].copy_from_slice(b"_zero");
    let file = common::scratch_file("carmel-word-zero", "abs");
    std::fs::write(&file, bytes).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let (out, _) = export(&file, &[&["--addr", "0x40"], options].concat());
    let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
    std::fs::remove_file(file).unwrap();
    c
}

#[test]
fn a_late_store_to_data_word_zero_names_the_word() {
    for (label, objects, place, definition) in [
        (0, vec![], "_zero", "volatile unsigned int _zero _at(0x0);"),
        (0x61, vec![global("first", 0x10, 0)], "first", "int first _at(0x0);"),
        (0x61, vec![global("bits", 0x12, 0)], "bits", "unsigned int bits _at(0x0);"),
        // A word that nothing names is still a word, and not the null pointer.
        (0x61, vec![], "dat_0", "volatile unsigned int dat_0 _at(0x0);"),
    ] {
        for options in [&[][..], &["--stream"]] {
            let c = main_with_label(&LATE_STORE, label, &objects, &[&["--addr", "0x5c"], options].concat());
            let stores: Vec<&str> = c.lines().map(str::trim)
                .filter(|line| line.split_once(" = ").is_some_and(|(to, _)| to.ends_with(place))).collect();
            assert_eq!(stores.len(), 2, "{place}: {c}");
            let (to, _) = stores[1].split_once(" = ").unwrap();
            let view = to.strip_suffix(place).unwrap();
            assert!(matches!(view, "" | "*(volatile int *)&" | "*(volatile unsigned int *)&"), "{place}: {c}");
            assert!(!c.contains("NULL") && !c.contains("*)0x0"), "{place}: {c}");
            assert!(c.contains(definition), "{c}");
        }
    }
}

#[test]
fn a_null_argument_is_not_the_data_word_zero() {
    const N: u32 = 0x2bec00;
    // r0 = 0; call 0x4c; return. 0x4c: return.
    let code = [N, N, N, N, 0xb10000, N, 0x800006, 0xcf8200, 0x2bd800, N, N, N, 0x2bd800, N];
    let c = main_with_label(&code, 0, &[], &["--addr", "0x4c", "--assert", "prototype 0x4c void taker(int *p)"]);
    assert!(c.contains("sub_4c(NULL);") && !c.contains("_zero"), "{c}");
}

#[test]
fn code_word_zero_is_not_the_data_word_zero() {
    const N: u32 = 0x2bec00;
    // a0 = 0; r0 = 0x61; movp2d(*r0++, a0, 1); return
    let code = [N, N, N, N, 0xb1c000, N, 0xb100c2, N, N, N, 0x880002, 0xc3e042, N, N, N, N, 0x2bd800, N];
    let c = main_with_label(&code, 0, &[], &[]);
    assert!(c.contains("code_read(0)") && !c.contains("_zero") && !c.contains("dat_0"), "{c}");
}

/// A `char` is a word for that compiler, so `char *` counts words.
#[test]
fn a_long_inside_an_array_is_found_by_its_word() {
    const N: [u32; 2] = [0x2bec00; 2];
    let code = [N, N, move_word(true, true, 1, 0x24), N, N, move_word(false, true, 1, 0x66), N, N, [0x2bd800, 0x2bec00]];
    let file = common::scratch_file("carmel-inside", "abs");
    std::fs::write(&file, image_with_code(&TABLE, code.as_flattened())).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let (out, _) = export(&file, &[]);
    let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
    assert!(c.contains("*(unsigned long *)((char *)&table + 1)") && !c.contains(")0x24"), "{c}");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_located_image_places_words_beside_its_objects() {
    const N: [u32; 2] = [0x2bec00; 2];
    let code = [
        N, N, move_word(true, false, 2, 0x60), move_word(false, false, 2, 0x61),
        move_word(true, false, 0, 0x20), move_word(false, false, 0, 0x62),
        move_word(true, true, 1, 0x1f), move_word(false, true, 1, 0x64), N, [0x2bd800, 0x2bec00],
    ];
    let file = common::scratch_file("carmel-located-words", "abs");
    std::fs::write(&file, image_with_code(&TABLE, code.as_flattened())).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let expected = [
        "int count _at(0x20) = -7;",
        "volatile unsigned int dat_60 _at(0x60) = 0xbeef;",
        "volatile unsigned int _port _at(0x61); /* initial value is not in the image */",
        "volatile unsigned int dat_62 _at(0x62); /* initial value is not in the image */",
        "volatile unsigned int dat_64 _at(0x64); /* initial value is not in the image */",
        "volatile unsigned int dat_65 _at(0x65); /* initial value is not in the image */",
    ];
    for options in [&[][..], &["--stream"], &["--jobs", "2"], &["--addr", "0x40"]] {
        let (out, _) = export(&file, options);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
        let placed = placed(&c);
        for line in expected {
            assert!(placed.contains(&line), "{options:?}: {c}");
            let object = line.split_once(" _at").unwrap().0;
            assert_eq!(h.matches(&format!("extern {object};")).count(), 1, "{options:?}: {h}");
        }
        if options.contains(&"--addr") {
            assert_eq!(placed, expected);
        }
        assert!(c.contains(" *)0x1f"), "{options:?}: {c}");
        assert!(!c.contains("DATA:0x60 has"), "{options:?}: {c}");
    }
    std::fs::remove_file(file).unwrap();
}

/// The compiler has no 40-bit integer: the halved sum of two longs needs the
/// carry out of 32 bits, and prints through the helpers the header defines.
#[test]
fn a_sum_wider_than_long_uses_defined_helpers() {
    // a0 = *(long*)(r0+2); a0 = *(long*)r0 + a0; a0 >>= 1; return
    let code = [0xa00002, 0xc36221, 0x930000, 0x3e00fe, 0x2bd800, 0x2bec00];
    let file = common::scratch_file("carmel-wide", "abs");
    std::fs::write(&file, image_with_code(&TABLE, &code)).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let (out, _) = export(&file, &["--addr", "0x40", "--assert", "prototype 0x40 long _main(long *p)"]);
    let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
    let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
    assert!(c.contains("ADD5(SEXT45(") && c.contains("SAR5(") && c.contains("SUB54("), "{c}");
    assert!(!c.contains("(undefined5)"), "{c}");
    for helper in ["ADD5", "MINUS5", "MUL5", "SEXT45", "SAR5", "SUB54", "SHL5", "EQ5", "SLT5"] {
        let used = c.contains(&format!("{helper}("));
        let defined = h.lines().any(|line| line.starts_with("static ") && line.contains(&format!(" {helper}(")));
        assert_eq!(used, defined, "{helper}: {h}");
    }
    std::fs::remove_file(file).unwrap();
}

/// Copy DATA word 0x46 to port 0x46, then port 0x46 to port 0x47 and set it.
const PORT_CODE: [[u32; 2]; 12] = [
    [0xb80046, 0xc36240], [0x900000, 0xccc11a], [0x2bec00; 2], [0x2bec00; 2], [0x2bec00; 2], [0x2bd800, 0x2bec00],
    [0x860000, 0xcc8481], [0x900000, 0xccc11e], [0x80ffff, 0xcc0118], [0x2bec00; 2], [0x2bec00; 2], [0x2bd800, 0x2bec00],
];

/// What an export of `PORT_CODE` says about the ports. `both` for both functions.
fn check_ports(c: &str, h: &str, both: bool) {
    let copied = c.split_once(" = dat_46;").unwrap_or_else(|| panic!("{c}")).0.rsplit(' ').next().unwrap();
    assert!(c.contains(&format!("ext_write(0x046,{copied});")), "{c}");
    assert_eq!(c.matches("volatile unsigned int dat_46 _at(0x46);").count(), 1, "{c}");
    // The write lands after the read of the same port.
    let read = c.find("ext_read(0x046);");
    assert_eq!(read.is_some(), both, "{c}");
    if let Some(read) = read {
        let (moved, set) = (c.find("ext_write(0x047,v").unwrap(), c.find("ext_write(0x046,0xffff);").unwrap());
        assert!(read < moved && moved < set, "{c}");
        assert!(!c.contains("dat_47") && !c.contains("_at(0x47)"), "{c}");
    }
    // A write that the caller left has a computed port.
    let landed = c.lines().find(|line| line.ends_with("pendingExtReadyAt & 0x1ff,pendingExtReadyV);"));
    assert!(landed.is_some_and(|line| line.trim().starts_with("ext_write_port(")), "{c}");
    assert!(!c.contains("Ext00") && !c.contains("asm(") && !h.contains("asm("), "{c}{h}");
    for name in ["ext_read", "ext_write"] {
        assert_eq!(h.matches(&format!(" {name}(unsigned int n")).count(), 1, "{h}");
    }
    assert!(h.contains("#define ext_write_port(n, v) ext_write((n) & 0x1ffU, (v))"), "{h}");
    assert!(!h.contains("ext_write_port(KUNA_ANY_ARGS)"), "{h}");
}

/// `return || testbit(*r0,0xf)` checks the zones of the return address it reads. The
/// header declares the incoming stack pointer supplied by the environment.
#[test]
fn a_checked_return_takes_its_addresses_from_the_entry_stack_pointer() {
    let code = [0x2bd800, 0x30f81e, 0x2bec00, 0x2bec00, 0x2bd800, 0x2bec00];
    let bytes: Vec<u8> = code.iter().flat_map(|word: &u32| word.to_le_bytes().into_iter().take(3)).collect();
    let file = common::scratch_file("carmel-checked-return", "bin");
    std::fs::write(&file, bytes).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x0", "--addr", "0x0", "--addr", "0x4"];
    for options in [&[][..], &["--stream"]] {
        let (out, _) = export(&file, &[&raw[..], options].concat());
        let read = |suffix: &str| std::fs::read_to_string(out.path().join(format!("{name}.{suffix}"))).unwrap();
        let (c, h) = (read("c"), read("h"));
        assert!(!c.contains("Stack000"), "{options:?}: {c}");
        for word in 1..=2 {
            assert_eq!(c.matches(&format!("((void *)((int *)entryStack + {word}))")).count(), 1, "{options:?}: {c}");
        }
        // Only the first function uses the address. It asks once for both words.
        assert_eq!(c.matches("void *entryStack = entryStackPointer();").count(), 1, "{options:?}: {c}");
        assert_eq!(c.matches("entryStackPointer()").count(), 1, "{options:?}: {c}");
        assert_eq!(c.matches("Incomplete without entryStackPointer: ").count(), 1, "{options:?}: {c}");
        assert!(!c.contains("#pragma") && !c.contains("asm(") && !h.contains("asm("), "{options:?}: {c}{h}");
        assert_eq!(h.matches("extern void *entryStackPointer(void);").count(), 1, "{options:?}: {h}");
    }
    // A function of the program with the helper's name would take its calls.
    let (out, _) = export(&file, &[&raw[..], &["--define-function", "0x4-0x6=entryStackPointer"]].concat());
    let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
    assert!(h.contains("#error \"entryStackPointer is ") && !h.contains("extern void *entryStackPointer("), "{h}");
    // One with the name of the local stays visible beside it.
    let (out, _) = export(&file, &[&raw[..], &["--define-function", "0x4-0x6=entryStack"]].concat());
    let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
    assert!(c.contains("void *entryStack_1 = entryStackPointer();") && c.contains("((int *)entryStack_1 + 1)"), "{c}");
    std::fs::remove_file(file).unwrap();
}

/// A callee can take an entry stack pointer of its own. A function that uses its saved
/// return address only behind a call still asks for its value ahead of that call.
#[test]
fn the_entry_stack_pointer_is_taken_before_a_nested_call() {
    // call 0x8; return || testbit(*r0,0xf). At 8 the same without the call.
    let code = [
        0x800008, 0xcf8a00, 0x2bec00, 0x2bec00, 0x2bd800, 0x30f81e, 0x2bec00, 0x2bec00,
        0x2bd800, 0x30f81e, 0x2bec00, 0x2bec00,
    ];
    let bytes: Vec<u8> = code.iter().flat_map(|word: &u32| word.to_le_bytes().into_iter().take(3)).collect();
    let file = common::scratch_file("carmel-nested-entry", "bin");
    std::fs::write(&file, bytes).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    for options in [&[][..], &["--stream"]] {
        let (out, _) = export(&file, &[&[
            "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x0", "--addr", "0x0", "--addr", "0x8",
            "--define-function", "0x0-0x8=outer", "--define-function", "0x8-0xc=nested",
        ][..], options].concat());
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        // One activation, one value: each function has a local of its own.
        let taken = "void *entryStack = entryStackPointer();";
        assert_eq!(c.matches(taken).count(), 2, "{options:?}: {c}");
        assert_eq!(c.matches("entryStackPointer()").count(), 2, "{options:?}: {c}");
        let outer = &c[c.find(" outer(").expect("outer")..];
        let outer = &outer[..outer.find("\n}").expect("the end of outer")];
        let at = |text: &str| outer.find(text).unwrap_or_else(|| panic!("{options:?}: no {text} in {outer}"));
        assert!(at(taken) < at("nested("), "{options:?}: {outer}");
        for word in 1..=2 {
            assert!(at(taken) < at(&format!("((void *)((int *)entryStack + {word}))")), "{options:?}: {outer}");
        }
    }
    std::fs::remove_file(file).unwrap();
}

/// The name alone, defined and called by the program, brings neither the helper nor
/// its options.
#[test]
fn a_program_function_named_like_the_entry_helper_is_an_ordinary_function() {
    // call 0x8; return. At 8: return.
    let code = [0x800008, 0xcf8a00, 0x2bec00, 0x2bec00, 0x2bd800, 0x2bec00, 0x2bec00, 0x2bec00, 0x2bd800, 0x2bec00];
    let bytes: Vec<u8> = code.iter().flat_map(|word: &u32| word.to_le_bytes().into_iter().take(3)).collect();
    let file = common::scratch_file("carmel-entry-name", "bin");
    std::fs::write(&file, bytes).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let (out, _) = export(&file, &[
        "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x0", "--addr", "0x0", "--addr", "0x8",
        "--define-function", "0x8-0xa=entryStackPointer",
    ]);
    let read = |suffix: &str| std::fs::read_to_string(out.path().join(format!("{name}.{suffix}"))).unwrap();
    let (c, h) = (read("c"), read("h"));
    assert!(c.contains("  entryStackPointer(") && c.contains(" entryStackPointer(void)"), "{c}");
    assert!(!c.contains("#pragma") && !h.contains("#error") && !h.contains("extern void *entryStackPointer("), "{c}{h}");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_port_is_not_the_data_word_with_its_number() {
    let bytes: Vec<u8> = PORT_CODE.iter().flatten().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect();
    let file = common::scratch_file("carmel-raw-ports", "bin");
    std::fs::write(&file, bytes).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x0", "--addr", "0x0"];
    for (options, both) in [
        (&["--addr", "0xc"][..], true), (&["--addr", "0xc", "--stream"], true), (&[], false), (&["--stream"], false),
    ] {
        let (out, _) = export(&file, &[&raw[..], options].concat());
        let read = |suffix: &str| std::fs::read_to_string(out.path().join(format!("{name}.{suffix}"))).unwrap();
        check_ports(&read("c"), &read("h"), both);
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn every_way_to_export_an_image_keeps_its_ports() {
    let file = common::scratch_file("carmel-located-ports", "abs");
    std::fs::write(&file, image_with_code(&TABLE, PORT_CODE[..6].as_flattened())).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    for options in [&[][..], &["--stream"], &["--jobs", "2"], &["--stream", "--jobs", "2"]] {
        let (out, _) = export(&file, options);
        let read = |suffix: &str| std::fs::read_to_string(out.path().join(format!("{name}.{suffix}"))).unwrap();
        // The image declares a long here, so its high half is a number.
        let (c, h) = (read("c"), read("h"));
        let copied = c.split_once("ext_write(0x046,").unwrap_or_else(|| panic!("{options:?}: {c}")).1;
        assert!(!copied.starts_with("ext_read"), "{options:?}: {c}");
        assert_eq!(h.matches("extern void ext_write(").count(), 1, "{options:?}: {h}");
        assert!(!h.contains("asm(") && !c.contains("asm("), "{options:?}: {h}{c}");
        assert!(!c.contains("Ext00"), "{options:?}: {c}");
    }
    for options in [&[][..], &["--stream"], &["--jobs", "2"]] {
        let (out, _) = export(&file, &[&["--layout", "per-function"], options].concat());
        let read = |suffix: &str| std::fs::read_to_string(out.path().join(format!("{name}.{suffix}"))).unwrap();
        let h = read("h");
        assert_eq!(h.matches("extern void ext_write(").count(), 1, "{options:?}: {h}");
        for entry in std::fs::read_dir(out.path()).unwrap() {
            let path = entry.unwrap().path();
            if matches!(path.extension().and_then(|v| v.to_str()), Some("c" | "h")) {
                assert!(!std::fs::read_to_string(&path).unwrap().contains("asm("), "{path:?}");
            }
        }
    }
    let (text, stderr, status) = common::run_kuna(&["decompile-all", file.to_str().unwrap(), "--jobs", "2"]);
    assert!(status == 0 && text.contains("ext_write(0x046,"), "{stderr}{text}");
    std::fs::remove_file(file).unwrap();
}

/// `(io)word = half`, `half = (io)word`
fn io_word(write: bool, half: u32, word: u32) -> [u32; 2] {
    [0x800000 | word & 0x3fffff, (if write { 0xc68000 } else { 0xc64400 }) | (0x90 + half) << 2 | word >> 22]
}

#[test]
fn an_io_word_is_not_the_data_word_with_its_low_bits() {
    const N: [u32; 2] = [0x2bec00; 2];
    const RETURN: [u32; 2] = [0x2bd800, 0x2bec00];
    assert_eq!(io_word(true, 2, 0x404702), [0x804702, 0xc68249]);
    let ifexe = |[low, high]: [u32; 2]| [low & 0x3fffff, high];
    let code = [
        // 0x0: *0x4702 to (io)0x404702, and that to (io)0x000003
        move_word(true, false, 0, 0x4702), io_word(true, 0, 0x404702), N, N, N,
        io_word(false, 1, 0x404702), io_word(true, 1, 3), N, N, RETURN,
        // 0x14: return {5}, with (io)0x640047 = a2l in the last slot
        [0x2bd80a, 0x2bec00], N, N, N, N, io_word(true, 2, 0x640047),
        // 0x20: ifexe(ce1) (io)0xffffff = a0l
        ifexe(io_word(true, 0, 0xffffff)), N, N, N, RETURN,
    ];
    let bytes: Vec<u8> = code.iter().flatten().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect();
    let file = common::scratch_file("carmel-raw-io", "bin");
    std::fs::write(&file, bytes).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x0"];
    let every = ["--addr", "0x0", "--addr", "0x14", "--addr", "0x20"];
    for (options, written, read) in [
        (&every[..], &["0x000003", "0x404702", "0x640047", "0xffffff"][..], &["0x404702"][..]),
        (&[&every[..], &["--stream"]].concat(), &["0x000003", "0x404702", "0x640047", "0xffffff"], &["0x404702"]),
        (&every[..2], &["0x000003", "0x404702"], &["0x404702"]),
        (&every[2..4], &["0x640047"], &[]),
    ] {
        let (out, _) = export(&file, &[&raw[..], options].concat());
        let text = |suffix: &str| std::fs::read_to_string(out.path().join(format!("{name}.{suffix}"))).unwrap();
        let (c, h) = (text("c"), text("h"));
        assert!(!h.contains("asm(") && !c.contains("asm("), "{c}{h}");
        assert_eq!(h.matches("extern void io_write(unsigned long n, unsigned int v);").count(), 1, "{h}");
        assert!(h.contains("#define io_write_port(n, v) io_write((n) & 0xffffffUL, (v))"), "{h}");
        for &word in written {
            // A write delayed past the return carries the IO marker in bit 31.
            if word == "0xffffff" {
                // The conditional write selects the marked address 0x80ffffff.
                assert!(c.contains("-0x7f000001") && c.contains("io_write_port(v"), "{options:?}: {c}");
            } else if word == "0x640047" {
                assert!(c.contains("0x80640047"), "{options:?}: {c}");
            } else {
                assert!(c.contains(&format!("io_write({word},")), "{options:?}: {c}");
            }
        }
        assert_eq!(c.matches("io_read(").count(), read.len(), "{options:?}: {c}");
        for word in read {
            let from = c.split_once(" = dat_4702;").unwrap_or_else(|| panic!("{c}")).0.rsplit(' ').next().unwrap();
            assert!(c.contains(&format!("io_write({word},{from});")) && c.contains(&format!("io_read({word})")), "{c}");
        }
        for wrong in ["Io0", "io_write_port(KUNA_ANY_ARGS)", "io_write_0x"] {
            assert!(!c.contains(wrong) && !h.contains(&format!(" {wrong}")) , "{wrong}: {c}{h}");
        }
    }
    std::fs::remove_file(file).unwrap();
}

// Either arm can be the fall-through. Require the same result at the boundary.
fn returns_one_when(c: &str, yes: &[&str], no: &[&str]) {
    let arm = |conditions: &[&str]| {
        conditions.iter().find_map(|cond| c.split_once(&format!("if ({cond})")).map(|(_, body)| body))
    };
    let (body, first) = if let Some(body) = arm(yes) { (body, 1) } else { (arm(no).unwrap_or_else(|| panic!("{c}")), 0) };
    let (before, after) = body.split_once(&format!("return {first};")).unwrap_or_else(|| panic!("{c}"));
    let other = format!("return {};", 1 - first);
    assert!(!before.contains(&other) && after.contains(&other), "{c}");
}

#[test]
fn a_read_can_change_sign_without_redeclaring_the_object() {
    const N: u32 = 0x2bec00;
    for (cmp, branch, yes, no) in [
        (0x209a02, 0x281c18, &["count == 5"][..], &["count != 5"][..]),
        (0x209a02, 0x282418, &["count <= 4", "5 > count"], &["5 <= count", "count > 4"]),
        (0x20ba02, 0x282618, &["(unsigned int)count <= 4", "5 > (unsigned int)count"],
            &["5 <= (unsigned int)count", "(unsigned int)count > 4"]),
    ] {
        // Let outstanding writes arrive, then compare DATA:20 with 5.
        let code = [
            N, N, N, N, 0x31820a, N, 0xb80020, 0xc36240, cmp, N, branch, N,
            0x318000, N, 0x2bd800, N, 0x318002, N, 0x2bd800, N,
        ];
        let file = common::scratch_file("carmel-data-read", "abs");
        std::fs::write(&file, image_with_code(&TABLE, &code)).unwrap();
        let name = file.file_name().unwrap().to_str().unwrap();
        for options in [&["--addr", "0x40"][..], &["--addr", "0x40", "--stream"]] {
            let (out, _) = export(&file, options);
            let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
            let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
            returns_one_when(&c, yes, no);
            assert!(c.contains("int count _at(0x20) = -7;"), "{c}");
            assert!(h.contains("extern int count;"), "{h}");
            assert!(h.contains("extern int *pendingReadyA;"), "{h}");
            assert_eq!(c.lines().filter(|line| *line == "int *pendingReadyA;").count(), 1, "{c}");
            assert!(!c.contains("pendingReadyA _at("), "{c}");
        }
        std::fs::remove_file(file).unwrap();
    }
}

#[test]
fn a_character_comparison_reads_one_signed_word() {
    let file = common::scratch_file("carmel-character", "abs");
    let name = file.file_name().unwrap().to_str().unwrap();
    const N: u32 = 0x2bec00;
    let code = [
        N, N, N, N, 0x31820a, N, 0xb80020, 0xc36240, 0x209a02, N, 0x282418, N,
        0x318000, N, 0x2bd800, N, 0x318002, N, 0x2bd800, N,
    ];
    let mut bytes = image_with_code(&TABLE, &code);
    let int = global("count", 0x10, 0x20);
    let pos = bytes.windows(int.len()).position(|s| s == int).unwrap();
    bytes[pos..pos + int.len()].copy_from_slice(&global("count", 0x02, 0x20));
    std::fs::write(&file, bytes).unwrap();
    for options in [&["--addr", "0x40"][..], &["--addr", "0x40", "--stream"]] {
        let (out, _) = export(&file, options);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
        assert!(h.contains("extern char count;"), "{h}");
        returns_one_when(&c, &["count <= 4", "5 > count"], &["5 <= count", "count > 4"]);
        assert!(c.contains("char count _at(0x20) = -7;"), "{c}");
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_selected_pointer_return_defines_its_referent() {
    let file = common::scratch_file("carmel-data-referent", "abs");
    // Let earlier pointer writes retire before assigning r0 = DATA:0x20.
    let code = [0x2bec00, 0x2bec00, 0x2bec00, 0x2bec00, 0xb10040, 0x2bd800];
    std::fs::write(&file, image_with_code(&TABLE, &code)).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    // The prototype is needed to interpret the returned word as a pointer.
    // Streamed exports do not accept assertions.
    for [selector, value] in [["--functions", "_main"], ["--addr", "0x40"]] {
        let (out, _) = export(&file, &[selector, value, "--assert", "prototype 0x40 int *_main(void)"]);
        let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
        let h = std::fs::read_to_string(out.path().join(format!("{name}.h"))).unwrap();
        assert!(h.contains("extern int count;"), "{h}");
        assert!(c.contains("return &count;") && c.ends_with("int count _at(0x20) = -7;\n"), "{c}");
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn loaded_storage_respects_a_name_taken_by_another_object() {
    let file = common::scratch_file("carmel-data-storage", "abs");
    std::fs::write(&file, image(&TABLE)).unwrap();
    let (out, _) = export(&file, &["--assert", "data [DATA,0x2f] int data_words_60"]);
    let name = file.file_name().unwrap().to_str().unwrap();
    let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
    assert!(c.contains("int data_words_60 _at(0x2f) = 0;"), "{c}");
    assert!(c.contains("unsigned int data_words_30[1] _at(0x30) = {0x0};"), "{c}");
    assert!(c.contains("unsigned int data_words_60_x1[1] _at(0x60) = {0xbeef};"), "{c}");
    std::fs::remove_file(file).unwrap();
}

/// Without its table the image still loads, and says what is missing.
#[test]
fn a_damaged_startup_table_leaves_the_loaded_words() {
    let file = common::scratch_file("carmel-data-table", "abs");
    std::fs::write(&file, image(&TABLE[..8])).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    let (out, notes) = export(&file, &[]);
    let c = std::fs::read_to_string(out.path().join(format!("{name}.c"))).unwrap();
    assert!(notes.contains("initial DATA is what the image loads: "), "{notes}");
    assert!(c.contains("DATA values below are load-time values only"), "{c}");
    assert!(c.contains("int count _at(0x20); /* initial value is not in the image */"), "{c}");
    assert!(c.contains("int *near _at(0x48) = &table[2]; /* declared _asp */"), "{c}");
    std::fs::remove_file(file).unwrap();
}

/// The C of a raw image whose `functions` are `start-end=name`, callees first.
fn raw_functions(code: &[u32], functions: &[&str]) -> String {
    raw_functions_with(code, functions, &[])
}

/// [`raw_functions`] with the prototypes of some.
fn raw_functions_with(code: &[u32], functions: &[&str], prototypes: &[&str]) -> String {
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), code.iter().flat_map(|w| w.to_le_bytes()[..3].to_vec()).collect::<Vec<u8>>()).unwrap();
    let mut argv = vec![
        "decompile-all", image.path().to_str().unwrap(), "--raw-image", "--target", "Carmel:LE:24:default",
        "--base", "0x0", "--entry", "0x0",
    ];
    argv.extend(functions.iter().flat_map(|f| ["--define-function", f]));
    argv.extend(prototypes.iter().flat_map(|p| ["--assert", p]));
    let (c, stderr, status) = common::run_kuna(&argv);
    assert_eq!(status, 0, "{stderr}");
    c
}

#[test]
fn indexed_field_address_counts_data_words_not_host_bytes() {
    const N: u32 = 0x2bec00;
    let code = [
        N, N, N, N, N, N, // let incoming pipeline writes retire
        0x8f0102, 0xc26296, // r5 = load(0x102, lin)
        0xac391a, N, // r4 == r5+rn5; nop
        0xb1a408, 0x2bd800, // a0l = *r4; return
    ];
    let c = raw_functions_with(&code, &["0x0-0xc=inspect"], &[
        "typedef struct Pair { long lo; long hi; };",
        "data [DATA,0x100] struct Pair points[8]",
    ]);
    // hi is two DATA words from the base. A C char may itself span a word;
    // dividing by a literal 2 then addresses 0x101 instead of 0x102 at rn5=0.
    assert!(
        c.contains("((char *)&points[0].hi - (char *)points) / (int)sizeof(int2) + 0x100"),
        "{c}"
    );
}

#[test]
fn a_call_passes_every_pointer_register_the_callee_takes() {
    const N: u32 = 0x2bec00;
    const RETURN: u32 = 0x2bd800;
    let code = [
        0xb1800a, N, 0x800004, 0xcf8200, RETURN, N, // pass: a0l = 5; call word_at; return
        0xb15080, RETURN, // word_at: *r4 = a0l; return
        0xac3920, N, 0x800004, 0xcf8200, RETURN, N, // lead: r4 == r0+1; call fourth; return
        0xb18006, 0x10840a, RETURN, N, // fourth: a0l = 3; a0l += *r5; return
    ];
    let c = raw_functions(&code, &["0x0-0x6=pass", "0x6-0x8=word_at", "0x8-0xe=lead", "0xe-0x12=fourth"]);
    for line in [
        "void word_at(void *a0,int *a1,int a2)",
        "  word_at(a0,a1,5);",
        "int fourth(void *a0,void *a1,void *a2,int *a3)",
        "  fourth(a0,a1,a2,a3);",
    ] {
        assert!(c.lines().any(|l| l == line), "{line}\n{c}");
    }
}

#[test]
fn a_call_passes_words_and_longs_in_the_accumulators() {
    const N: u32 = 0x2bec00;
    const RETURN: u32 = 0x2bd800;
    let code = [
        0xb18002, 0x319004, 0x800004, 0xcf8200, RETURN, N, // two_words: a0l = 1; a0h = 2; call second; return
        0xa1ac30, RETURN, // second: a0l = inc(a0h); return
        0x31d140, N, 0xb1c00a, N, 0x800004, 0xcf8200, RETURN, N, // two_longs: a1 = a0; a0 = 5; call add; return
        0x930c02, RETURN, // add: a0 += a1; return
        0xb1d060, N, 0x800004, 0xcf8200, RETURN, N, // extended: a0 = a0l; call half; return
        0xbe00fe, RETURN, // half: a0 <<= -1; return
        0xb1c006, N, 0x800004, 0xcf8200, RETURN, N, // one_word: a0 = 3; call low; return
        0xa1ac20, RETURN, // low: a0l = inc(a0l); return
    ];
    let c = raw_functions(
        &code,
        &[
            "0x0-0x6=two_words", "0x6-0x8=second", "0x8-0x10=two_longs", "0x10-0x12=add", "0x12-0x18=extended",
            "0x18-0x1a=half", "0x1a-0x20=one_word", "0x20-0x22=low",
        ],
    );
    // `low` takes a word, so the upper half of the caller's a0 is no argument.
    for call in ["second(1,2)", "add(5,a0)", "half((long)a0)", "low(3)"] {
        assert!(c.contains(call), "{call}\n{c}");
    }
    assert!(c.lines().any(|l| l == "int low(int a0)"), "{c}");
    for list in [" half(unsigned long a0)", " add(unsigned long a0,unsigned long a1)"] {
        assert!(c.contains(list), "{list}\n{c}");
    }
    // The bit shifted into the result comes from the guard, not the sign of a0.
    let half = c.split_once("unsigned long half(").unwrap().1.split_once("\n}").unwrap().0;
    let guard = half.lines().find_map(|l| l.strip_suffix("; // gb0")?.split_whitespace().last()).unwrap();
    assert!(half.contains(&format!("SAR5(CONCAT14({guard},a0),1)")), "{half}");
    // It has the value the caller left, before anything uses it.
    let read = half.find(&format!("\n  {guard} = entryGuard0 & 0xff;")).unwrap_or_else(|| panic!("{half}"));
    assert!(read < half.find("SAR5(").unwrap(), "{half}");
}

/// ccarm orders longs with `cmp` and unsigned longs with `cmpu`. It also uses `cmp`
/// for the equality tests of an unsigned switch.
#[test]
fn only_a_signed_order_of_a_whole_accumulator_makes_a_long_signed() {
    const N: u32 = 0x2bec00;
    const RETURN: u32 = 0x2bd800;
    const NEGATE: u32 = 0xa0c200; // a0 = neg(a0)
    const NEXT: u32 = 0x2b0008; // goto the next word
    let code = [
        0xb1c400, 0x209d04, 0x281410, N, NEGATE, NEXT, RETURN, N, // absolute: a2 = 0; cmp(a0,a2); if (ge1) goto return; negate
        0xb1c40e, 0x20bd04, 0x281610, N, NEGATE, NEXT, RETURN, N, // above: a2 = 7; cmpu(a0,a2); if (ge1u) goto return; negate
        0xb1c40a, 0x209d04, 0x281c10, N, NEGATE, NEXT, RETURN, N, // equal: a2 = 5; cmp(a0,a2); if (eq1) goto return; negate
        NEGATE, RETURN, // negate: a0 = neg(a0); return
        0x880060, 0xc361e2, 0xb1c40e, 0x20bd04, 0x281610, N, NEGATE, NEXT, RETURN, N, // stored: *(long*)0x60 = a0; then as above
        0x6f0e04, N, 0x281410, N, RETURN, N, // apart: a4 = a0 ^ a2; if (lt1) return; then as in absolute
        0xb1c400, 0x209d04, 0x281410, N, NEGATE, NEXT, RETURN, N,
        0x209d02, N, 0x281410, N, RETURN, N, 0xb1d042, RETURN, // lesser: cmp(a0,a1); if (lt1) return; a0 = a1; return
        0xb1c202, 0x238f90, 0xb1d042, N, 0xbe00fe, RETURN, // greater: a1 = 1; max(a1,a0); a0 = a1; a0 <<= -1; return
    ];
    let c = raw_functions(
        &code,
        &[
            "0x0-0x8=absolute", "0x8-0x10=above", "0x10-0x18=equal", "0x18-0x1a=negate", "0x1a-0x24=stored",
            "0x24-0x32=apart", "0x32-0x3a=lesser", "0x3a-0x40=greater",
        ],
    );
    // The sign of a number whose bits are combined with another's.
    assert!(c.contains("\nunsigned long apart(unsigned long a0,"), "{c}");
    // `max` selects with a mask, which says nothing against the sign of its order.
    assert!(c.contains(" greater(long a0)"), "{c}");
    // Limiting a stored long also tests the sign of the guard bits.
    assert!(c.contains("\nunsigned long stored("), "{c}");
    for line in [
        "long absolute(long a0)",
        "long lesser(long a0,long a1)",
        "unsigned long above(unsigned long a0)",
        "unsigned long equal(unsigned long a0)",
        "unsigned long negate(unsigned long a0)",
    ] {
        assert!(c.lines().any(|l| l.split(" // warn:").next() == Some(line)), "{line}\n{c}");
    }
}

#[test]
fn equal_words_for_an_unknown_callee_are_not_a_long() {
    const N: u32 = 0x2bec00;
    const RETURN: u32 = 0x2bd800;
    // 0x40 is outside the image, so nothing says what it takes.
    let code = [
        0xb18000, 0x319000, 0x80003e, 0xcf8200, RETURN, N, // equal: a0l = 0; a0h = 0; call 0x40; return
        0xb18002, 0x319000, 0x800038, 0xcf8200, RETURN, N, // unequal: a0l = 1; a0h = 0; call 0x40; return
        0xb1c000, N, 0x800032, 0xcf8200, RETURN, N, // zero: a0 = 0; call 0x40; return
        0xb1c002, N, 0x80002c, 0xcf8200, RETURN, N, // one: a0 = 1; call 0x40; return
    ];
    let c = raw_functions(&code, &["0x0-0x6=equal", "0x6-0xc=unequal", "0xc-0x12=zero", "0x12-0x18=one"]);
    for call in ["(0,0);", "(1,0);", "(0);", "(1);"] {
        assert_eq!(c.matches(call).count(), 1, "{call}\n{c}");
    }
}

#[test]
fn a_pair_of_longs_is_one_value_only_where_something_takes_it_whole() {
    const N: u32 = 0x2bec00;
    const RETURN: u32 = 0x2bd800;
    let code = [
        0xb1c00a, N, 0xb1c20e, N, 0x80001a, 0xcf8200, 0x880040, 0xc361e2, 0x890042, 0xc361e2, RETURN, N, // c_direct: a0 = 5; a1 = 7; call direct; *(long*)0x40 = a0; *(long*)0x42 = a1; return
        0xb1c00a, N, 0xb1c20e, N, 0xb1c406, N, 0x800010, 0xcf8200, RETURN, N, // c_after: a0 = 5; a1 = 7; a2 = 3; call after; return
        0xb1c00a, N, 0xb1c20e, N, 0x800018, 0xcf8200, RETURN, N, // c_store: a0 = 5; a1 = 7; call store; return
        0x80000c, 0xcf8200, RETURN, N, // direct: call ext; return
        0x880060, 0xc361e2, 0xb1d042, 0x31d144, 0x800004, 0xcf8200, RETURN, N, // after: *(long*)0x60 = a0; a0 = a1 || a1 = a2; call ext; return
        RETURN, N, // ext: return
        0x31d800, N, 0xa00002, 0xc36225, RETURN, N, // load: a0 = *(long*)r0; a1 = *(long*)(r0+2); return
        0x880060, 0xc361e2, 0x890062, 0xc361e2, RETURN, N, // store: *(long*)0x60 = a0; *(long*)0x62 = a1; return
        0xb1d042, RETURN, // second: a0 = a1; return
    ];
    let c = raw_functions_with(
        &code,
        &[
            "0x0-0xc=c_direct",
            "0xc-0x16=c_after",
            "0x16-0x1e=c_store",
            "0x1e-0x22=direct",
            "0x22-0x2a=after",
            "0x2a-0x2c=ext",
            "0x2c-0x32=load",
            "0x32-0x38=store",
            "0x38-0x3a=second",
        ],
        &["prototype ext double ext(double x)"],
    );
    for line in ["double direct(double a0)", "double after(unsigned long a0,double a1)"] {
        assert!(c.lines().any(|l| l.split(" // warn:").next() == Some(line)), "{line}\n{c}");
    }
    // Both halves of the constant and of the result.
    for text in ["direct(BITS_DOUBLE(CONCAT44(7,5)))", "after(5,BITS_DOUBLE(CONCAT44(3,7)))", "xunknown8 load("] {
        assert!(c.contains(text), "{text}\n{c}");
    }
    // The caller keeps the result as bits. An assignment would convert the number.
    let bits = [".from = direct(", "DOUBLE_BITS(direct("];
    assert!(bits.iter().any(|text| c.contains(text)), "{c}");
    // Nothing takes these whole.
    for text in ["void store(unsigned long a0,unsigned long a1)", "store(5,7)", " second(unsigned long a0,unsigned long a1)"] {
        assert!(c.contains(text), "{text}\n{c}");
    }
}

#[test]
fn a_flag_test_does_not_turn_a_scratch_long_into_a_result() {
    const N: u32 = 0x2bec00;
    const RETURN: u32 = 0x2bd800;
    const TEST: u32 = 0xeb0c92; // a1 |= a1
    let code = [
        0xa00002, 0xc36225, N, N, 0x930c02, N, TEST, N, RETURN, N, // a0 += *(long*)(r0+2) through a1
        0x31d800, N, 0xa00002, 0xc36225, N, N, TEST, N, RETURN, N, // return both loaded longs
    ];
    let c = raw_functions(&code, &["0x0-0xa=sum", "0xa-0x14=pair"]);
    for start in ["unsigned long sum(", "xunknown8 pair("] {
        assert!(c.lines().any(|l| l.starts_with(start)), "{start}\n{c}");
    }
}

#[test]
fn a_test_can_forward_the_upper_call_result_but_an_add_consumes_it() {
    const N: u32 = 0x2bec00;
    const RETURN: u32 = 0x2bd800;
    const TEST: u32 = 0xeb0c92; // a1 |= a1
    let c = raw_functions_with(
        &[
            RETURN, N, // ext
            0xbffffe, 0xcf8203, TEST, N, RETURN, N, // call ext; test a1; return
            0xbffff8, 0xcf8203, 0x930c02, N, TEST, N, RETURN, N, // call ext; a0 += a1; test a1; return
        ],
        &["0x0-0x2=ext", "0x2-0x8=tested", "0x8-0x10=consumed"],
        &["prototype ext double ext(double x)"],
    );
    for signature in ["double tested(double ", "unsigned long consumed(double "] {
        let (_, body) = c.split_once(signature).unwrap_or_else(|| panic!("{signature}\n{c}"));
        let body = body.split_once("\n}").unwrap().0;
        assert_eq!(body.matches("ext(").count(), 1, "{body}");
        assert!(body.lines().any(|l| l.contains(" = ext(") || l.contains("return ext(")), "{body}");
    }
}

#[test]
fn a_long_that_the_function_uses_itself_is_no_upper_half_of_a_result() {
    const N: u32 = 0x2bec00;
    const RETURN: u32 = 0x2bd800;
    let code = [
        0xa00002, 0xc36225, N, N, 0x930c02, N, RETURN, N, // sum: a1 = *(long*)(r0+2); a0 += a1; return
        0xa00002, 0xc36225, N, N, 0x890062, 0xc361e2, 0xb1c00a, N, RETURN, N, // stored: a1 = ..; *(long*)0x62 = a1; a0 = 5; return
        0xa00002, 0xc36225, N, N, 0xb1d042, N, RETURN, N, // moved: a1 = ..; a0 = a1; return
        0x31d800, N, 0xa00002, 0xc36225, N, N, RETURN, N, // pair: a0 = *(long*)r0; a1 = *(long*)(r0+2); return
        RETURN, N, // ext: return
        0xbffffe, 0xcf8203, 0xb19200, N, N, N, RETURN, N, // mixed: call ext; a1h = 0; return
        0xbffff6, 0xcf8203, 0xb1d042, N, RETURN, N, // upper: call ext; a0 = a1; return
    ];
    let c = raw_functions_with(
        &code,
        &["0x0-0x8=sum", "0x8-0x12=stored", "0x12-0x1a=moved", "0x1a-0x22=pair", "0x22-0x24=ext", "0x24-0x2c=mixed", "0x2c-0x32=upper"],
        &["prototype ext double ext(double x)"],
    );
    for start in [
        "unsigned long sum(",
        "unsigned long stored(",
        "unsigned long moved(",
        "xunknown8 pair(",
        "xunknown8 mixed(double ",
        "unsigned long upper(double ",
    ] {
        assert!(c.lines().any(|l| l.starts_with(start)), "{start}\n{c}");
    }
}

/// `link(r7, -5); *(long*)0x64 = a0; *(long*)0x66 = a1`, then what `middle` does, and
/// `*(long*)0x60 = a1; *(long*)0x62 = a2; leave(r7); return`.
fn framed(registers: bool, middle: &[u32]) -> Vec<u32> {
    const N: u32 = 0x2bec00;
    let mut code = vec![0xbffffb, 0xc6029f, N, N];
    if registers {
        code.extend([0x880064, 0xc361e2, 0x890066, 0xc361e2]);
    }
    code.extend(middle);
    code.extend([N, N, 0x890060, 0xc361e2, 0x8a0062, 0xc361e2, N, N, 0x2c580e, N, 0x2bd800, N]);
    code
}

/// `a1 = *(long*)(r7+4); a2 = *(long*)(r7+6)`, the four words behind the return address.
const STACK_LONGS: [u32; 4] = [0xa70004, 0xc36225, 0xa70006, 0xc36229];

/// The frame pointer may still be in flight at entry, so each word is read through a
/// pointer. The two longs leave `a2` alone, which cannot hold a third of 64 bits.
#[test]
fn a_wide_argument_read_through_the_frame_is_a_parameter_that_calls_pass() {
    const N: u32 = 0x2bec00;
    let callee = framed(true, &STACK_LONGS);
    // link(r7, -5); push(a1); push(a0); call callee; leave(r7); return
    let mut code = vec![0xbffffb, 0xc6029f, N, N, 0xb03782, 0x303780, 0x800006, 0xcf8200, 0x2c580e, N, 0x2bd800, N];
    let (start, end) = (code.len(), code.len() + callee.len());
    code.extend(callee);
    let c = raw_functions(&code, &[&format!("{start:#x}-{end:#x}=wide"), &format!("0x0-{start:#x}=sender")]);
    let body = |name: &str| c.split_once(&format!("void {name}(")).unwrap_or_else(|| panic!("{c}")).1.split_once("\n}").unwrap().0;
    let wide = body("wide");
    assert!(wide.starts_with("unsigned long a0,unsigned long a1,undefined8 a2)"), "{c}");
    // Each word has its place in the parameter. A `char` is a word there.
    for address in ["&a2;", "&((char *)&a2)[1];", "&((char *)&a2)[2];", "&((char *)&a2)[3];"] {
        assert_eq!(wide.lines().filter(|line| line.ends_with(address)).count(), 1, "{address}: {c}");
    }
    // The caller reads the longs it pushed: a0 below a1. Each word was stored alone.
    let sender = body("sender");
    let stored = |value: &str| {
        let line = sender.lines().find(|line| line.trim().starts_with('*') && line.ends_with(&format!(" = {value};")));
        line.unwrap_or_else(|| panic!("{value}: {c}")).trim().split_once(" = ").unwrap().0
    };
    let [w0, _, w2, _] = ["a0", "a1", "a2", "a3"].map(stored);
    let [low, high] = [w0, w2].map(|word| word.strip_prefix("*(int *)").unwrap_or_else(|| panic!("{word}: {c}")));
    let argument = format!("CONCAT44((unsigned long)*{high},(unsigned long)*{low}));");
    let call = sender.find("wide(").unwrap_or_else(|| panic!("{c}"));
    assert!(sender[call..].lines().next().unwrap().ends_with(&argument), "{argument}: {c}");
    assert!(sender.find(&format!("{w0} = a0;")).unwrap() < call, "{c}");
    // Neither the entry sp nor a bare stack address has a value in C.
    assert!(!c.contains("Register0") && !c.contains("Stack0"), "{c}");
}

/// `*r7 = &y` beside the loads of `y`: the address of the first word is that of all four.
#[test]
fn a_wide_argument_whose_address_is_kept_is_still_a_parameter() {
    let keep = [0x800004, 0xc04e94, 0x3141ca, 0x2bec00]; // r5 == r7+4; *r7 = r5
    let code = framed(true, &[&keep[..], &STACK_LONGS].concat());
    let c = raw_functions(&code, &[&format!("0x0-{:#x}=keeper", code.len())]);
    assert!(c.contains("void keeper(unsigned long a0,unsigned long a1,undefined8 a2)"), "{c}");
    assert!(!c.contains("Stack0") && !c.contains("Register0"), "{c}");
}

/// The body also stores the `a2` it was given, so a fourth long is left for the stack.
#[test]
fn a_long_behind_three_others_is_a_parameter() {
    let code = framed(true, &STACK_LONGS[..2]);
    let c = raw_functions(&code, &[&format!("0x0-{:#x}=fourth", code.len())]);
    assert!(c.contains("void fourth(unsigned long a0,unsigned long a1,unsigned long a2,unsigned long a3)"), "{c}");
    assert!(c.contains("&a3;") && c.contains("&((char *)&a3)[1];") && !c.contains("Stack0"), "{c}");
}

/// ccarm passes the last named argument of a variadic function in memory, although
/// `a0l` is free, and `va_start` is `&last + 1`.
#[test]
fn an_address_behind_a_word_that_belongs_in_a_register_starts_the_unnamed_arguments() {
    const N: u32 = 0x2bec00;
    // push(0x1234); call report; return, without taking the word off
    let mut code = vec![N, N, N, N, 0x8f1234, 0xcb0006, 0x800006, 0xcf8200, 0x2bd800, N, N, N];
    let start = code.len();
    // link(r7, -5); r5 == r7+5; *r7 = r5; a0l = *(r7+4); *0x60 = a0l; leave(r7); return
    code.extend([0xbffffb, 0xc6029f, N, N, 0x800005, 0xc04e94, 0x3141ca, N, 0xa70004, 0xc36240, N, N]);
    code.extend(move_word(false, false, 0, 0x60));
    code.extend([N, N, 0x2c580e, N, 0x2bd800, N]);
    let end = code.len();
    let c = raw_functions(&code, &[&format!("{start:#x}-{end:#x}=report"), &format!("0x0-{start:#x}=sender")]);
    let list = c.lines().find(|line| line.contains(" report(") && line.ends_with(')')).unwrap_or_else(|| panic!("{c}"));
    assert!(list.ends_with(" a0,...)") && list.matches(',').count() == 1, "{c}");
    assert!(c.contains("(&a0 + 1)") && !c.contains("Stack0") && !c.contains("Register0"), "{c}");
    // The call passes the named word, and says that there can be others.
    assert!(c.contains("  report(0x1234);"), "{c}");
    assert!(c.contains("Unnamed arguments of this call are not recovered"), "{c}");
}

/// The C of `caller`, and of the variadic `report(a0, ...)` behind it, which the caller
/// reaches with [`REPORT`].
fn calls_report(caller: &[u32]) -> String {
    const N: u32 = 0x2bec00;
    let mut code = caller.to_vec();
    code.resize(0x60, N);
    code.extend([0xbffffb, 0xc6029f, N, N, 0x800005, 0xc04e94, 0x3141ca, N, 0xa70004, 0xc36240, N, N]);
    code.extend(move_word(false, false, 0, 0x60));
    code.extend([N, N, 0x2c580e, N, 0x2bd800, N]);
    let functions = [format!("0x60-{:#x}=report", code.len()), format!("0x0-{:#x}=sender", caller.len())];
    raw_functions(&code, &[&functions[0], &functions[1]])
}

/// `caller` with each 0 as a call of `report`, which is relative.
fn sender(caller: &[u32]) -> String {
    // Nothing of an earlier function is still in flight behind these.
    let mut code = vec![0x2bec00; 8];
    for &word in caller {
        if word == 0 {
            let distance = 0x60 - code.len() as u32;
            code.extend([0x800000 | distance, 0xcf8200]);
        } else {
            code.push(word);
        }
    }
    let c = calls_report(&code);
    let from = c.find(" sender(").unwrap_or_else(|| panic!("{c}"));
    c[from..].to_string()
}

/// A caller takes all stack arguments off at once behind the call, so it counts them.
#[test]
fn a_call_passes_the_unnamed_words_that_its_caller_pushes_and_takes_off() {
    const N: u32 = 0x2bec00;
    let push = |word: u32| [0x8f0000 | word, 0xcb0006];
    let drop = |words: u32| [0x2c3000 | words << 1, N];
    let end = [0x2bd800, N];
    let format = push(0x1234);
    for (name, code, call) in [
        ("none", [&format[..], &[0], &drop(1), &end].concat(), "report(0x1234);"),
        ("one", [&push(7)[..], &format, &[0], &drop(2), &end].concat(), "report(0x1234,7);"),
        ("later", [&push(7)[..], &format, &[0, N, N], &drop(2), &end].concat(), "report(0x1234,7);"),
        ("more", [&push(9)[..], &push(8), &push(7), &format, &[0], &drop(4), &end].concat(), "report(0x1234,7,8,9);"),
        // push(r2) saves it, and pop(r2) puts it back.
        ("saved", [&[0x302704, N][..], &push(7), &format, &[0], &drop(2), &[0x302604, N], &end].concat(), "report(0x1234,7);"),
        ("again", [&push(7)[..], &format, &[0], &drop(2), &format, &[0], &drop(1), &end].concat(), "report(0x1234,7);"),
    ] {
        let c = sender(&code);
        assert!(c.contains(call) && !c.contains("Unnamed arguments"), "{name}: {c}");
        assert_eq!(c.matches("report(0x1234").count(), code.iter().filter(|&&word| word == 0).count(), "{name}: {c}");
    }
    // One push of a long is two words, in the order they have in memory: push(a0).
    let c = sender(&[&push(7)[..], &[0x303780, N], &format, &[0], &drop(4), &end].concat());
    let call = c.lines().find(|line| line.contains("report(0x1234,")).unwrap_or_else(|| panic!("{c}"));
    assert!(call.ends_with(",7);") && call.matches(',').count() == 3 && !c.contains("Unnamed arguments"), "{c}");
    // if (eq1) push(7); else push(8): another value, but the same word.
    let either = [&[0x281c18, N][..], &push(8), &[0x2b0020, N], &push(7), &format, &[0], &drop(2), &end].concat();
    let c = sender(&either);
    let call = c.lines().find(|line| line.contains("report(0x1234,")).unwrap_or_else(|| panic!("{c}"));
    assert!(call.matches(',').count() == 1 && !c.contains("Unnamed arguments"), "{c}");
    // A decimal 40000 would be a long, and take two words.
    let c = sender(&[&push(40000)[..], &format, &[0], &drop(2), &end].concat());
    assert!(c.contains("report(0x1234,40000U);"), "{c}");
}

/// `sp` moves, but not over words pushed for this call alone.
#[test]
fn a_call_passes_no_unnamed_word_without_a_proof() {
    const N: u32 = 0x2bec00;
    let push = |word: u32| [0x8f0000 | word, 0xcb0006];
    let drop = |words: u32| [0x2c3000 | (words & 0xff) << 1, N];
    let end = [0x2bd800, N];
    let format = push(0x1234);
    for (name, code, calls) in [
        // The first pop takes the format off, and the second a saved word.
        ("popped", [&[0x302704, N][..], &format, &[0, 0x302604, N, 0x302604, N], &end].concat(), 1),
        // Both calls' words go at once.
        ("deferred", [&push(7)[..], &format, &[0], &push(8), &format, &[0], &drop(4), &end].concat(), 2),
        // Two words for locals, sp == sp-2, go together with the format.
        ("locals", [&drop(0xfe)[..], &format, &[0], &drop(3), &end].concat(), 1),
        // sp = *0x70 is still in flight when sp == sp+2 follows.
        ("late", [&push(7)[..], &format, &[0, 0x8f0070, 0xc262ee], &drop(2), &end].concat(), 1),
        // if (eq1) skip push(7): the word is there on one way only.
        ("branch", [&[0x281c10, N][..], &push(7), &format, &[0], &drop(2), &end].concat(), 1),
        ("more", [&format[..], &[0], &drop(2), &end].concat(), 1),
    ] {
        let c = sender(&code);
        assert_eq!(c.matches("Unnamed arguments of this call are not recovered").count(), calls, "{name}: {c}");
        let passed: Vec<_> = c.lines().take_while(|line| !line.starts_with('}')).filter(|line| line.contains("  report(")).collect();
        assert!(passed.len() == calls && passed.iter().all(|call| !call.contains(',') && !call.contains("report()")), "{name}: {c}");
    }
}

/// Nothing here shows a parameter the convention would put there.
#[test]
fn a_stack_word_that_is_no_proven_argument_adds_no_parameter() {
    const N: u32 = 0x2bec00;
    let store = [0x880004, 0xc3619e, N, N]; // *(long*)(r7+4) = a0
    let keep = [0x800005, 0xc04e94, 0x3141ca, N]; // r5 == r7+5; *r7 = r5
    for (name, code, list) in [
        // Two unused accumulators would have held the 64 bits.
        ("spare", framed(false, &STACK_LONGS), "void"),
        // a2 would have held the long. The body sets it to 0.
        ("single", framed(true, &[STACK_LONGS[0], STACK_LONGS[1], 0xb1c400, N]), "unsigned long a0,unsigned long a1"),
        ("written", framed(true, &[&store[..], &STACK_LONGS].concat()), "unsigned long a0,unsigned long a1"),
        ("kept", framed(true, &[&keep[..], &STACK_LONGS].concat()), "unsigned long a0,unsigned long a1"),
        // *r7 = r7+8: unnamed arguments, or the address of another named one.
        ("either", framed(true, &[&[0x800008, 0xc04e94, 0x3141ca, N], &STACK_LONGS[..]].concat()), "unsigned long a0,unsigned long a1"),
        // pop(a1); *(long*)0x60 = a1; return: the address the caller saved.
        ("popped", vec![0x303382, N, N, N, 0x890060, 0xc361e2, 0x2bd800, N], "void"),
    ] {
        let c = raw_functions(&code, &[&format!("0x0-{:#x}={name}", code.len())]);
        assert!(c.lines().any(|line| line.ends_with(&format!(" {name}({list})"))
            || line.contains(&format!(" {name}({list}) //"))), "{name}: {c}");
    }
}

#[test]
fn independent_raw_code_and_data_keep_word_sizes_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let code = dir.path().join("program.bin");
    let data = dir.path().join("values.bin");
    // a0l = *0x46; (ext)0x46 = a0l; return. All three spaces use word 0x46.
    let words = [0xb80046u32, 0xc36240, 0x900000, 0xccc11a, 0x2bd800, 0x2bec00];
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes().into_iter().take(3)).collect();
    std::fs::write(&code, bytes).unwrap();
    for word in [0x1234u16, 0xabcd] {
        std::fs::write(&data, word.to_le_bytes()).unwrap();
        for mode in ["r", "rw"] {
            let bank = format!("DATA:0x46:{mode}:{}", data.display());
            let (c, err, rc) = common::run_kuna(&[
                "decompile", code.to_str().unwrap(), "0x46", "--addr", "--raw-image",
                "--target", "Carmel:LE:24:default", "--base", "0x46", "--raw-region", &bank,
                "--option", "readonly", "on",
            ]);
            assert_eq!(rc, 0, "{err}");
            let folded = format!("ext_write(0x046,0x{word:x});");
            assert_eq!(c.contains(&folded), mode == "r", "{c}");
            if mode == "rw" {
                assert!(c.contains("dat_46") && c.contains("ext_write(0x046,"), "{c}");
            }
        }
    }
}

#[test]
fn raw_project_initializers_come_only_from_mapped_data_words() {
    let dir = tempfile::tempdir().unwrap();
    let code = dir.path().join("program.bin");
    let data = dir.path().join("values.bin");
    let bytes: Vec<u8> = PORT_CODE[..6].iter().flatten().flat_map(|w| w.to_le_bytes().into_iter().take(3)).collect();
    std::fs::write(&code, bytes).unwrap();
    let raw = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x46", "--addr", "0x46", "--option", "readonly", "off"];
    for (mode, base, value) in [("r", 0x46, 0x1234u16), ("rw", 0x46, 0xabcd), ("r", 0x47, 0xbeef)] {
        std::fs::write(&data, value.to_le_bytes()).unwrap();
        let bank = format!("DATA:{base:#x}:{mode}:{}", data.display());
        let (out, _) = export(&code, &[&raw[..], &["--raw-region", &bank]].concat());
        let c = std::fs::read_to_string(out.path().join("program.bin.c")).unwrap();
        let initial = if base == 0x46 {
            format!(" = {value:#x};")
        } else {
            "; /* initial value is not in the image */".to_owned()
        };
        let h = std::fs::read_to_string(out.path().join("program.bin.h")).unwrap();
        assert!(h.contains("extern volatile unsigned int dat_46;"), "{h}");
        assert!(c.contains(&format!("volatile unsigned int dat_46 _at(0x46){initial}")), "{c}");
        let value = c.split_once("ext_write(0x046,").unwrap().1.split_once(')').unwrap().0;
        assert!(value == "dat_46" || c.contains(&format!("{value} = dat_46;")), "{c}");
    }
}
