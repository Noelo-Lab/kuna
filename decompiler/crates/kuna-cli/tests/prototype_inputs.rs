//! A fixed prototype is checked against the callee's live ABI inputs.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use crate::common;
use std::process::Command;

const RECORDS: [&str; 3] = [
    "typedef struct Mix { unsigned int level; }",
    "typedef struct Swatch { unsigned int serial; struct Mix mix; }",
    "prototype weigh unsigned int weigh(struct Mix *m)",
];
const SHORT: &str = "prototype score unsigned int score(struct Swatch *sample)";
const FULL: &str = "prototype score unsigned int score(unsigned int *scale, struct Swatch *sample)";

fn check(
    image: &str,
    name: &str,
    facts: &[&str],
    missing: Option<&str>,
    strict: bool,
    json: bool,
) -> String {
    let mut args = vec!["decompile", image, name];
    for fact in facts {
        args.extend(["--assert", *fact]);
    }
    if strict {
        args.push("--assert-strict");
    }
    if json {
        args.push("--json");
    }
    let (out, err, status) = common::run_kuna(&args);
    assert_eq!(
        status,
        i32::from(strict && missing.is_some()),
        "{args:?}\n{err}\n{out}"
    );
    if let Some(reg) = missing {
        assert_eq!(
            err.lines()
                .filter(|l| l.starts_with("warning: --assert"))
                .count(),
            1,
            "{err}"
        );
        assert!(err.contains(name) && err.contains(reg), "{args:?}\n{err}");
    } else {
        assert!(err.is_empty(), "{args:?}\n{err}");
    }
    if !json {
        return out;
    }
    let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
    if !facts.is_empty() {
        let rows = doc["assertions"].as_array().unwrap();
        assert_eq!(rows.len(), facts.len());
        for (i, row) in rows.iter().enumerate() {
            let expected = missing.filter(|_| i == facts.len() - 1);
            assert_eq!(row["directive"], facts[i]);
            assert_eq!(row["fatal"], false);
            if let Some(reg) = expected {
                assert_eq!(row["status"], "rejected");
                let detail = row["detail"].as_str().unwrap();
                assert!(detail.contains(name) && detail.contains(reg), "{row}");
            } else {
                assert_eq!(row["status"], "applied", "{row}");
            }
        }
    }
    doc["functions"][0]["code"].as_str().unwrap().to_string()
}

#[test]
fn check_explicit_prototypes_on_both_surfaces() {
    if common::process::optional_output(Command::new("cc").arg("--version")).is_none() {
        return;
    }
    let binary = common::scratch_file("prototype-inputs", "so");
    common::process::required_output(
        Command::new("cc")
            .args([
                "-O2",
                "-fPIC",
                "-shared",
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/prototype_inputs.c"
                ),
                "-o",
            ])
            .arg(&binary),
    );
    let image = binary.to_str().unwrap();
    for json in [false, true] {
        for strict in [false, true] {
            let mut facts = RECORDS.to_vec();
            facts.push(SHORT);
            check(image, "score", &facts, Some("RSI"), strict, json);
            *facts.last_mut().unwrap() = FULL;
            let code = check(image, "score", &facts, None, strict, json);
            assert!(
                code.contains("&sample->mix") && code.contains("sample->serial"),
                "{code}"
            );
        }
        for (prototypes, missing) in [
            ([SHORT, FULL], None),
            ([FULL, SHORT], Some("RSI")),
            ([SHORT, SHORT], Some("RSI")),
            (
                ["prototype score unsigned MSABI score(void)", SHORT],
                Some("RSI"),
            ),
        ] {
            let mut facts = RECORDS.to_vec();
            facts.extend(prototypes);
            check(image, "score", &facts, missing, true, json);
        }
        for (name, facts, reg) in [
            ("reset_input", vec!["prototype blend unsigned blend(unsigned, unsigned)", "prototype reset_input unsigned reset_input(unsigned x)"], None),
            ("preserve", vec!["prototype preserve unsigned preserve(unsigned x)"], None),
            ("fill", vec!["typedef struct Triple { long a; long b; long c; }", "prototype fill struct Triple fill(long x)"], None),
            ("pair_sum", vec!["typedef struct Pair { long a; long b; }", "prototype pair_sum long pair_sum(struct Pair p)"], None),
            ("sum_tail", vec!["prototype sum_tail unsigned sum_tail(unsigned n, ...)"], None),
            ("sixth", vec!["prototype sixth unsigned sixth(unsigned, unsigned, unsigned, unsigned, unsigned)"], Some("R9")),
            ("store_value", vec!["prototype store_value void store_value(unsigned *p)"], Some("RSI")),
            ("fill", vec!["typedef struct Triple { long a; long b; long c; }", "prototype fill struct Triple fill(void)"], Some("RSI")),
            ("score", vec!["prototype score unsigned MSABI score(void)"], None),
            ("score", vec![], None),
        ] {
            check(image, name, &facts, reg, true, json);
        }
    }
}

