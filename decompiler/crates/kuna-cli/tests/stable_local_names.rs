//! A `name`/`type` directive renames the local it names and no other.
//!
//! The directive is read against the first decompile and applied by a second,
//! which used to number the locals from scratch: the renamed local took no
//! number, so every later one moved down (`name v6 x` printed the old `v7` as
//! `v6`), and a second directive naming `v6` reached the wrong variable.
//!
//! Fixture: `kuna-analysis/tests/fixtures/stablenames_x86_64` (source beside
//! it), whose `mix` prints thirteen numbered locals, and the static glibc
//! `mcount_x86_64`, whose `handle_intel.constprop.0` keeps many same-width
//! temporaries at one instruction. Every case runs on both surfaces: the text
//! one drives `decomp_dbg` through a console script, `--json` runs in-process.

use std::collections::BTreeSet;

use crate::common;

/// The C of `mix` under `directives`, after checking that every directive
/// applied and both surfaces printed the same C.
fn decompile(directives: &[&str]) -> String {
    decompile_with(&[], directives)
}

/// [`decompile`] with `extra` command-line arguments.
fn decompile_with(extra: &[&str], directives: &[&str]) -> String {
    decompile_in("stablenames_x86_64", "mix", extra, directives)
}

/// [`decompile`] of `function` in `fixture`.
fn decompile_in(fixture: &str, function: &str, extra: &[&str], directives: &[&str]) -> String {
    let binary = common::fixture(fixture);
    let mut args = vec!["decompile", binary.as_str(), function];
    args.extend(extra);
    for directive in directives {
        args.extend(["--assert", directive]);
    }
    let (text, stderr, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "{directives:?}: {stderr}");
    assert!(!stderr.contains("rejected"), "{directives:?}: {stderr}");
    args.push("--json");
    let (doc, stderr, _) = common::run_kuna(&args);
    let parsed: serde_json::Value =
        serde_json::from_str(&doc).unwrap_or_else(|e| panic!("{e}: {stderr}\n{doc}"));
    let json = parsed
        .pointer("/functions/0/code")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| panic!("no code: {stderr}\n{doc}"));
    assert_eq!(text.trim_end(), json.trim_end(), "{directives:?}: the two surfaces disagree");
    text
}

/// `code` with each `(from, to)` identifier swapped, as a sorted list of
/// lines (declarations are printed in name order, so a rename reorders them).
fn lines_renamed(code: &str, renames: &[(&str, &str)]) -> Vec<String> {
    let mut lines: Vec<String> = code
        .lines()
        .map(|line| {
            regex::Regex::new(r"\b[A-Za-z_][A-Za-z0-9_]*\b")
                .unwrap()
                .replace_all(line, |m: &regex::Captures| {
                    let word = &m[0];
                    renames
                        .iter()
                        .find(|(from, _)| *from == word)
                        .map_or(word, |(_, to)| *to)
                        .to_string()
                })
                .into_owned()
        })
        .collect();
    lines.sort();
    lines
}

/// The names `code` declares locals under.
fn declared(code: &str) -> BTreeSet<String> {
    let decl = regex::Regex::new(r"(?m)^  [^ ].*?([A-Za-z_][A-Za-z0-9_]*)( \[[0-9]+\])?; // ").unwrap();
    decl.captures_iter(code).map(|c| c[1].to_string()).collect()
}

/// Renaming leaves the C exactly as it was apart from the renamed names.
fn renames_only(directives: &[&str], renames: &[(&str, &str)]) {
    renames_only_with(&[], directives, renames);
}

fn renames_only_with(extra: &[&str], directives: &[&str], renames: &[(&str, &str)]) {
    renames_only_in("stablenames_x86_64", "mix", extra, directives, renames);
}

fn renames_only_in(fixture: &str, function: &str, extra: &[&str], directives: &[&str], renames: &[(&str, &str)]) {
    let plain = decompile_in(fixture, function, extra, &[]);
    let renamed = decompile_in(fixture, function, extra, directives);
    assert_eq!(
        lines_renamed(&renamed, renames),
        lines_renamed(&plain, &[]),
        "{directives:?} renamed more than {renames:?}:\n{plain}\n---\n{renamed}"
    );
}

#[test]
fn the_fixture_numbers_thirteen_locals() {
    let names = declared(&decompile(&[]));
    let expected: BTreeSet<String> = (1..=13).map(|i| format!("v{i}")).collect();
    assert_eq!(names, expected);
}

#[test]
fn renaming_a_middle_local_keeps_every_other_number() {
    renames_only(&["name v6 vowels"], &[("vowels", "v6")]);
}

#[test]
fn renaming_the_first_local_keeps_every_other_number() {
    renames_only(&["name v1 c"], &[("c", "v1")]);
}

/// `v13` is two values the analysis merged in one register; the rename names
/// the variable once, under one declaration.
#[test]
fn renaming_the_last_local_keeps_every_other_number() {
    renames_only(&["name v13 acc"], &[("acc", "v13")]);
}

#[test]
fn two_renames_keep_every_other_number() {
    renames_only(&["name v6 vowels", "name v11 digits"], &[("vowels", "v6"), ("digits", "v11")]);
}

#[test]
fn renaming_an_argument_keeps_every_local_number() {
    renames_only(&["name a1 n"], &[("n", "a1")]);
}

#[test]
fn renaming_back_to_the_printed_name_changes_nothing() {
    assert_eq!(decompile(&["name v6 t", "name t v6"]), decompile(&[]));
}

/// `v7` is taken, so the local printed as `v7` takes a number past the last;
/// the number `v4` left stays unused, and nothing else moves.
#[test]
fn renaming_onto_another_locals_number_gives_that_local_a_new_one() {
    renames_only(&["name v4 v7"], &[("v7", "v4"), ("v14", "v7")]);
    renames_only(&["name v1 c", "name v6 v9"], &[("c", "v1"), ("v9", "v6"), ("v14", "v9")]);
}

/// A name-only rename names the whole printed variable: `v5` spans three
/// registers and used to split, leaving a part behind as a new `v14`;
/// `v7` used to come back retyped `unsigned long` with a cast at its compare.
#[test]
fn a_rename_neither_splits_nor_retypes_the_variable() {
    renames_only(&["name v5 hash"], &[("hash", "v5")]);
    renames_only(&["name v7 best"], &[("best", "v7")]);
}

/// Two such renames in one batch, and a rename of a renamed local.
#[test]
fn successive_renames_name_the_whole_variable() {
    renames_only(&["name v5 hash", "name v7 best"], &[("hash", "v5"), ("best", "v7")]);
    renames_only(&["name v5 hash", "name hash h"], &[("h", "v5")]);
}

/// The console carries a rename across every later decompile: one rename per
/// decompile, the second naming a local by the number the first left alone.
#[test]
fn console_renames_survive_later_decompiles() {
    let script = "load function mix\ndecompile\nprint C\nrename v5 hash\ndecompile\nprint C\n\
                  rename v7 best\ndecompile\nprint C\nrename hash h\ndecompile\nprint C";
    let out = console(script);
    let printed: Vec<&str> = out
        .split(" mix(")
        .skip(1)
        .map(|block| block.find("\n}\n").map_or(block, |end| &block[..end + 2]))
        .collect();
    assert_eq!(printed.len(), 4, "{out}");
    let plain = format!(" mix({}", printed[0]);
    let steps: [&[(&str, &str)]; 3] =
        [&[("hash", "v5")], &[("hash", "v5"), ("best", "v7")], &[("h", "v5"), ("best", "v7")]];
    for (step, renames) in printed[1..].iter().zip(steps) {
        let code = format!(" mix({step}");
        assert_eq!(lines_renamed(&code, renames), lines_renamed(&plain, &[]), "{renames:?}:\n{plain}\n---\n{code}");
    }
}

/// Drive `decomp_dbg` with `script` on the fixture.
fn console(script: &str) -> String {
    console_in("stablenames_x86_64", script)
}

