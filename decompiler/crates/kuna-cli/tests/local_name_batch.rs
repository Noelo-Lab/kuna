//! Several `name`/`type` directives in one run, each read against the output the
//! run printed before any of them applied (issue #784).
//!
//! Naming one register local used to empty the pass the next directive resolves
//! against, so of two independent renames the second always answered `No symbol
//! named:`, in either order.  Every case runs on both surfaces: the text one
//! drives `decomp_dbg` through a console script, `--json` runs in-process.
//!
//! Fixture: `kuna-analysis/tests/fixtures/localnamebatch_x86_64` (source beside
//! it): two and three independent register locals, two stack locals, and one of
//! each.

use crate::common;

/// The decompiled C and the rejected directives of one run, from the text
/// surface and from `--json`.  Both must agree before either is returned.
fn decompile(function: &str, directives: &[&str]) -> (String, Vec<String>) {
    decompile_fixture("localnamebatch_x86_64", function, directives)
}

fn decompile_fixture(
    fixture: &str,
    function: &str,
    directives: &[&str],
) -> (String, Vec<String>) {
    let binary = common::fixture(fixture);
    // forstep mid keeps the loops' calls reading the locals by name, as the expected lines spell them
    let mut args = vec![
        "decompile", &binary, function, "--mode", "reliable", "--option", "returndup", "on", "--option", "forstep", "mid",
    ];
    for directive in directives {
        args.extend(["--assert", directive]);
    }
    let (text, stderr, _) = common::run_kuna(&args);
    let text_rejected: Vec<String> = stderr
        .lines()
        .filter(|line| line.contains("rejected"))
        .map(str::to_string)
        .collect();
    args.push("--json");
    let (doc, stderr, _) = common::run_kuna(&args);
    let parsed: serde_json::Value =
        serde_json::from_str(&doc).unwrap_or_else(|e| panic!("{e}: {stderr}\n{doc}"));
    let code = parsed
        .pointer("/functions/0/code")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| panic!("no code: {stderr}\n{doc}"))
        .to_string();
    let rejected: Vec<String> = parsed["assertions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["status"] != "applied")
        .map(|a| format!("{}: {}", a["directive"], a["detail"]))
        .collect();
    assert_eq!(
        text.trim_end(),
        code.trim_end(),
        "the two surfaces disagree"
    );
    assert_eq!(
        text_rejected.len(),
        rejected.len(),
        "{text_rejected:?} vs {rejected:?}"
    );
    (code, rejected)
}

fn applies(function: &str, directives: &[&str], declarations: &[&str]) -> String {
    let (code, rejected) = decompile(function, directives);
    assert!(
        rejected.is_empty(),
        "{directives:?} rejected {rejected:?}:\n{code}"
    );
    for decl in declarations {
        assert!(contains_declaration(&code, decl), "{directives:?}: no `{decl}`:\n{code}");
    }
    code
}

fn contains_declaration(code: &str, expected: &str) -> bool {
    let Some((declaration, home)) = expected.split_once(" // ") else {
        return code.contains(expected);
    };
    code.lines().any(|line| {
        line.trim().split_once(" // ").is_some_and(|(actual, sources)| {
            actual == declaration && sources.split(" | ").any(|source| source == home)
        })
    })
}

/// The report's own case: two register locals named after `observe`'s
/// parameters, each renamed independently, in both orders.
#[test]
fn two_register_local_renames_apply_in_either_order() {
    let prototypes = [
        "prototype two_locals int two_locals(void)",
        "prototype observe void observe(int index, int sum)",
    ];
    let index = "name two_locals::index iteration";
    let sum = "name two_locals::sum accumulator";
    for order in [[index, sum], [sum, index]] {
        let directives: Vec<&str> = prototypes.iter().copied().chain(order).collect();
        let code = applies(
            "two_locals",
            &directives,
            &[
                "int4 iteration; // ebx",
                "int4 accumulator; // r12d",
                "observe(iteration,accumulator);",
            ],
        );
        assert!(!code.contains("index") && !code.contains("sum"), "{code}");
    }
}

#[test]
fn three_register_local_renames_apply_in_any_order() {
    let expected = [
        "int4 a; // ebx",
        "int4 b; // r12d",
        "int4 c; // r13d",
        "observe3(a,b,c);",
    ];
    applies(
        "three_locals",
        &["name v1 a", "name v2 b", "name v3 c"],
        &expected,
    );
    applies(
        "three_locals",
        &["name v3 c", "name v1 a", "name v2 b"],
        &expected,
    );
}

#[test]
fn stack_local_renames_apply_in_either_order() {
    let expected = ["int4 first; // stack - 0x10", "fill(&first,second);"];
    applies(
        "stack_pair",
        &["name v1 first", "name v2 second"],
        &expected,
    );
    applies(
        "stack_pair",
        &["name v2 second", "name v1 first"],
        &expected,
    );
}