#[test]
fn address_bound_prototypes_stay_with_their_own_entry() {
    use object::{Object, ObjectSymbol};
    if common::process::optional_output(Command::new("cc").arg("--version")).is_none() {
        return;
    }
    let mut sources = Vec::new();
    for (reg, tag) in [("rsi", "left"), ("rdi", "right")] {
        let src = common::scratch_file(tag, "S");
        std::fs::write(&src, format!(".text\n.type twin,@function\ntwin: mov (%{reg}),%eax\nret\n.size twin,.-twin\n.section .note.GNU-stack,\"\",@progbits\n")).unwrap();
        sources.push(src);
    }
    let image = common::scratch_file("distinct-entries", "so");
    common::process::required_output(
        Command::new("cc")
            .args(["-shared", "-nostdlib"])
            .args(sources)
            .arg("-o")
            .arg(&image),
    );
    let bytes = std::fs::read(&image).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let mut twins: Vec<_> = file
        .symbols()
        .filter(|s| s.name().ok() == Some("twin"))
        .map(|s| s.address())
        .collect();
    twins.sort_unstable();
    let [left, right] = twins.as_slice() else {
        panic!("expected two local entries: {twins:?}")
    };
    let left = format!("{left:#x}");
    let right = format!("{right:#x}");
    let short = format!("prototype {left} unsigned f(unsigned *first)");
    for other in [
        "unsigned g(unsigned *a, unsigned *b)",
        "unsigned MSABI g(unsigned *a)",
    ] {
        let other = format!("prototype {right} {other}");
        for json in [false, true] {
            let mut args = vec![
                "decompile",
                image.to_str().unwrap(),
                &left,
                "--addr",
                "--assert",
                &short,
                "--assert",
                &other,
                "--assert-strict",
            ];
            if json {
                args.push("--json");
            }
            let (out, err, status) = common::run_kuna(&args);
            assert_eq!(status, 1, "{out}\n{err}");
            assert!(
                err.contains(&short) && err.contains("twin uses incoming RSI"),
                "{err}"
            );
            assert!(!err.contains(&other), "{err}");
            if json {
                let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
                assert_eq!(doc["assertions"][0]["status"], "rejected");
                assert_eq!(doc["assertions"][1]["status"], "applied");
            }
        }
    }
}

/// `flagged` stores R8 only when the loop also set the flag in RCX, so its
/// entry value never reaches the store; `count`'s RSI is merged only with its
/// own decrements and stays an input.
#[test]
fn a_register_merged_with_an_unrelated_value_is_not_an_input() {
    if common::process::optional_output(Command::new("cc").arg("--version")).is_none() {
        return;
    }
    let source = common::scratch_file("merged-inputs", "S");
    std::fs::write(
        &source,
        ".text\n\
         .globl flagged\n.type flagged,@function\nflagged:\n\
         xor %ecx,%ecx\ntest %esi,%esi\nje 2f\n\
         1: cmpl $1,(%rdi)\njne 3f\nmov 4(%rdi),%r8d\nmov $1,%ecx\n\
         3: add $8,%rdi\nsub $1,%esi\njne 1b\n\
         test %cl,%cl\nje 2f\nmov %r8d,sink(%rip)\n2: ret\n.size flagged,.-flagged\n\
         .globl count\n.type count,@function\ncount:\n\
         1: addl $1,sink(%rip)\nsub $1,%rsi\njne 1b\nret\n.size count,.-count\n\
         .bss\nsink: .zero 4\n.section .note.GNU-stack,\"\",@progbits\n",
    )
    .unwrap();
    let image = common::scratch_file("merged-inputs", "so");
    common::process::required_output(
        Command::new("cc")
            .args(["-shared", "-nostdlib"])
            .arg(&source)
            .arg("-o")
            .arg(&image),
    );
    let image = image.to_str().unwrap();
    for (name, fact, missing) in [
        (
            "flagged",
            "prototype flagged void flagged(unsigned *opts, unsigned n)",
            None,
        ),
        (
            "count",
            "prototype count void count(unsigned long unused)",
            Some("RSI"),
        ),
    ] {
        check(image, name, &[fact], missing, true, true);
    }
}