/// [`console`] on another fixture.
fn console_in(fixture: &str, script: &str) -> String {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let engine = std::env::var_os("KUNA_DECOMP_DBG").map(std::path::PathBuf::from).unwrap_or_else(|| {
        std::path::Path::new(env!("CARGO_BIN_EXE_kuna")).parent().unwrap().join("decomp_dbg")
    });
    let specs = std::env::var_os("SLEIGHHOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| common::repo_root().join("specs"));
    let mut child = Command::new(engine)
        .arg("-s")
        .arg(specs)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run console");
    let script = format!(
        "load file \"{}\"\nread symbols\n{script}\nquit\n",
        common::fixture(fixture)
    );
    child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// Under Ghidra names the register locals read `iVar6` and the stack array
/// still reads `v4`; both keep their numbers.
#[test]
fn ghidra_names_keep_their_numbers() {
    renames_only_with(&["--option", "namestyle", "ghidra"], &["name iVar6 vowels"], &[("vowels", "iVar6")]);
}

/// Distinct locals hold temporaries of one width defined by one instruction,
/// so a temporary is identified by the operation that defines it: keyed by
/// its instruction alone, `name v5 x` printed the old `v3` as `v8`, so a
/// second rename naming `v3` reached another local than the one shown.
#[test]
fn locals_sharing_temporaries_at_an_instruction_keep_their_numbers() {
    let function = "handle_intel.constprop.0";
    renames_only_in("mcount_x86_64", function, &[], &["name v5 x"], &[("x", "v5")]);
    renames_only_in("mcount_x86_64", function, &[], &["name v5 x", "name v3 y"], &[("x", "v5"), ("y", "v3")]);
}

/// A retype that changes which storage the analysis merges keeps every
/// printed number.
#[test]
fn a_retype_that_changes_merging_keeps_every_number() {
    let plain = declared(&decompile(&[]));
    assert_eq!(declared(&decompile(&["type v8 unsigned long"])), plain);
}

/// Retyping leaves the C as it was apart from the retyped declaration
/// (`decl`: as retyped, as printed before) and the `casts` at its uses.
fn retypes_only_in(
    fixture: &str,
    function: &str,
    directives: &[&str],
    renames: &[(&str, &str)],
    decl: (&str, &str),
    casts: &[&str],
) {
    let plain = decompile_in(fixture, function, &[], &[]);
    let retyped = decompile_in(fixture, function, &[], directives);
    assert!(retyped.contains(decl.0), "{directives:?}:\n{retyped}");
    let uncast = |code: &str| casts.iter().fold(code.to_string(), |code, cast| code.replace(cast, ""));
    assert_eq!(
        lines_renamed(&uncast(&retyped.replacen(decl.0, decl.1, 1)), renames),
        lines_renamed(&uncast(&plain), &[]),
        "{directives:?} changed more than the declaration and its casts:\n{plain}\n---\n{retyped}"
    );
}

/// A retype that keeps a local's width types the whole printed variable:
/// `type v5 unsigned long` used to split `v5`'s `rax` part off as a new
/// `v14`, `type v13 long` merged `v12` and `v5` differently and added a
/// `v14`, and in `handle_intel` `type v6 unsigned long` and `type v12 int` each
/// added a local.
#[test]
fn a_same_width_retype_types_the_whole_variable() {
    retypes_only_in(
        "stablenames_x86_64",
        "mix",
        &["type v5 unsigned long"],
        &[],
        ("  unsigned long v5;", "  long v5;"),
        &["(unsigned long)", "(long)"],
    );
    retypes_only_in("stablenames_x86_64", "mix", &["type v13 long"], &[], ("  long v13;", "  unsigned long v13;"), &[]);
    retypes_only_in("stablenames_x86_64", "mix", &["type v8 unsigned long"], &[], ("  unsigned long v8;", "  long v8;"), &[]);
    let function = "handle_intel.constprop.0";
    retypes_only_in("mcount_x86_64", function, &["type v6 unsigned long"], &[], ("  unsigned long v6;", "  long v6;"), &[]);
    retypes_only_in("mcount_x86_64", function, &["type v12 int"], &[], ("  int v12;", "  unsigned int v12;"), &["(unsigned int)"]);
}

/// The page's order: name a local, then retype it under the new name.
#[test]
fn a_rename_then_a_retype_types_the_whole_variable() {
    retypes_only_in(
        "stablenames_x86_64",
        "mix",
        &["name v5 hash", "type hash unsigned long hash"],
        &[("hash", "v5")],
        ("  unsigned long hash;", "  long hash;"),
        &["(unsigned long)", "(long)"],
    );
}

/// The console carries a retype across every later decompile, also once the
/// retyped local is renamed.
#[test]
fn console_retypes_survive_later_decompiles() {
    let script = "load function mix\ndecompile\nprint C\nretype v5 unsigned long\ndecompile\nprint C\n\
                  decompile\nprint C\nrename v5 hash\ndecompile\nprint C";
    let out = console(script);
    let printed: Vec<String> = out
        .split(" mix(")
        .skip(1)
        .map(|block| format!(" mix({}", block.find("\n}\n").map_or(block, |end| &block[..end + 2])))
        .collect();
    assert_eq!(printed.len(), 4, "{out}");
    let uncast = |code: &str| code.replace("(uint8)", "").replace("(int8)", "");
    let plain = lines_renamed(&uncast(&printed[0]), &[]);
    for (code, decl, renames) in [
        (&printed[1], "  uint8 v5;", &[][..]),
        (&printed[2], "  uint8 v5;", &[][..]),
        (&printed[3], "  uint8 hash;", &[("hash", "v5")][..]),
    ] {
        assert!(code.contains(decl), "{decl}:\n{code}");
        let code = uncast(&code.replacen(decl, &decl.replace("uint8", "int8"), 1));
        assert_eq!(lines_renamed(&code, renames), plain, "{decl}:\n{}\n---\n{code}", printed[0]);
    }
}

/// A retype to a pointer to a structure still drives type inference, which
/// is what prints the fields read through it.
#[test]
fn a_structure_pointer_retype_prints_fields() {
    let fixture = "globalpointee_gcc_O2_x86_64";
    let typedef = "typedef struct rec { int a; short b; short pad; long x; long y; int c; } rec;";
    let code = decompile_in(fixture, "r_rec", &[], &[typedef, "type v3 rec *"]);
    assert!(code.contains("  rec *v3;") && code.contains("v1 = v3->b;"), "{code}");
    assert_eq!(declared(&code), declared(&decompile_in(fixture, "r_rec", &[], &[])));
}

/// Such a retype types every definition of the variable: under `typemerge on`,
/// `name_len`'s `v1` holds either call's result, and the type used to reach only one of them,
/// splitting the other off as `char *v2`.
#[test]
fn a_structure_pointer_retype_keeps_the_variable_whole() {
    let fixture = "callrettype_gcc_O2_x86_64";
    let typedef = "typedef struct S { long f0; long f1; } S;";
    let merged = ["--option", "typemerge", "on"];
    let code = decompile_in(fixture, "name_len", &merged, &[typedef, "type v1 S *"]);
    assert_eq!(declared(&code), declared(&decompile_in(fixture, "name_len", &merged, &[])), "{code}");
    assert_eq!(code.matches("v1 = (S *)").count(), 2, "{code}");
}

/// The retyped variable keeps the name a directive pins on it while the type
/// reshapes the code around it: `walk`'s pointer is found by its lock once the
/// first decompile's keys miss it (it printed as `v3`), and `squeeze`'s stays
/// declared where the reshaped loop could inline it (it vanished).
#[test]
fn a_structure_pointer_retype_keeps_its_name() {
    let fixture = "retypeptr_x86_64";
    let typedef = "typedef struct S { long a; long b; } S;";
    for (function, directive, decl) in
        [("walk", "type v2 S *v2", "  S *v2;"), ("walk", "type v2 S *", "  S *v2;"), ("squeeze", "type v2 S *v2", "  S *v2;")]
    {
        // forstep mid: wide folds walk's pointer copy into a for update when untyped, dropping v2
        let mid = ["--option", "forstep", "mid"];
        let code = decompile_in(fixture, function, &mid, &[typedef, directive]);
        assert!(code.contains(decl), "{function} {directive}:\n{code}");
        assert_eq!(declared(&code), declared(&decompile_in(fixture, function, &mid, &[])), "{code}");
    }
}

/// The type is locked only on what the variable's own operations define:
/// `mix`'s `v10` points into the stack buffer `v4`, and a lock that also
/// took varnodes of the same storage and instruction re-laid the frame
/// around the pointer, losing `v4`.
#[test]
fn a_structure_pointer_retype_locks_only_the_variable() {
    let typedef = "typedef struct S { long a; long b; int c; int d; char *e; long f[4]; } S;";
    let code = decompile(&[typedef, "type v10 S *v10"]);
    assert!(code.contains("  S *v10;"), "{code}");
    assert_eq!(declared(&code), declared(&decompile(&[])), "{code}");
}

/// A retype to a pointer to a structure that fits inside the stack array the
/// local points into keeps the local while inference re-lays the frame around
/// it. On ARM32 and PowerPC32 the re-laid frame turned the local's definition
/// into a copy, which was propagated into its readers: the C printed
/// `consume(&v4)` over the new `Probe v4` and the directive was refused as
/// `nothing is declared as \`v1\` after it`. A union and an array pointer
/// re-lay it alike; a pointer retype that does not reach inference is the
/// control.
#[test]
fn a_structure_pointer_retype_into_the_frame_keeps_the_local() {
    let probe = "typedef struct Probe { unsigned a,b,c,d; };";
    let object = regex::Regex::new(r"(?m)^  Probe (v[0-9]+); // stack - 0x[0-9a-f]+$").unwrap();
    for (fixture, local, storage) in [("retypestackptr_arm_le32", "v1", "r4"), ("retypestackptr_ppc32", "v2", "r29")] {
        for (directive, name) in [(format!("type {local} struct Probe *"), local), (format!("type {local} struct Probe *kept_pointer"), "kept_pointer")] {
            let code = decompile_in(fixture, "probe", &["--assert-strict"], &[probe, &directive]);
            assert!(code.contains(&format!("  Probe *{name}; // {storage}\n")), "{fixture} {directive}:\n{code}");
            let record = &object.captures(&code).unwrap_or_else(|| panic!("{fixture} {directive}: no record:\n{code}"))[1];
            assert!(code.contains(&format!("  {name} = &{record};\n")), "{fixture} {directive}:\n{code}");
            assert_eq!(code.matches(&format!("({name});")).count(), 4, "{fixture} {directive}:\n{code}");
            assert!(!code.contains(&format!("(&{record});")), "{fixture} {directive}:\n{code}");
        }
        for (directives, decl) in [
            (vec!["typedef union U { int a; short b; };".to_string(), format!("type {local} union U *")], format!("  U *{local}; // {storage}\n")),
            (vec![format!("type {local} char (*)[4]")], format!("  char (*{local})[4]; // {storage}\n")),
        ] {
            let directives: Vec<&str> = directives.iter().map(String::as_str).collect();
            let code = decompile_in(fixture, "probe", &["--assert-strict"], &directives);
            assert!(code.contains(&decl) && code.contains(&format!("  {local} = &")), "{fixture} {directives:?}:\n{code}");
            assert_eq!(code.matches(&format!("({local});")).count(), 4, "{fixture} {directives:?}:\n{code}");
        }
        let plain = decompile_in(fixture, "probe", &["--assert-strict"], &[]);
        let code = decompile_in(fixture, "probe", &["--assert-strict"], &[&format!("type {local} unsigned *")]);
        let uncast = code.replace("unsigned int *", "int *").replace("(int *)", "");
        assert_eq!(lines_renamed(&uncast, &[]), lines_renamed(&plain, &[]), "{fixture}:\n{plain}\n---\n{code}");
    }
}

/// A record the width of one element can describe the pointer's view
/// without breaking up the array that a second directive names.
#[test]
fn a_pointer_to_one_element_keeps_the_stack_array() {
    let sized = "typedef struct Sized { int field; } Sized;";
    for (fixture, pointer, array) in [("retypestackptr_arm_le32", "v1", "v2"), ("retypestackptr_ppc32", "v2", "v1")] {
        let plain = decompile_in(fixture, "probe", &["--assert-strict"], &[]);
        let retype = format!("type {pointer} struct Sized *");
        let rename = format!("name {array} frame");
        for directives in [[sized, &retype, &rename], [sized, &rename, &retype]] {
            let code = decompile_in(fixture, "probe", &["--assert-strict"], &directives);
            assert!(code.contains(&format!("  Sized *{pointer};")), "{fixture}:\n{code}");
            assert!(code.contains(&format!("  {pointer} = (Sized *)&frame[1];")), "{fixture}:\n{code}");
            let uncast = code.replace("(Sized *)", "").replace("Sized *", "int *");
            assert_eq!(lines_renamed(&uncast, &[("frame", array)]), lines_renamed(&plain, &[]), "{fixture}:\n{code}");
        }
    }
}

/// Even at the same width, two fields describe a new layout. No
/// fragment of the old array can take the name of the whole array.
#[test]
fn a_record_with_two_fields_can_still_split_the_array() {
    let pair = "typedef struct Pair { short a; short b; } Pair;";
    for (fixture, pointer, array) in [("retypestackptr_arm_le32", "v1", "v2"), ("retypestackptr_ppc32", "v2", "v1")] {
        let retype = format!("type {pointer} struct Pair *");
        let rename = format!("name {array} frame");
        let binary = common::fixture(fixture);
        let mut args = vec!["decompile", &binary, "probe", "--assert", pair, "--assert", &retype, "--assert", &rename];
        let (_, stderr, status) = common::run_kuna(&args);
        assert_eq!(status, 1, "{fixture}: {stderr}");
        assert!(stderr.contains("nothing is declared as `frame`"), "{fixture}: {stderr}");
        args.push("--json");
        let (doc, _, status) = common::run_kuna(&args);
        assert_eq!(status, 1, "{fixture}: {doc}");
        let parsed: serde_json::Value = serde_json::from_str(&doc).unwrap();
        assert_eq!(parsed["assertions"][1]["status"], "applied");
        assert_eq!(parsed["assertions"][2]["status"], "rejected");
        let code = parsed["functions"][0]["code"].as_str().unwrap();
        assert!(code.contains(".a = 0;") && code.contains(".b = 0;") && !code.contains("frame"), "{fixture}:\n{code}");
    }
}

/// A pointer to a structure declared without a body states no extent, so the
/// frame is laid out by the pointee the local was printed with: the default
/// one-byte range it added split `probe`'s stack array on ARM32 and PowerPC32,
/// the copy that held the address was propagated away, and the directive was
/// refused (`nothing is declared as \`v1\` after it`, `int *v3; // r4` printed
/// in its place). `choose`'s `char *` points at two elements of the array its
/// `memset` states, and the retype keeps that array whole. The type still
/// reaches type inference, which carries it to `walk`'s parameters.
#[test]
fn an_incomplete_structure_pointer_retype_keeps_the_local() {
    for (fixture, local, storage) in [("retypestackptr_arm_le32", "v1", "r4"), ("retypestackptr_ppc32", "v2", "r29")] {
        let plain = decompile_in(fixture, "probe", &["--assert-strict"], &[]);
        assert!(plain.contains(&format!("  int *{local}; // {storage}\n")), "{fixture}:\n{plain}");
        for (directive, name) in [(format!("type {local} struct Opaque *"), local), (format!("type {local} struct Opaque *kept"), "kept")] {
            let code = decompile_in(fixture, "probe", &["--assert-strict"], &["typedef struct Opaque;", &directive]);
            let decl = format!("  Opaque *{name}; // {storage}\n");
            assert!(code.contains(&decl), "{fixture} {directive}:\n{code}");
            assert_eq!(code.matches(&format!("({name});")).count(), 4, "{fixture} {directive}:\n{code}");
            let uncast = code.replacen(&decl, &format!("  int *{name}; // {storage}\n"), 1).replace("(Opaque *)", "");
            assert_eq!(lines_renamed(&uncast, &[(name, local)]), lines_renamed(&plain, &[]), "{fixture} {directive}:\n{plain}\n---\n{code}");
        }
        let (code, rows) = outcomes(fixture, "probe", &["typedef struct Opaque;", "type v99 struct Opaque *"]);
        assert_eq!(rows[1], ("rejected".to_string(), Some("No symbol named: v99".to_string())), "{fixture}");
        assert_eq!(code.trim_end(), plain.trim_end(), "{fixture}");
    }
    let plain = decompile_in("retypestackchoose_arm_le32", "choose", &["--assert-strict"], &[]);
    assert!(plain.contains("  char v2 [52]; //"), "{plain}");
    let directives = ["typedef struct Opaque;", "type v1 struct Opaque *"];
    let code = decompile_in("retypestackchoose_arm_le32", "choose", &["--assert-strict"], &directives);
    let uncast = code.replace("  Opaque *v1; // r4\n", "  char *v1; // r4\n").replace("(Opaque *)", "");
    assert_eq!(lines_renamed(&uncast, &[]), lines_renamed(&plain, &[]), "{plain}\n---\n{code}");
    let code = decompile_in("retypeptr_x86_64", "walk", &[], &["typedef struct Opaque;", "type v2 struct Opaque *"]);
    assert!(code.contains("  Opaque *v2;") && code.contains("walk(Opaque *a0,Opaque *a1)"), "{code}");
}

/// A retype to an enumeration also reaches type inference, which is what
/// names the constants the variable meets: applied after the merge alone,
/// `v1 = RUN` printed `v1 = 3`.
#[test]
fn an_enumeration_retype_names_its_constants() {
    let fixture = "retypeenum_x86_64";
    let state = "typedef enum state { IDLE = 0, RUN = 3, DONE = 9 } state;";
    let code = decompile_in(fixture, "step", &[], &[state, "type v1 state v1"]);
    for line in ["  state v1;", "v1 = IDLE;", "(v1 == RUN)", "v1 = DONE;"] {
        assert!(code.contains(line), "{line}:\n{code}");
    }
    assert_eq!(declared(&code), declared(&decompile_in(fixture, "step", &[], &[])), "{code}");
    let color = "typedef enum color { RED = 0, GREEN = 1, BLUE = 7 } color;";
    let code = decompile_in(fixture, "pick", &[], &[color, "type v2 color"]);
    for line in ["  color v2;", "v2 = RED;", "v2 = BLUE;", "v2 = GREEN;"] {
        assert!(code.contains(line), "{line}:\n{code}");
    }
}

/// A local the function only passes by address (an empty object's `this`) has no
/// instance to carry a retype to, so its Symbol takes the type: the retype
/// used to leave `char v1` in place while reporting itself applied. `rd` and
/// `rdn` also set the buffer first and return it. It prints read's `buf`
/// (`libcnames`); a retype keeps that name, and one that names the local by its
/// number gives it that name.
#[test]
fn an_address_only_local_takes_its_retype() {
    let code = decompile_in("cpp_mangled_x86_64", "main", &[], &["type v1 unsigned char v1"]);
    assert!(code.contains("  unsigned char v1; // stack - 0x11"), "{code}");
    let fixture = "retypeoutparam_x86_64";
    let e4 = "typedef enum E4 { E_ZERO = 0, E_ONE = 1 } E4;";
    for (function, directives, decl) in [
        ("rd", &["type v2 unsigned char v2"][..], "  unsigned char v2;"),
        ("rd", &["type v2 bool v2"][..], "  bool v2;"),
        ("rd", &["type v2 unsigned char"][..], "  unsigned char buf;"),
        ("rd", &["type buf unsigned char"][..], "  unsigned char buf;"),
        ("rd", &["name v2 ch", "type ch unsigned char ch"][..], "  unsigned char ch;"),
        ("rdn", &["type v1 int v1"][..], "  int v1;"),
        ("rdn", &[e4, "type v1 E4 v1"][..], "  E4 v1;"),
    ] {
        let code = decompile_in(fixture, function, &[], directives);
        assert!(code.contains(decl), "{function} {directives:?}:\n{code}");
    }
}

/// A variadic argument saved to its stack slot and read back whole and by
/// halves is one variable with the parameter it arrived in, and a retype
/// types the whole variable, not one of its halves.
#[test]
fn a_saved_argument_read_by_halves_is_retyped_whole() {
    let fixture = "retypehalves_x86_64";
    let plain = decompile_in(fixture, "control", &[], &[]);
    assert!(plain.contains("int control(int a0,int a1,unsigned long a2)"), "{plain}");
    let code = decompile_in(fixture, "control", &[], &["type a2 long"]);
    assert!(code.contains("int control(int a0,int a1,long a2)"), "{code}");
    assert!(!code.contains("unsigned long a2"), "{code}");
    assert_eq!(declared(&code), declared(&plain), "{code}");
}

/// A DWARF-named local takes a rename and a retype on both surfaces: the
/// console re-seeded the DWARF local over the Symbol the directive had
/// renamed, so the text surface kept printing `n`.
#[test]
fn a_dwarf_local_takes_its_rename_and_retype() {
    let fixture = "castsign_dwarf_gcc_O0_x86_64";
    for (directive, decl) in [("name n count", "  unsigned long count;"), ("type n long count", "  long count;")] {
        let code = decompile_in(fixture, "sign_of", &[], &[directive]);
        assert!(code.contains(decl), "{directive}:\n{code}");
    }
}

/// The `--json` outcome of each directive on `function`, after checking that
/// the text surface prints the same C and exits 1 only where one was undone.
fn outcomes(fixture: &str, function: &str, directives: &[&str]) -> (String, Vec<(String, Option<String>)>) {
    outcomes_of(&[&common::fixture(fixture), function], directives)
}

/// [`outcomes`] of the input and function `target` names.
fn outcomes_of(target: &[&str], directives: &[&str]) -> (String, Vec<(String, Option<String>)>) {
    let mut args = [&["decompile"], target].concat();
    for directive in directives {
        args.extend(["--assert", directive]);
    }
    let (text, text_stderr, status) = common::run_kuna(&args);
    args.push("--json");
    let (doc, stderr, _) = common::run_kuna(&args);
    let parsed: serde_json::Value = serde_json::from_str(&doc).unwrap_or_else(|e| panic!("{e}: {stderr}\n{doc}"));
    let code = parsed.pointer("/functions/0/code").and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
    assert_eq!(text.trim_end(), code.trim_end(), "{directives:?}");
    let undone = parsed["assertions"].as_array().is_some_and(|rows| rows.iter().any(|row| row["fatal"] == true));
    assert_eq!(status, i32::from(undone), "{directives:?}: {text_stderr}");
    let rows = parsed["assertions"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| (row["status"].as_str().unwrap_or_default().to_string(), row["detail"].as_str().map(str::to_string)))
                .collect()
        })
        .unwrap_or_default();
    (code, rows)
}