/// `name a b` with `name b a` names the two variables the caller saw.  The
/// second directive used to find the Symbol the first had just created and
/// rename it back, reporting both `applied` over unchanged output.
#[test]
fn a_swap_exchanges_the_two_names() {
    applies(
        "two_locals",
        &["name v1 v2", "name v2 v1"],
        &["int4 v2; // ebx", "int4 v1; // r12d"],
    );
    applies(
        "stack_pair",
        &["name v1 v2", "name v2 v1"],
        &["int4 v2; // stack - 0x10", "fill(&v2,v1);"],
    );
    for swap in [["name v1 v2", "name v2 v1"], ["name v2 v1", "name v1 v2"]] {
        applies(
            "mixed_pair",
            &swap,
            &["int4 v1; // stack - 0xc", "int4 v2; // ebx", "observe(v2,v1);"],
        );
    }
}

/// A later directive may name a local by what the pass printed or by what an
/// earlier directive renamed it to, and a `type` stated after a `name` keeps it.
#[test]
fn a_renamed_local_answers_to_either_name() {
    for second in ["type v1 unsigned int", "type i unsigned int"] {
        applies(
            "two_locals",
            &["name v1 i", second],
            &["uint4 i; // ebx", "i = 0;"],
        );
        applies(
            "stack_pair",
            &["name v1 i", second],
            &["uint4 i; // stack - 0x10", "fill(&i,"],
        );
    }
    applies(
        "two_locals",
        &["type v1 unsigned int", "name v1 i"],
        &["uint4 i; // ebx"],
    );
}

/// After `name v1 v2` the identifier `v2` names two locals: the one printed as
/// `v2` and the one just given that name.  Nothing says which a later `type` or
/// `name` means, so it is rejected rather than picked, whichever of the two is on
/// the stack and whichever in a register.  Only a rename to another printed name
/// (a swap) reads the printed one.  The local that lost its name takes a number
/// past the last.
#[test]
fn a_printed_name_given_to_another_local_is_ambiguous() {
    for (function, from, to, declared) in [
        ("two_locals", "v1", "v2", "int4 v3; // r12d"),
        ("stack_pair", "v1", "v2", "int4 v2; // stack - 0x10"),
        ("mixed_pair", "v2", "v1", "int4 v3; // ebx"),
        ("mixed_pair", "v1", "v2", "int4 v3; // stack - 0xc"),
    ] {
        let rename = format!("name {from} {to}");
        for second in [
            format!("type {to} unsigned int"),
            format!("name {to} foo"),
            format!("name {to} {to}"),
        ] {
            let (code, rejected) = decompile(function, &[&rename, &second]);
            let detail = format!(
                "\"{second}\": \"Ambiguous name: {to} is both the local printed as {to} and the \
                 local printed as {from} (now {to})\""
            );
            assert_eq!(rejected, [detail], "{function}:\n{code}");
            assert!(contains_declaration(&code, declared), "{function} {second}:\n{code}");
            assert!(!code.contains("uint4") && !code.contains("foo"), "{function}:\n{code}");
        }
    }
}

/// A register-backed Symbol a directive created keeps its storage width for a
/// later `type`. Of two locals two directives gave one name, the printer shows
/// one as `x_1`, and a later directive reaches each by the name it shows; `x`
/// used to be rejected as naming more than one symbol.
#[test]
fn a_later_directive_keeps_the_width_and_reads_the_shown_name() {
    let (_, rejected) = decompile("two_locals", &["name v1 i", "type i char *"]);
    assert_eq!(
        rejected,
        ["\"type i char *\": \"Storage is 4 bytes, the stated type is 8, and only a stack local with a slot of its own can change its width\""]
    );
    for (third, declared) in [("type x unsigned int", "uint4 x; // ebx"), ("type x_1 unsigned int", "uint4 x_1; // r12d")] {
        let (code, rejected) = decompile("two_locals", &["name v1 x", "name v2 x", third]);
        assert!(rejected.is_empty(), "{third}: {rejected:?}");
        assert!(contains_declaration(&code, declared), "{third}:\n{code}");
    }
}

/// A pointer in RAX and a later EAX flag have distinct definition identities.
#[test]
fn mixed_width_register_locals_keep_both_assertions() {
    let prototypes = [
        "prototype lookup char *lookup(void)",
        "prototype probe int probe(char *s)",
        "prototype pick_flag int pick_flag(void)",
    ];
    let text = "name s text";
    let flag = "name v1 flag";
    for order in [[text, flag], [flag, text]] {
        let directives: Vec<&str> = prototypes.iter().copied().chain(order).collect();
        let code = applies("pick_flag", &directives, &["char *text; // rdi", "uint4 flag; // eax"]);
        assert!(code.contains("if (text)"), "{code}");
        assert!(code.contains("flag = probe(text) != 0;"), "{code}");
        assert!(!code.contains("_0_4_"), "{code}");
    }
}

