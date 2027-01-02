//! `--option carmelc tasking`: what one function takes for granted about another.
use std::sync::OnceLock;

use crate::common;

/// `r0` or `a` points to a word, `a0l` or `b` is a new value for it, `a1l` or `d` a second one.
struct Function { name: &'static str, at: usize, words: &'static str, prototype: &'static str }

const fn f(name: &'static str, at: usize, words: &'static str, prototype: &'static str) -> Function {
    Function { name, at, words, prototype }
}

const FUNCTIONS: [Function; 35] = [
    // a0l = *r0; return, and the same one issue later
    f("reader", 0x0, "00a4b1 00d82b", "int reader(int *a)"),
    f("late_reader", 0x2, "00ec2b 00ec2b 00a4b1 00d82b", "int late_reader(int *a)"),
    // return {5}, with *r0 = a0l in the last slot
    f("setter", 0x6, "0ad82b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 005031 00ec2b", "void setter(int *a,int b)"),
    // call reader {3}, with *r0 = a0l in the last slot
    f("young", 0x12, "763f2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 005031 00ec2b 00d82b 00ec2b", "int young(int *a,int b)"),
    // *r0 = a0l; call reader
    f("clean", 0x1c, "005031 00ec2b 103f2b 00ec2b 00d82b 00ec2b", "int clean(int *a,int b)"),
    // call late_reader {3}, with the store in the last slot
    f("late", 0x22, "063f2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 005031 00ec2b 00d82b 00ec2b", "int late(int *a,int b)"),
    // *r0 = a0l; callabs(a1)
    f("pointer", 0x2c, "005031 00ec2b 00ec2b 00ec2b 10cb2b 00ec2b 00d82b 00ec2b", "int pointer(int *a,int b,int (*g)(int *))"),
    // r3 = r0; call setter; a0l = *r3, and the same one issue later
    f("behind", 0x34, "6634b0 c0382c 803e2b 00ec2b 06a4b1 663030 00d82b 00ec2b", "int behind(int *a,int b)"),
    f("late_behind", 0x3c, "6634b0 c0382c 403e2b 00ec2b 00ec2b 00ec2b 06a4b1 663030 00d82b 00ec2b", "int late_behind(int *a,int b)"),
    // call reader {3}, with r0 = *r4 in the last slot
    f("moved", 0x46, "d63d2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 082831 00ec2b 00d82b 00ec2b", "int moved(int *a,int **b)"),
    // a0l = a0l + a1l, called with ecfg = 13 only
    f("sum", 0x68, "020292 00d82b", "int sum(int *a,int b,int c,int d)"),
    f("limited", 0x6a, "0d0080 0043c6 00ec2b 00ec2b d03f2b 00ec2b 000080 0043c6 00d82b 00ec2b", "int limited(int *a,int b,int c,int d)"),
    // the sum twice, called with ecfg = 13 and with ecfg = 0
    f("twice", 0x74, "020292 020212 00d82b 00ec2b", "int twice(int *a,int b,int c,int d)"),
    f("twice_limited", 0x78, "0d0080 0043c6 00ec2b 00ec2b c03f2b 00ec2b 000080 0043c6 00d82b 00ec2b", "int twice_limited(int *a,int b,int c,int d)"),
    f("twice_plain", 0x82, "903f2b 00ec2b 00d82b 00ec2b", "int twice_plain(int *a,int b,int c,int d)"),
    // no caller
    f("alone", 0x86, "020212 00ec2b 005031 00ec2b 00d82b 00ec2b", "int alone(int *a,int b,int c,int d)"),
    // push(a0l); push(est); a0l = *r0; a0l = a0l + a1l; *r0 = a0l; pop(est); pop(a0l); iret
    f("handler", 0x8c, "6027b0 422730 00a4b1 020212 005031 00ec2b 4226b0 602630 10d82b 00ec2b", "void handler(int *a,int b,int c,int d)"),
    // rep(a0h) block { callabs(a3) {3}, r0 = r3 in the last slot; r3 += 1; .. }
    f("each", 0x96, "6634b0 863730 40d3b1 02ab31 c0382c 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 90902a 00ec2b 36cb2b 00ec2b \
        00ec2b 00ec2b 00ec2b 00ec2b 06382c 00ec2b e6382c 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b \
        8633b0 663030 00d82b 00ec2b", "void each(int *a,void (*g)(int *),unsigned int n)"),
    // return {5}, with (ext)0x46 = 0x1234 in the third slot and *r0 = a0l in the last
    f("ports", 0xba, "0ad82b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 341280 1801cc 00ec2b 00ec2b 005031 00ec2b", "void ports(int *a,int b)"),
    // rep(3) block { a0l += 10; .. }
    f("ten", 0xc6, "38032a 00ec2b 0a008f 212191 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b \
        00d82b 00ec2b", "int ten(int *a,int b)"),
    // rep(2) block { call ten; .. }
    f("twice_ten", 0xd8, "50022a 00ec2b 663f2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b \
        00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00d82b 00ec2b", "int twice_ten(int *a,int b)"),
    // rep(2) block { .. rep(3) block { a0l += 10; .. } .. }
    f("nested", 0xf0, "90022a 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 38032a 00ec2b 0a008f 212191 00ec2b 00ec2b \
        00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b \
        00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00d82b 00ec2b", "int nested(int *a,int b)"),
    // rep(4) block { push(lc); .. pop(a0h); a0l = a0l + a0h; .. }
    f("counted", 0x118, "80042a 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b c82730 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b \
        702630 00ec2b 00ec2b 00ec2b 100212 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b \
        00ec2b 00ec2b 00d82b 00ec2b", "int counted(int *a,int b)"),
    // push(ecfg); push(est); ecfg = 0; pop(est); pop(ecfg), called with ecfg = 13 in front of sum
    f("saves", 0x13c, "4027b0 422730 000080 0043c6 00ec2b 00ec2b 4226b0 402630 00d82b 00ec2b", "void saves(void)"),
    f("over_saves", 0x146, "0d0080 0043c6 00ec2b 00ec2b 903f2b 00ec2b e0382b 00ec2b 000080 0043c6 00d82b 00ec2b", "int over_saves(int *a,int b,int c,int d)"),
    // callabs(a1) {3}, with *r0 = a0l in the last slot
    f("young_pointer", 0x162, "16cb2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 005031 00ec2b 00d82b 00ec2b", "int young_pointer(int *a,int b,int (*g)(int *))"),
    f("empty_irq", 0x170, "10d82b 00ec2b", "void empty_irq(void)"),
    f("delayed_irq", 0x178, "16d82b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b", "void delayed_irq(void)"),
    f("slot_irq", 0x180, "12d82b 00ec2b 005031 00ec2b", "void slot_irq(void)"),
    f("other_table", 0x188, "10d82b 00ec2b", "void other_table(void)"),
    f("with_arg", 0x190, "10d82b 00ec2b", "void with_arg(int n)"),
    // goto dispatch {3} ends just before adjacent_irq, not in it.
    f("tail_vector", 0x198, "100080 0098cf 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b", "void tail_vector(void)"),
    f("adjacent_irq", 0x1a0, "16d82b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b 00ec2b", "void adjacent_irq(void)"),
    f("dispatch", 0x1a8, "080080 0082cf 00d82b 00ec2b", "void dispatch(void)"),
    f("called_irq", 0x1b0, "10d82b 00ec2b", "void called_irq(void)"),
];

/// The project header and C of all functions in one dialect.
fn export(dialect: &str) -> (String, String) {
    let (header, c, _) = export_with(dialect, &[]);
    (header, c)
}

/// The same with more directives, and what the export said on stderr.
fn export_with(dialect: &str, asserts: &[&str]) -> (String, String, String) {
    export_modes(dialect, asserts, false)
}

fn export_modes(dialect: &str, asserts: &[&str], dynamic: bool) -> (String, String, String) {
    let mut bytes = vec![0u8; 3 * 0x1b2];
    for function in &FUNCTIONS {
        let words: String = function.words.split_whitespace().collect();
        for (i, pair) in words.as_bytes().chunks(2).enumerate() {
            bytes[3 * function.at + i] = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
        }
    }
    // What lies between is a row of returns.
    for word in bytes.chunks_mut(3).filter(|word| *word == [0, 0, 0]) { word.copy_from_slice(&[0, 0xd8, 0x2b]); }
    let file = common::scratch_file("carmel-contract", "bin");
    std::fs::write(&file, &bytes).unwrap();
    let out = tempfile::tempdir().unwrap();
    let mut argv: Vec<String> = [
        "decompile-project", file.to_str().unwrap(), "-o", out.path().to_str().unwrap(), "--raw-image", "--target",
        "Carmel:LE:24:default", "--base", "0", "--assert-strict", "--option", "carmelc", dialect, "--option", "protoorder", "cycles",
    ].map(String::from).to_vec();
    for Function { name, at, words, prototype } in &FUNCTIONS {
        let end = at + words.split_whitespace().count();
        argv.extend([
            "--define-function".into(), format!("{at:#x}-{end:#x}={name}"), "--addr".into(), format!("{at:#x}"),
            "--assert".into(), format!("prototype {name} {prototype}"),
        ]);
    }
    if dynamic { argv.extend(["--option", "carmeldynamicecfg", "on"].map(String::from)); }
    argv.extend(asserts.iter().flat_map(|spec| ["--assert".to_string(), spec.to_string()]));
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let (stdout, stderr, status) = common::run_kuna(&argv);
    assert_eq!(status, 0, "{stderr}\n{stdout}");
    let image = file.file_name().unwrap().to_str().unwrap();
    let read = |ext: &str| std::fs::read_to_string(out.path().join(format!("{image}.{ext}"))).unwrap();
    let texts = (read("h"), read("c"), stderr);
    std::fs::remove_file(&file).unwrap();
    texts
}

fn tasking() -> &'static (String, String) {
    static TEXT: OnceLock<(String, String)> = OnceLock::new();
    TEXT.get_or_init(|| export("tasking"))
}