/// A rename the printer has to suffix, because the name already belongs to
/// another identifier (a function, a parameter, another renamed local), took
/// effect: it is applied, and says what it was printed as. The check that
/// reads the printed C finds the local by its declaration, so a parameter or
/// another local that merely carries the requested name proves nothing.
#[test]
fn a_suffixed_rename_is_applied_as_printed() {
    let applied_as = |name: &str| Some(format!("applied as `{name}`: `{}` is already another identifier here", name.trim_end_matches("_1")));
    for (directive, decl, printed) in [
        ("name v6 is_vowel", "  int is_vowel_1;", "is_vowel_1"),
        ("name v6 mix", "  int mix_1;", "mix_1"),
        ("name v6 a0", "  int a0_1;", "a0_1"),
    ] {
        let (code, rows) = outcomes("stablenames_x86_64", "mix", &[directive]);
        assert!(code.contains(decl), "{directive}:\n{code}");
        assert_eq!(rows, vec![("applied".to_string(), applied_as(printed))], "{directive}");
    }
    let (code, rows) = outcomes("stablenames_x86_64", "mix", &["name v6 dup", "name v7 dup"]);
    assert!(code.contains("  int dup_1; // r8d") && code.contains(" dup; // r9"), "{code}");
    assert_eq!(rows, vec![("applied".to_string(), applied_as("dup_1")), ("applied".to_string(), None)]);
}