/// `v2` was printed for a local an earlier directive renamed to `tmp`, and an
/// earlier directive gave `v2` to another local: neither reading is the one the
/// caller could see, so the directive is rejected rather than picked.
#[test]
fn a_name_renamed_away_and_given_to_another_local_is_ambiguous() {
    let directives = ["name v2 tmp", "name v1 v2", "type v2 unsigned int"];
    let detail = "\"type v2 unsigned int\": \"Ambiguous name: v2 is both the local printed as v2 \
                  (now tmp) and the local printed as v1 (now v2)\"";
    let (code, rejected) = decompile("stack_pair", &directives);
    assert_eq!(rejected, [detail], "{code}");
    assert!(contains_declaration(&code, "int4 v2; // stack - 0x10"), "{code}");
    assert!(contains_declaration(&code, "int4 tmp [3]; // stack - 0xc"), "{code}");
    let (code, rejected) = decompile("two_locals", &directives);
    assert_eq!(rejected, [detail], "{code}");
    assert!(!code.contains("uint4"), "{code}");
}

/// The untouched local's default skips the names the swap locked: it used to
/// take `v1` itself and push the caller's `v1` to `v1_1`. A local whose name a
/// lone rename takes gets a number past the last, and no other local moves.
#[test]
fn a_swap_among_three_locals_keeps_every_name() {
    let expected = ["int4 v3; // ebx", "int4 v2; // r12d", "int4 v1; // r13d"];
    let code = applies("three_locals", &["name v1 v3", "name v3 v1"], &expected);
    assert!(!code.contains("_1"), "{code}");
    let rotated = ["int4 v2; // ebx", "int4 v3; // r12d", "int4 v1; // r13d"];
    applies(
        "three_locals",
        &["name v1 v2", "name v2 v3", "name v3 v1"],
        &rotated,
    );
    applies(
        "three_locals",
        &["name v3 v1"],
        &["int4 v1; // r13d", "int4 v2; // r12d", "int4 v4; // ebx"],
    );
}

/// A source local or parameter named like a default (`v1` in DWARF) is a
/// name-locked Symbol, so the numbering skips it as it skips a caller's name.
/// An unrelated local used to take `v1` too, which pushed the source's own `v1`
/// to `v1_1` (`widest`) or put a `v1_1` beside the parameter `v1` (`same_kind`).
#[test]
fn a_source_name_of_the_default_form_keeps_it() {
    for (function, declarations) in [
        ("same_kind", &["int4 same_kind(item *v1,item *v2)", "int4 v3; // eax"][..]),
        (
            "widest",
            &["int8 v1; // stack - 0x18", "int4 v3; // stack - 0x1c", "v1 = *values;"][..],
        ),
    ] {
        let (code, rejected) = decompile_fixture("dwarfvnames_x86_64", function, &[]);
        assert!(rejected.is_empty(), "{rejected:?}");
        assert!(!code.contains("v1_1"), "{code}");
        for decl in declarations {
            assert!(contains_declaration(&code, decl), "{function}: no `{decl}`:\n{code}");
        }
    }
}

/// A key names a local by where the function keeps it and the lowest address
/// of an instruction that defines it, not by the name a decompile printed:
/// `ebx` is first written by the `xor` at 0x401007 and `r12d` by the `mov` at
/// 0x401009, and `stack_pair`'s two slots are written only through their
/// addresses, by no instruction of its own. A register is spelled as the
/// processor specification does or in the other case.
#[test]
fn a_key_names_a_local_by_its_storage_and_first_definition() {
    let prototypes = [
        "prototype two_locals int two_locals(void)",
        "prototype observe void observe(int index, int sum)",
    ];
    let keyed = [
        "name two_locals::%ebx@0x401007 iteration",
        "type two_locals::%R12D@0x401009 unsigned int accumulator",
    ];
    let directives: Vec<&str> = prototypes.iter().copied().chain(keyed).collect();
    applies(
        "two_locals",
        &directives,
        &["int4 iteration; // ebx", "uint4 accumulator; // r12d", "observe(iteration,"],
    );
    applies(
        "stack_pair",
        &["name stack-0x10@none first", "name stack-0xc@none second"],
        &["int4 first; // stack - 0x10", "fill(&first,second);"],
    );
}

/// The C prints a register in lower case and x86 spells some in both
/// (`XMM0_Qa`): the printed name is the key's register too.
#[test]
fn a_key_takes_the_register_as_the_c_prints_it() {
    for register in ["xmm0_qa", "XMM0_Qa"] {
        let directive = format!("name %{register}@0x401319 larger");
        let (code, rejected) = decompile_fixture("cppproto_x86_64", "probe_template_double", &[&directive]);
        assert!(rejected.is_empty(), "{rejected:?}:\n{code}");
        assert!(code.contains("larger; // xmm0_qa"), "{code}");
    }
}