fn portable() -> &'static (String, String) {
    static TEXT: OnceLock<(String, String)> = OnceLock::new();
    TEXT.get_or_init(|| export("portable"))
}

/// The signature with its remarks, and the body.
fn text<'c>(c: &'c str, name: &str) -> &'c str {
    let (_, c) = c.split_once(&format!("// Function: {name} ")).unwrap_or_else(|| panic!("no {name}: {c}"));
    let start = c.find(&format!(" {name}(")).unwrap();
    c[start..].split_once("\n}\n").unwrap().0
}

#[test]
fn only_empty_vectors_in_a_stated_table_use_the_interrupt_epilogue() {
    let assertions = ["entry-register empty_irq intbase 0", "entry-register delayed_irq intbase 0",
        "entry-register slot_irq intbase 0", "entry-register other_table intbase 1", "entry-register with_arg intbase 0",
        "entry-register adjacent_irq intbase 0", "entry-register called_irq intbase 0"];
    let (header, c, _) = export_with("tasking", &assertions);
    for (name, number) in [("empty_irq", 46), ("delayed_irq", 47), ("adjacent_irq", 52)] {
        let declaration = format!("void _interrupt({number}) {name}(void)");
        assert!(header.contains(&declaration) && c.contains(&declaration), "{declaration}: {}", text(&c, name));
        let body = text(&c, name);
        assert!(!body.contains("_enable") && !body.contains("insideException") && !body.contains("Interrupt return"), "{body}");
        assert!(text(&tasking().1, name).contains("insideException"));
    }
    assert_eq!(c.matches("_interrupt(").count(), 3);
    assert!(text(&c, "tail_vector").contains("dispatch("));
    assert!(text(&c, "dispatch").contains("called_irq("));
    assert!(text(&c, "called_irq").contains("insideException"));
    assert!(text(&c, "slot_irq").contains("insideException"));
    let (header, c, _) = export_with("portable", &assertions);
    assert!(!header.contains("_interrupt(") && !c.contains("_interrupt("));
    assert!(text(&c, "empty_irq").contains("insideException"));
}