/// A local the printer suffixed is edited by the name it shows: renamed,
/// renamed again and retyped by it, whether an earlier directive in the batch
/// gave it the name (`is_vowel_1` beside the function `is_vowel`, `a0_1`
/// beside the parameter, a stack array and a local only passed by address)
/// or two locals were given one name (`dup` and `dup_1`, each reaching the
/// local shown under it). These answered `No symbol named:` and `More than
/// one symbol named:`.
#[test]
fn a_suffixed_name_reaches_the_local_shown_under_it() {
    let code = decompile(&["name v6 is_vowel", "name is_vowel_1 vowels"]);
    assert!(code.contains("  int vowels; // r8d") && !code.contains("is_vowel_1"), "{code}");
    let code = decompile(&["name v6 is_vowel", "name is_vowel_1 vowels", "name vowels count"]);
    assert!(code.contains("  int count; // r8d"), "{code}");
    let code = decompile(&["name v6 is_vowel", "type is_vowel_1 unsigned int"]);
    assert!(code.contains("  unsigned int is_vowel_1; // r8d"), "{code}");
    let code = decompile(&["name v6 a0", "name a0_1 vowels"]);
    assert!(code.contains("  int vowels; // r8d") && code.contains("long mix(long a0,"), "{code}");
    let code = decompile(&["name v6 dup", "name v7 dup", "name dup_1 vowels"]);
    assert!(code.contains("  int vowels; // r8d") && code.contains(" dup; // r9"), "{code}");
    let code = decompile(&["name v6 dup", "name v7 dup", "name dup last"]);
    assert!(code.contains("  int dup; // r8d") && code.contains(" last; // r9"), "{code}");
    let code = decompile(&["name v4 mix", "name mix_1 buf"]);
    assert!(code.contains("  char buf [32]; // stack - 0x48"), "{code}");
    let code = decompile_in("retypeoutparam_x86_64", "rd", &[], &["name v2 read", "name read_1 ch"]);
    assert!(code.contains("  char ch; // stack - 0x1") && code.contains("read(0,&ch,1)"), "{code}");
}