/// A parameter is kept in its register from the start, so no instruction
/// defines it there; the register's definition of anything else is not it.
#[test]
fn a_key_names_a_register_parameter() {
    let directives = ["name %edi@none left", "type %esi@none unsigned int right"];
    let (code, rejected) = decompile_fixture("cppproto_x86_64", "probe_template_int", &directives);
    assert!(rejected.is_empty(), "{rejected:?}:\n{code}");
    assert!(code.contains("probe_template_int(int4 left,uint4 right)"), "{code}");
    assert!(code.contains("maxof(left,right)"), "{code}");
}

/// A key that matches no variable is rejected, never read as the nearest one:
/// a register the function does not keep a variable in, a definition that is
/// not the variable's first, the wider register that holds it, and a stack
/// slot no instruction of the function writes named as if one did.
#[test]
fn a_key_that_names_no_variable_is_rejected() {
    for (function, directive, detail) in [
        ("two_locals", "name %ecx@0x401007 nothing", "No variable is register ecx first defined at 0x401007"),
        ("two_locals", "name %ebx@0x401009 misdated", "No variable is register ebx first defined at 0x401009"),
        ("two_locals", "name %rbx@0x401007 wide", "No variable is register rbx first defined at 0x401007"),
        ("stack_pair", "name stack-0x10@0x401081 early", "No variable is the stack slot at -0x10 first defined at 0x401081"),
        (
            "two_locals",
            "name %ebx counter",
            "`%ebx` is not a variable key: it has no @<definition>; a key is %<register>@<definition> or \
             stack<+|->0x<offset>@<definition>, where the definition is 0x<address> or none",
        ),
    ] {
        let (code, rejected) = decompile(function, &[directive]);
        assert_eq!(rejected, [format!("\"{directive}\": \"{detail}\"")], "{code}");
        let name = directive.rsplit(' ').next().unwrap();
        assert!(!code.contains(name), "{directive}:\n{code}");
    }
}

/// A `type` that changes a variable's kind can split or merge the function's
/// variables, and which variable a later key names is known only in the next
/// decompile, so the key is rejected rather than looked up in this one.
#[test]
fn a_key_after_a_directive_that_can_split_variables_is_rejected() {
    let directives = ["type v2 float total", "name %ebx@0x401007 iteration"];
    let (code, rejected) = decompile("two_locals", &directives);
    assert_eq!(
        rejected,
        ["\"name %ebx@0x401007 iteration\": \"register ebx first defined at 0x401007 is not \
          looked up after a directive that can split or merge variables: an earlier directive \
          gave `v2` another width or kind, or isolated it\""],
        "{code}"
    );
    assert!(!code.contains("iteration"), "{code}");
    // In the other order the key is looked up first.
    let (code, rejected) = decompile("two_locals", &[directives[1], directives[0]]);
    assert!(rejected.is_empty(), "{rejected:?}:\n{code}");
    assert!(contains_declaration(&code, "int4 iteration; // ebx"), "{code}");
}

/// The same PIC register has an incoming value and a later definition.
/// Neither the following instruction nor the byte offset names that write.
#[test]
fn definition_keys_follow_the_listed_code_words() {
    for (target, bytes, start, register, next, byte, incoming) in [
        ("avr8:LE:16:default:gcc", &[0x89, 0x0f, 0x08, 0x95][..], "0x100", "R24", "0x101", "0x200", false),
        ("PIC-16:LE:16:PIC-16:default", &[1, 0x3e, 0x87, 0, 8, 0][..], "0x20", "STATUS", "0x21", "0x40", true),
    ] {
        let path = common::scratch_file("word-key", "bin");
        std::fs::write(&path, bytes).unwrap();
        for (at, applied) in [(start, true), (next, false), (byte, false), ("none", incoming), ("0x8000000000000000", false)] {
            let directive = format!("name %{register}@{at} chosen");
            let (out, err, _) = common::run_kuna(&[
                "decompile", path.to_str().unwrap(), start, "--raw-image", "--target", target,
                "--base", start, "--assert", &directive, "--json",
            ]);
            let doc: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {err}\n{out}"));
            let c = doc["functions"][0]["code"].as_str().expect("decompiled function");
            assert_eq!(doc["assertions"][0]["status"], if applied { "applied" } else { "rejected" }, "{directive}: {out}");
            assert_eq!(c.contains("chosen"), applied, "{directive}: {c}");
            if applied {
                let use_site = if at == "none" { "= chosen &" } else if incoming { "chosen =" } else { "chosen +=" };
                assert!(c.contains(use_site), "{directive}: {c}");
            }
        }
        std::fs::remove_file(path).unwrap();
    }
}