/// The one-issue-old store or pointer reaches a reader in its first issue.
#[test]
fn an_old_word_that_is_read_stays_explicit_on_both_sides() {
    let c = &tasking().1;
    for (name, words) in [
        ("reader", ["pendingYoungN", "pendingP0"]), ("young", ["pendingYoungN = 1;", "pendingYoungA = a;"]),
        ("setter", ["pendingYoungN = 1;", "pendingYoungA = a;"]), ("behind", ["if ((pendingYoungN", "pendingYoungN = 0;"]),
        ("moved", ["pendingP0 = 1;", "pendingR0 = "]),
    ] {
        let c = text(c, name);
        assert!(words.iter().all(|word| c.contains(word)) && c.contains("Pipeline:"), "{name}: {c}");
    }
}

/// The reader above finds zeros from every other caller, a known one and one through a pointer.
#[test]
fn another_caller_of_an_explicit_function_leaves_nothing_queued() {
    let c = &tasking().1;
    for (name, call) in [("clean", "reader(a)"), ("pointer", ")g)(")] {
        let body = text(c, name).split_once("\n{\n").unwrap().1;
        let (before, after) = body.split_once(call).unwrap_or_else(|| panic!("{name}: {body}"));
        assert!(before.contains("*a = b;") && !before.contains("pending"), "{name}: {body}");
        // `setter` leaves a store on its way, but the contract holds for all that a pointer names.
        assert!(!after.contains("pending"), "{name}: {body}");
    }
    // What it leaves itself is zero again.
    assert!(text(c, "reader").contains("pendingYoungN = 0;"), "{c}");
}