/// Of two locals given one name whose storage overlaps (both in `eax`),
/// the print a directive reads declares the pair once, so it cannot say which
/// one the next decompile shows unsuffixed: a directive naming either is
/// rejected, in either order of the renames, and never reaches the other.
#[test]
fn a_shared_name_the_print_cannot_tell_apart_is_rejected() {
    for given in [["name v3 dup", "name v2 dup"], ["name v2 dup", "name v3 dup"]] {
        let plain = decompile_in("sharednames_x86_64", "sprint_status", &[], &given);
        assert!(plain.contains("  unsigned int dup; // eax") && plain.contains("  int dup_1; // eax"), "{given:?}:\n{plain}");
        for shown in ["dup", "dup_1"] {
            let directive = format!("name {shown} zzq");
            let (code, rows) = outcomes("sharednames_x86_64", "sprint_status", &[given[0], given[1], &directive]);
            assert_eq!(rows[2].0, "rejected", "{given:?} {directive}: {rows:?}");
            assert_eq!(code.trim_end(), plain.trim_end(), "{given:?} {directive}");
        }
    }
}

/// The console reads a suffixed name against the print of its last decompile:
/// of two locals a rename gave one name, `dup_1` and `dup` each reach the
/// local printed under it, also in the decompile after.
#[test]
fn console_suffixed_names_reach_their_locals() {
    let out = console(
        "load function mix\ndecompile\nrename v6 dup\nrename v7 dup\ndecompile\nprint C\n\
         rename dup_1 vowels\ndecompile\nprint C\nrename dup last\nretype vowels unsigned int\ndecompile\nprint C",
    );
    for refusal in ["No symbol", "More than one", "Rejected"] {
        assert!(!out.contains(refusal), "{refusal}:\n{out}");
    }
    let last = out.rsplit("print C").next().unwrap();
    assert!(last.contains("uint4 vowels; // r8d") && last.contains(" last; // r9"), "{last}");
}

/// A retype to a scalar the C could not show is refused before it applies, so
/// the C stays as it was: a narrower one for a local a call takes by address
/// (`format_pair(&v4,...)` over a one-byte `v4`), one over the return address
/// and one past the end of the stack. A structure, union or array states the
/// object's extent, so it may grow the local over the frame or narrow it.
#[test]
fn a_stack_retype_the_c_could_not_show_is_refused_before_it_applies() {
    let plain = decompile(&[]);
    let taken = "its address is taken, so the other bytes may be reached through it; an array or a \
                 structure states the extent of such a local";
    for (directive, reason) in [
        ("type v4 long", format!("Storage is 32 bytes, the stated type is 8 and {taken}")),
        ("type v4 unsigned char", format!("Storage is 32 bytes, the stated type is 1 and {taken}")),
    ] {
        let (code, rows) = outcomes("stablenames_x86_64", "mix", &[directive]);
        assert_eq!(rows, vec![("rejected".to_string(), Some(reason))], "{directive}");
        assert_eq!(code.trim_end(), plain.trim_end(), "{directive}");
    }
    for (directive, decl) in [
        ("type v4 unsigned char[32]", "  unsigned char v4 [32];"),
        ("type v4 char[64]", "  char v4 [64];"),
        ("type v4 char[16]", "  char v4 [16];"),
    ] {
        let code = decompile(&[directive]);
        assert!(code.contains(decl), "{directive}:\n{code}");
    }
    for (function, directive, reason) in [
        ("rdn", "type v1 long", "Storage is 4 bytes, the stated type is 8 and runs past the end of the stack"),
        ("rd", "type v2 char[4]", "Storage is 1 bytes, the stated type is 4 and runs past the end of the stack"),
    ] {
        let plain = decompile_in("retypeoutparam_x86_64", function, &[], &[]);
        let (code, rows) = outcomes("retypeoutparam_x86_64", function, &[directive]);
        assert_eq!(rows, vec![("rejected".to_string(), Some(reason.to_string()))], "{directive}");
        assert_eq!(code.trim_end(), plain.trim_end(), "{directive}");
    }
}

/// The declarations of a function's locals, `type name; // storage` each.
fn declarations(code: &str) -> Vec<&str> {
    code.lines().map(str::trim).filter(|line| line.contains("; // ")).collect()
}

/// A `type` can change a stack local's width. A wider scalar covers whole
/// neighbours and their uses become uses of its bytes; a narrower one leaves
/// the other bytes to locals of their own. Every byte the code writes or reads
/// stays in the C, at the offset the instructions use.
#[test]
fn a_scalar_of_another_width_resizes_a_stack_local() {
    let (code, rows) = outcomes("resizelocal_x86_64", "four", &["type v2 unsigned int"]);
    assert_eq!(rows, vec![("applied".to_string(), None)], "{code}");
    assert_eq!(declarations(&code), ["int v1; // stack - 0x10", "unsigned int v2; // stack - 0xc"], "{code}");
    for line in [
        "((unsigned char *)&v2)[3] = (unsigned char)a0;",
        "((unsigned char *)&v2)[3] += (unsigned char)v2;",
        "((unsigned char *)&v2)[2] ^= ((unsigned char *)&v2)[1];",
        "((unsigned char *)&v2)[1] += ((unsigned char *)&v2)[2];",
        "*(unsigned char *)&v2 -= ((unsigned char *)&v2)[3];",
    ] {
        assert!(code.contains(line), "{line}:\n{code}");
    }

    let (code, rows) = outcomes("resizelocal_x86_64", "split", &["type v5 unsigned char"]);
    assert_eq!(rows, vec![("applied".to_string(), None)], "{code}");
    assert_eq!(
        declarations(&code),
        [
            "unsigned char v5; // stack - 0x14",
            "unsigned int v6; // stack - 0xc",
            "unsigned char v7; // stack - 0x13",
            "unsigned short v8; // stack - 0x12",
            "unsigned int v9; // stack - 0x10",
        ],
        "{code}"
    );
    for line in ["v9 = 0;", "v8 = 0;", "v7 = 0;", "v5 = 0;", "v5 += (char)v6;", "v8 = v5 + v8;", "v9 = v8 ^ v9;", "v7 += 1;"] {
        assert!(code.contains(line), "{line}:\n{code}");
    }

    // A value no narrower access splits stays whole where the code uses it whole.
    let (code, rows) = outcomes("resizelocal_x86_64", "low", &["type v1 unsigned char"]);
    assert_eq!(rows, vec![("applied".to_string(), None)], "{code}");
    assert!(code.contains("unsigned char v1; // stack - 0x18"), "{code}");
    assert!(code.contains("CONCAT44(v6,CONCAT22(v5,CONCAT11(v4,v1)))"), "{code}");

    // Two words a call takes by address: the wider one is passed whole and in part.
    let (code, rows) = outcomes("resizelocal_x86_64", "taken", &["type v2 unsigned long"]);
    assert_eq!(rows, vec![("applied".to_string(), None)], "{code}");
    assert_eq!(declarations(&code), ["unsigned long v2; // stack - 0x10"], "{code}");
    assert!(code.contains("sink((long)&v2 + 4);") && code.contains("sink(&v2);"), "{code}");
}

/// A resize composes with the other directives of its batch in either order,
/// and a second one of the same local has the last word.
#[test]
fn a_resize_composes_with_the_rest_of_the_batch() {
    for batch in [
        ["type v2 unsigned int", "name v2 packed"],
        ["name v2 packed", "type packed unsigned int"],
    ] {
        let (code, rows) = outcomes("resizelocal_x86_64", "four", &batch);
        assert!(rows.iter().all(|(status, _)| status == "applied"), "{batch:?}: {rows:?}");
        assert!(code.contains("unsigned int packed; // stack - 0xc") && !code.contains(" v3"), "{batch:?}:\n{code}");
    }
    let (code, rows) = outcomes("resizelocal_x86_64", "four", &["type v2 unsigned short", "type v4 unsigned short"]);
    assert!(rows.iter().all(|(status, _)| status == "applied"), "{rows:?}");
    assert!(code.contains("unsigned short v2; // stack - 0xc") && code.contains("unsigned short v4; // stack - 0xa"), "{code}");
    let plain = decompile_in("resizelocal_x86_64", "four", &[], &[]);
    let (code, rows) = outcomes("resizelocal_x86_64", "four", &["type v2 unsigned int", "type v2 unsigned char"]);
    assert!(rows.iter().all(|(status, _)| status == "applied"), "{rows:?}");
    assert_eq!(code.trim_end(), plain.trim_end());
}

/// The console resizes against its last decompile: the locals a narrower type
/// left can be edited next, and a wider type may not take one that was.
#[test]
fn console_resizes_a_stack_local_between_decompiles() {
    let out = console_in(
        "resizelocal_x86_64",
        "load function split\ndecompile\nretype v5 unsigned char\ndecompile\nrename v7 count\nretype v9 int\n\
         decompile\nretype v5 unsigned short\nretype v8 unsigned int\nprint C",
    );
    assert!(out.contains("Storage is 1 bytes, the stated type is 2 and would cover `count`, which is already declared"), "{out}");
    assert!(out.contains("Storage is 2 bytes, the stated type is 4 and would cover `v9`, which is already declared"), "{out}");
    let last = out.rsplit("print C").next().unwrap();
    for declared in ["uint1 v5; // stack - 0x14", "uint1 count; // stack - 0x13", "uint2 v8; // stack - 0x12", "int4 v9; // stack - 0x10"] {
        assert!(last.contains(declared), "{declared}:\n{last}");
    }
}

/// A second type for a resized local, the way to correct a sign, has the last word: in one batch
/// and after a decompile, whether it repeats the width or gives another.
#[test]
fn a_resized_local_takes_another_type() {
    for (function, first, second) in [
        ("four", "v2 unsigned int", "v2 int"),
        ("four", "v2 unsigned int", "v2 unsigned int"),
        ("four", "v2 unsigned short", "v2 short"),
        ("four", "v2 unsigned int", "v2 float"),
        ("four", "v2 unsigned int", "v2 unsigned short"),
        ("split", "v5 unsigned char", "v5 signed char"),
        ("split", "v5 unsigned char", "v5 unsigned int"),
    ] {
        let directives = [format!("type {first}"), format!("type {second}")];
        let alone = outcomes("resizelocal_x86_64", function, &[&directives[1]]);
        let (code, rows) = outcomes("resizelocal_x86_64", function, &[&directives[0], &directives[1]]);
        assert!(rows.iter().all(|(status, _)| status == "applied"), "{directives:?}: {rows:?}");
        assert_eq!(code, alone.0, "{directives:?}");
        let print = |edits: &str| {
            let out = console_in("resizelocal_x86_64", &format!("load function {function}\ndecompile\n{edits}decompile\nprint C"));
            // Bytes a narrower second type gives back are new locals, with new numbers, which also
            // order the declarations.
            let local = first.split(' ').next().unwrap();
            let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
            let mut lines: Vec<String> = out.rsplit("print C").next().unwrap().lines().map(|line| line
                .split_inclusive(|c| !word(c))
                .map(|token| match token.trim_end_matches(|c| !word(c)) {
                    name if name != local && name.starts_with('v') && name[1..].parse::<u32>().is_ok() => token.replacen(name, "v", 1),
                    _ => token.to_string(),
                })
                .collect()).collect();
            lines.sort();
            lines
        };
        assert_eq!(
            print(&format!("retype {first}\ndecompile\nretype {second}\n")),
            print(&format!("retype {second}\n")),
            "{directives:?} across decompiles"
        );
    }
}

/// A resize that would take bytes another variable owns, or give up bytes a
/// pointer or an index reaches, is refused with the reason and changes nothing.
#[test]
fn a_resize_the_c_could_not_show_is_refused() {
    for (function, directives, reason) in [
        ("four", &["type v2 unsigned long"][..], "would cover a saved register, the return address or a call's arguments"),
        ("four", &["type v4 unsigned int"][..], "would cover a saved register, the return address or a call's arguments"),
        ("four", &["name v3 mid", "type v2 unsigned int"][..], "would cover `mid`, which another directive states"),
        ("four", &["type v2 unsigned int", "name v3 mid"][..], "`v3` is part of `v2` now, which an earlier directive gave 4 bytes"),
        ("split", &["type v1 unsigned int"][..], "Storage is 1 bytes, the stated type is 4, and only a stack local with a slot of its own can change its width"),
        ("taken", &["type v2 unsigned char"][..], "its address is taken, so the other bytes may be reached through it"),
        ("walk", &["type v1 unsigned int"][..], "its address is taken, so the other bytes may be reached through it"),
        ("walk", &["type v2 unsigned char"][..], "it indexes a buffer on the stack, whose extent comes from its value"),
    ] {
        let (code, rows) = outcomes("resizelocal_x86_64", function, directives);
        let (status, detail) = rows.last().unwrap();
        assert_eq!(status, "rejected", "{directives:?}: {rows:?}");
        assert!(detail.as_deref().is_some_and(|detail| detail.contains(reason)), "{directives:?}: {rows:?}");
        let before = outcomes("resizelocal_x86_64", function, &directives[..directives.len() - 1]).0;
        assert_eq!(code.trim_end(), before.trim_end(), "{directives:?}");
    }
}

/// The end a pointer walk stops at is named by the array it walks: a scalar over the array left
/// `&Stackfffffffc`, which nothing declares. An array of another element type names it too.
#[test]
fn a_scalar_over_an_array_walked_to_its_end_is_refused() {
    let plain = outcomes("resizewalk_i386", "bytesloop", &[]).0;
    assert!(plain.contains("&v4[2]"), "{plain}");
    let (code, rows) = outcomes("resizewalk_i386", "bytesloop", &["type v4 unsigned long long"]);
    let (status, detail) = &rows[0];
    assert_eq!(status, "rejected", "{rows:?}");
    assert!(detail.as_deref().is_some_and(|detail| detail.contains("walks this array to its end")), "{rows:?}");
    assert_eq!(code.trim_end(), plain.trim_end());
    let (code, rows) = outcomes("resizewalk_i386", "bytesloop", &["type v4 unsigned char[8]"]);
    assert_eq!(rows[0].0, "applied", "{rows:?}");
    assert!(code.contains("unsigned char v4 [8]; // stack - 0xc") && code.contains("&v4[8]"), "{code}");
}

/// An array that ends where the next local starts takes a scalar though that local's address is
/// passed: no pointer walks the array there. Where the code indexes it, the array after it would be
/// indexed from eight bytes before instead, so the scalar is refused.
#[test]
fn a_scalar_over_an_array_before_another_local_applies() {
    let plain = outcomes("resizenext_x86_64", "next", &[]).0;
    assert!(plain.contains("int v1 [2]; // stack - 0x18") && plain.contains("fill(&v2,8)"), "{plain}");
    let (code, rows) = outcomes("resizenext_x86_64", "next", &["type v1 unsigned long long"]);
    assert_eq!(rows[0].0, "applied", "{rows:?}");
    for line in ["unsigned long v1; // stack - 0x18", "*(int *)&v1 = a0;", "fill(&v1,4);", "fill(&v2,8);"] {
        assert!(code.contains(line), "`{line}`:\n{code}");
    }
    let plain = outcomes("resizenext_x86_64", "before", &[]).0;
    let (code, rows) = outcomes("resizenext_x86_64", "before", &["type v1 unsigned long long"]);
    assert!(rows[0].1.as_ref().unwrap().contains("would point into `v2`"), "{rows:?}");
    assert_eq!(code, plain);
}

/// A compiler folds the constant of an index into the stack address, which then lies in the local
/// before the array. A resize of that local holds where the index stays in the array; one that
/// would move the index, or take it out of the local it is into, is refused.
#[test]
fn a_resize_that_moves_an_index_is_refused() {
    let moved = |from: &str, to: &str| format!("With this width, the stack address used at 0x{from}{to}");
    for (function, directives, refused) in [
        ("folded", &["type v3 unsigned long long"][..], None),
        ("folded", &["type v3 unsigned short"], None),
        ("shifted", &["type v3 unsigned short"], Some(moved("401151", " would point into `v3` at stack - 0x2c rather than `v2` at stack - 0x28"))),
        ("shifted", &["type v3 unsigned char", "type v3 short"], Some(moved("401151", ""))),
        ("within", &["type v1 unsigned long long"], Some(moved("401192", " would point into `v2`"))),
    ] {
        let plain = outcomes("resizeindex_x86_64", function, &[]).0;
        let (code, rows) = outcomes("resizeindex_x86_64", function, directives);
        match refused {
            None => {
                assert_eq!(rows[0].0, "applied", "{directives:?}: {rows:?}");
                assert!(code.contains("*(short *)&v2[v1 * 2 + -4]"), "{directives:?}:\n{code}");
            }
            Some(why) => {
                assert!(rows.iter().all(|(status, detail)| status == "rejected" && detail.as_ref().unwrap().starts_with(&why)), "{why}: {rows:?}");
                assert_eq!(code, plain, "{directives:?}");
            }
        }
    }
}