/// The callee could read the word before the store. No one knows it, so the function says so.
#[test]
fn a_store_on_its_way_at_a_call_through_a_pointer_is_marked() {
    let c = &tasking().1;
    let mark = "calls an unknown function while a store can be on its way. This C lands it first.";
    let young = text(c, "young_pointer");
    assert!(young.contains(mark) && young.find("*a = b;").unwrap() < young.find(")g)(").unwrap(), "{young}");
    assert!(!text(c, "pointer").contains("on its way"), "{c}");
}

#[test]
fn a_store_that_lands_first_needs_no_queue() {
    let c = &tasking().1;
    for name in ["late", "late_reader"] {
        assert!(!text(c, name).contains("pending") && !text(c, name).contains("Pipeline:"), "{name}: {c}");
    }
    assert!(text(c, "late").contains("*a = b;"), "{c}");
    let (header, portable) = portable();
    for name in ["late", "late_reader", "clean"] {
        assert!(text(portable, name).contains("pendingReadyN"), "{name}: {portable}");
    }
    assert!(!portable.contains("Pipeline:") && !header.contains("What this C assumes at every call"), "{header}");
    assert!(tasking().0.contains("What this C assumes at every call"));
}

/// Each write is there once, the port first as on the chip.
#[test]
fn writes_that_land_at_a_return_keep_their_order() {
    let c = text(&tasking().1, "ports");
    let port = c.find("ext_write(0x046,0x1234);").unwrap_or_else(|| panic!("{c}"));
    let store = c.find("*a = b;").unwrap_or_else(|| panic!("{c}"));
    assert!(port < store && c.matches("ext_write").count() == 1 && c.matches("*a =").count() == 1, "{c}");
}