/// The C declares `v1` of both functions over the eight bytes whose address it passes on, while its
/// Symbol ends where `v2` starts. A narrower type is refused by the declared width, and a resize of
/// `v2` by what it does to it.
#[test]
fn a_local_declared_wider_than_its_symbol_is_narrowed_from_there() {
    for (function, owned) in [("second", 1), ("halves", 4)] {
        let plain = outcomes("resizewide_x86_64", function, &[]).0;
        for ty in ["unsigned int", "int", "unsigned short", "unsigned char"] {
            let (code, rows) = outcomes("resizewide_x86_64", function, &[&format!("type v1 {ty}")]);
            let detail = rows[0].1.as_deref().unwrap_or_default();
            assert!(detail.starts_with(&format!("Storage is {owned} bytes, declared as 8, the stated type is ")), "{function} {ty}: {rows:?}");
            assert!(detail.contains("its address is taken"), "{function} {ty}: {rows:?}");
            assert_eq!(code, plain, "{function} {ty}");
        }
        let (code, rows) = outcomes("resizewide_x86_64", function, &["type v1 unsigned long"]);
        assert_eq!(rows[0].0, "applied", "{function}: {rows:?}");
        assert!(code.contains("  unsigned long v1; // stack") && !code.contains(" v2; // stack"), "{function}:\n{code}");
    }
    let plain = outcomes("resizewide_x86_64", "halves", &[]).0;
    let (code, rows) = outcomes("resizewide_x86_64", "halves", &["type v2 unsigned short"]);
    assert_eq!(rows[0].1.as_deref().map(|why| why.contains("With this width, `v1` at stack - 0x20 would change from 8 bytes to 4")), Some(true), "{rows:?}");
    assert_eq!(code, plain);
}

/// Of ten resizes the two at fault are refused, whatever their order, each with its own reason.
#[test]
fn the_resizes_at_fault_in_a_large_batch_are_refused() {
    let mut directives: Vec<String> = (1..=10).map(|i| format!("type v{i} unsigned short")).collect();
    for _ in 0..2 {
        let (code, rows) = outcomes("resizewide_x86_64", "many", &directives.iter().map(String::as_str).collect::<Vec<_>>());
        for (directive, (status, detail)) in directives.iter().zip(&rows) {
            let why = match directive.as_str() {
                "type v1 unsigned short" => "its address is taken",
                "type v2 unsigned short" => "With this width, `v1` at stack - 0x40 would change from 8 bytes to 4",
                _ => "",
            };
            assert_eq!(status, if why.is_empty() { "applied" } else { "rejected" }, "{directive}: {rows:?}");
            assert!(detail.as_deref().unwrap_or_default().contains(why), "{directive}: {rows:?}");
        }
        assert!(code.contains("unsigned long v1; // stack") && code.contains("unsigned int v2; // stack"), "{code}");
        assert!((3..=10).all(|i| code.contains(&format!("  unsigned short v{i}; // stack"))), "{code}");
        directives.reverse();
    }
}

/// An array elsewhere in the frame keeps its extent when a local is resized: it printed as one
/// two-byte variable, whose address went to a call that fills sixteen bytes.
#[test]
fn an_array_elsewhere_keeps_its_extent() {
    for (function, local, array, fill) in [
        ("record", "v3", "unsigned char v1 [16]; // stack - 0x28", "fill(v1,0x10);"),
        ("before", "v4", "unsigned char v3 [32]; // stack - 0x40", "fill(v3,0x10);"),
    ] {
        for ty in ["unsigned char", "unsigned short"] {
            let (code, rows) = outcomes("resizearray_x86_64", function, &[&format!("type {local} {ty}")]);
            assert_eq!(rows[0].0, "applied", "{function} {ty}: {rows:?}");
            assert!(code.contains(array) && code.contains(fill), "{function} {ty}:\n{code}");
            assert!(code.contains(&format!("  {ty} {local}; // stack")), "{function} {ty}:\n{code}");
        }
    }
}

/// Of several resizes in a batch only the one that changes something else is refused, whatever
/// their order, and a `name` for its local holds.
#[test]
fn only_the_resize_that_changes_something_else_is_refused() {
    let moves = "type v1 unsigned long long";
    let holds = "type v4 unsigned short";
    let alone = outcomes("resizeindex_x86_64", "within", &[holds, "name v1 first"]);
    assert!(alone.1.iter().all(|(status, _)| status == "applied"), "{:?}", alone.1);
    for directives in [[moves, holds, "name v1 first"], [holds, "name v1 first", moves]] {
        let (code, rows) = outcomes("resizeindex_x86_64", "within", &directives);
        for (directive, (status, detail)) in directives.iter().zip(&rows) {
            assert_eq!(status == "rejected", *directive == moves, "{directive}: {detail:?}");
        }
        assert_eq!(code, alone.0, "{directives:?}");
    }
}

/// A `type` the output has no variable for is refused, and the C is the one without it, on both
/// surfaces and in the console; what was stated with it holds.
#[test]
fn a_refused_type_leaves_the_c_as_it_was() {
    let binary = common::fixture("resizeindex_x86_64");
    let run = |directives: &[&str]| {
        let mut args = vec!["decompile", binary.as_str(), "low"];
        for directive in directives {
            args.extend(["--assert", directive]);
        }
        let (text, stderr, status) = common::run_kuna(&args);
        args.push("--json");
        let (doc, _, _) = common::run_kuna(&args);
        let doc: serde_json::Value = serde_json::from_str(&doc).unwrap();
        let code = doc.pointer("/functions/0/code").and_then(serde_json::Value::as_str).unwrap().to_string();
        assert_eq!(text.trim_end(), code.trim_end(), "{directives:?}: the two surfaces disagree");
        let fatal: Vec<bool> = doc["assertions"].as_array().unwrap().iter().map(|row| row["fatal"] == true).collect();
        (code, stderr, status, fatal)
    };
    let plain = run(&[]).0;
    assert!(plain.contains("int v1; // stack - 0x8"), "{plain}");
    let (code, stderr, status, fatal) = run(&["type v1 unsigned char"]);
    assert_eq!((code.as_str(), status, fatal), (plain.as_str(), 1, vec![true]), "{stderr}");
    assert!(stderr.contains("refused by the pipeline: nothing is declared as `v1` after it"), "{stderr}");

    let named = run(&["name v1 val", "name a0 from"]).0;
    for directives in [
        ["type v1 unsigned char", "name v1 val", "name a0 from"],
        ["name v1 val", "name a0 from", "type v1 unsigned char"],
    ] {
        let (code, stderr, status, fatal) = run(&directives);
        let expected: Vec<bool> = directives.iter().map(|directive| directive.starts_with("type")).collect();
        assert_eq!((code.as_str(), status, fatal), (named.as_str(), 1, expected), "{stderr}");
    }

    // A `type` that does not parse changes none of that.
    for directives in [
        ["type v1 unsigned char", "type v1 DWORD", "name v1 val", "name a0 from"],
        ["type v1 DWORD", "name v1 val", "type v1 unsigned char", "name a0 from"],
    ] {
        let (code, stderr, status, fatal) = run(&directives);
        let expected: Vec<bool> = directives.iter().map(|directive| directive.ends_with("char")).collect();
        assert_eq!((code.as_str(), status, fatal), (named.as_str(), 1, expected), "{stderr}");
        assert!(stderr.contains("\"type v1 DWORD\" rejected"), "{stderr}");
    }

    let out = console_in(
        "resizeindex_x86_64",
        "load function low\ndecompile\nprint C\nretype v1 unsigned char\ndecompile\nprint C\nprint C\nretype v1 unsigned int\ndecompile\nprint C",
    );
    let printed: Vec<&str> = out.split("> print C\n").skip(1).map(|c| c.split("\n}\n").next().unwrap()).collect();
    assert_eq!(printed.len(), 4, "{out}");
    assert!(printed[1] == printed[0] && printed[2] == printed[0], "{out}");
    assert_eq!(out.matches("Rejected retype v1 unsigned char: nothing is declared as `v1` after it").count(), 1, "{out}");
    assert!(printed[3].contains("uint4 v1; // stack - 0x8") && printed[3].contains("v1 += 0x300;"), "{out}");
}

/// An edit that clashed with one the output does not show is applied without that one, by the text
/// surface, `--json` and the console alike, and a command that does not parse leaves the undo as it
/// is.
#[test]
fn an_edit_a_refused_one_stood_in_the_way_of_is_applied() {
    let (code, rows) = outcomes("resizeindex_x86_64", "low", &["type v1 unsigned char a0", "name a0 from"]);
    assert_eq!((rows[0].0.as_str(), rows[1].0.as_str()), ("rejected", "applied"), "{rows:?}");
    assert!(code.starts_with("int low(int from)\n") && code.contains("int v1; // stack - 0x8"), "{code}");
    let binary = common::fixture("resizeindex_x86_64");
    let (raw, stderr, status) = common::run_kuna(&[
        "decompile", &binary, "low", "--raw", "--assert", "type v1 unsigned char a0", "--assert", "name a0 from",
    ]);
    assert!(raw.starts_with(code.trim_end()), "{raw}");
    assert_eq!((status, stderr.contains("name a0 from")), (1, false), "{stderr}");

    let out = console_in(
        "resizeindex_x86_64",
        "load function low\ndecompile\nretype v1 unsigned char a0\nretype v1 DWORD\nrename a0 from\ndecompile\nprint C",
    );
    assert!(out.contains("Ambiguous name: a0"), "{out}");
    assert!(out.contains("int4 low(int4 from)") && out.contains("int4 v1; // stack - 0x8"), "{out}");
    assert!(out.contains("Rejected retype v1 unsigned char a0: ") && out.contains("Applied rename a0 from\n"), "{out}");
}

/// `LATE` is `unsigned long long late(unsigned long long a, unsigned int n)` of arm-linux-gnueabihf
/// gcc 12.2 `-marm -O0`, which copies `a` to eight bytes, stores a halfword three bytes in and
/// reads them back in parts. Eight bytes at `v3` cover `v5`, so the type of `v5` fails, and split
/// the word before them, so they are undone. Only then can `v5` be resized, which splits that word
/// too: it was reported as applied.
#[test]
fn a_resize_possible_only_after_another_is_undone_is_checked_too() {
    const LATE: &str = "\
    f0082de910b08de23cd04de2f4044be148200be548201be50230a0e18331a0e1023043e018300be524304be244204be2\
    030092e8030083e818301be57320ffe648301be57330ffe6023023e07330ffe6b6324be124304be2033083e2b6225be1\
    b020c3e10030a0e327304be524304be2033083e20030d3e527304be518201be50230a0e10331a0e1023083e027205be5\
    023083e018300be50030a0e32c300be524304be2033083e2003093e52c300be518201be50230a0e10331a0e1022083e0\
    2c301be5033082e018300be50030a0e330300be530304be20320a0e11f304be2b010d3e10230d3e5b010c2e10230c2e5\
    18201be50230a0e10331a0e1022083e030301be5033082e018300be5d4224be1fc234be10030a0e31c300be518301be5\
    0020a0e30340a0e10250a0e1dc234be1026024e0037025e00620a0e10730a0e10200a0e10310a0e110d04be2f008bde8\
    1eff2fe1";
    let image = common::scratch_file("late", "bin");
    let bytes: Vec<u8> = (0..LATE.len()).step_by(2).map(|i| u8::from_str_radix(&LATE[i..i + 2], 16).unwrap()).collect();
    std::fs::write(&image, bytes).unwrap();
    let target = [
        image.to_str().unwrap(), "0x10000", "--raw-image", "--base", "0x10000", "--target", "ARM:LE:32:v8", "--isa", "arm",
    ];
    let plain = outcomes_of(&target, &[]).0;
    for line in ["unsigned int v2; // stack - 0x28", "char v3; // stack - 0x24", "char v5; // stack - 0x21"] {
        assert!(plain.contains(line), "`{line}`:\n{plain}");
    }
    let (code, rows) = outcomes_of(&target, &["type v3 unsigned long long", "type v5 unsigned long long"]);
    for (status, detail) in &rows {
        assert_eq!(status, "rejected", "{rows:?}");
        assert!(detail.as_deref().unwrap_or_default().contains("the 4 bytes of `v2` at stack - 0x28 would be split"), "{rows:?}");
    }
    assert_eq!(code, plain);
    std::fs::remove_file(&image).unwrap();
}

/// A structure nothing defines has no size. Its Symbol was made only after the local's own was
/// gone, so the local lost its name although the directive was refused.
#[test]
fn a_type_of_no_size_leaves_the_local_as_it_was() {
    let alone = outcomes("resizeindex_x86_64", "folded", &["name a0 from"]).0;
    assert!(alone.contains("char v2 [16]; // stack - 0x20"), "{alone}");
    let (code, rows) = outcomes("resizeindex_x86_64", "folded", &["type v2 struct nosuch", "name a0 from"]);
    assert_eq!((rows[0].0.as_str(), rows[1].0.as_str()), ("rejected", "applied"), "{rows:?}");
    assert_eq!(rows[0].1.as_deref(), Some("The type `nosuch` has no known size"));
    assert_eq!(code, alone);
}

/// The halfword that starts a structure is declared as one, though eight-byte stores clear it: a
/// type of the declared width is no resize, and one of another width still is.
#[test]
fn a_type_of_the_declared_width_is_no_resize() {
    let plain = outcomes("resizenext_x86_64", "family", &[]).0;
    assert!(plain.contains("unsigned short v1; // stack - 0x78"), "{plain}");
    for ty in ["unsigned short", "short"] {
        let (code, rows) = outcomes("resizenext_x86_64", "family", &[&format!("type v1 {ty}")]);
        assert_eq!(rows[0].0, "applied", "{ty}: {rows:?}");
        for line in [&format!("  {ty} v1; // stack - 0x78"), "builtin_memset(&v1,0,0x68);", "  v1 = 1;", "fill(&v1,0x6e);"] {
            assert!(code.contains(line), "{ty}: `{line}`:\n{code}");
        }
    }
    let (code, rows) = outcomes("resizenext_x86_64", "family", &["type v1 unsigned char"]);
    assert_eq!(rows[0].0, "rejected", "{rows:?}");
    assert_eq!(code.trim_end(), plain.trim_end());
}

/// The slot a parameter is kept in has the parameter's name in the debug information and prints
/// with a suffix. Widened, it is read and written in part, and each part printed as the
/// parameter: `*(int *)&n = n;`, with nothing declared.
#[test]
fn a_resized_local_named_as_a_parameter_keeps_its_suffix() {
    let plain = outcomes("resizeparam_x86_64", "count", &[]).0;
    assert!(plain.contains("int n_1; // stack - 0x1c") && plain.contains("n_1 = n;"), "{plain}");
    for directives in [&["type n_1 long"][..], &["type n_1 unsigned int[2]", "type n_1 long"]] {
        let (code, rows) = outcomes("resizeparam_x86_64", "count", directives);
        assert!(rows.iter().all(|(status, _)| status == "applied"), "{rows:?}");
        for line in ["long n_1; // stack - 0x1c", "*(int *)&n_1 = n;"] {
            assert!(code.contains(line), "`{line}`:\n{code}");
        }
    }
    let (code, rows) = outcomes("resizeparam_x86_64", "count", &["name n_1 left", "type left long"]);
    assert!(rows.iter().all(|(status, _)| status == "applied"), "{rows:?}");
    assert!(code.contains("long left; // stack - 0x1c") && code.contains("*(int *)&left = n;"), "{code}");
}

/// A local cannot take a C keyword or a type's name: `name v6 int` used to
/// print `int int;`.
#[test]
fn a_keyword_or_type_name_is_refused() {
    let binary = common::fixture("stablenames_x86_64");
    for (directive, reason) in [
        ("name v6 int", "`int` is a C keyword"),
        ("name v6 uint4", "`uint4` names a type"),
        ("type v6 unsigned int while", "`while` is a C keyword"),
    ] {
        let (text, stderr, code) = common::run_kuna(&["decompile", binary.as_str(), "mix", "--assert", directive]);
        assert_eq!(code, 0, "{directive}: {stderr}");
        assert!(stderr.contains("rejected") && stderr.contains(reason), "{directive}: {stderr}");
        assert!(text.contains(" v6;"), "{directive}:\n{text}");
    }
    let out = console("load function mix\ndecompile\nrename v6 int\nretype v6 unsigned int while");
    assert!(out.contains("`int` is a C keyword") && out.contains("`while` is a C keyword"), "{out}");
}