/// `over_saves` too calls `sum` with 13: `saves` puts back what it found.
#[test]
fn a_mode_comes_from_the_callers() {
    let c = &tasking().1;
    let sum = text(c, "sum");
    assert!(sum.contains("every known caller sets ecfg = 0xd at entry") && sum.contains("0x7fff") && !sum.contains("ecfg &"), "{sum}");
    let twice = text(c, "twice");
    assert!(twice.contains("ecfg & 4") && !twice.contains("at entry"), "{twice}");
    let alone = text(c, "alone");
    assert!(alone.contains("assumes ecfg = 0 at entry") && !alone.contains("0x7fff"), "{alone}");
    // It interrupts code in any mode.
    let handler = text(c, "handler");
    assert!(handler.contains("ecfg & 4") && !handler.contains("at entry"), "{handler}");
    for name in ["limited", "twice_limited"] {
        let c = text(c, name);
        assert!(c.contains("ecfg = 0xd;") && c.contains("ecfg = 0;"), "{name}: {c}");
    }
}

#[test]
fn runtime_arithmetic_mode_includes_entries_with_one_known_caller_mode() {
    let (header, c, _) = export_modes("tasking", &[], true);
    assert!(header.contains("Read ecfg at entry") && !header.contains("ecfg = 0 and pacfg"));
    for name in ["alone", "sum", "twice", "handler"] {
        let body = text(&c, name);
        assert!(body.contains("ecfg & 4") && !body.contains("sets ecfg"), "{body}");
    }
    let (_, c, _) = export_modes("tasking", &["entry-register alone ecfg 0"], true);
    let body = text(&c, "alone");
    assert!(!body.contains("ecfg &") && !body.contains("0x7fff"), "{body}");
}

/// `sum`, `twice` and `saves` have a caller that passes 13, so 0 is no value of theirs.
#[test]
fn a_mode_stated_for_every_function_yields_to_the_callers() {
    for dialect in ["tasking", "portable"] {
        let (header, c, stderr) = export_with(dialect, &["entry-register * ecfg 0"]);
        assert!(header.contains("at the entry of every function: ecfg = 0"), "{dialect}: {header}");
        assert!(
            stderr.contains("not applied to 3 functions whose known callers pass another value: 0x68 (0xd), 0x74 (0xd), 0x13c (0xd)\n"),
            "{dialect}: {stderr}"
        );
        let [sum, twice, alone] = ["sum", "twice", "alone"].map(|name| text(&c, name));
        assert!(sum.contains("0x7fff") && twice.contains("ecfg"), "{dialect}: {sum}\n{twice}");
        assert!(!alone.contains("ecfg") && !alone.contains("0x7fff"), "{dialect}: {alone}");
        // A true statement holds everywhere, and nothing is said.
        let (_, _, stderr) = export_with(dialect, &["entry-register * pacfg 0"]);
        assert!(!stderr.contains("not applied"), "{dialect}: {stderr}");
    }
}

/// Its level and registers are the function's own, whatever the caller has open.
#[test]
fn a_hardware_loop_leaves_no_state_behind() {
    let c = &tasking().1;
    for name in ["ten", "twice_ten", "nested"] {
        let c = text(c, name);
        assert!(c.contains("while") && !["lsa", "lea", "lc", "pstatus"].iter().any(|word| c.contains(word)), "{name}: {c}");
    }
    // Code that names the registers keeps them.
    let counted = text(c, "counted");
    assert!(counted.contains("lc = 4;") && counted.contains("lsa"), "{counted}");
}

#[test]
fn a_loop_around_an_unknown_call_is_a_loop() {
    let c = text(&tasking().1, "each");
    assert!(c.contains("g)(a);") && c.contains("while") && !c.contains("lsa") && !c.contains("pstatus"), "{c}");
    let c = text(&portable().1, "each");
    assert!(c.contains("lsa)()"), "{c}");
}
