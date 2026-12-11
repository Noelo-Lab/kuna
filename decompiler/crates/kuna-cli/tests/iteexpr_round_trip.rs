//! An if/else that assigns one variable a computed value in one arm prints as
//! a conditional, also when each arm builds the value in its own register, and
//! computes what the functions did.

use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

fn image() -> Vec<u8> {
    let xml = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tests/stages/kuna-iteexpr-samevar.xml"));
    let chunk = regex::Regex::new(r#"<bytechunk space="ram" offset="0x([0-9a-f]+)"[^>]*>([0-9a-f\s]+)</bytechunk>"#).unwrap();
    let mut image = Vec::new();
    for c in chunk.captures_iter(xml) {
        let at = usize::from_str_radix(&c[1], 16).unwrap() - 0x100000;
        let hex: String = c[2].split_whitespace().collect();
        image.resize(at, 0);
        image.extend((0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()));
    }
    image
}

fn decompile(binary: &std::path::Path, addr: &str, name: &str, prototype: &str) -> String {
    let (stdout, stderr, status) = common::run_kuna(&[
        "decompile",
        binary.to_str().unwrap(),
        addr,
        "--raw-image",
        "--base",
        "0x100000",
        "--target",
        "x86:LE:64:default:gcc",
        "--assert",
        &format!("function {addr}={name}"),
        "--assert",
        &format!("prototype {name} {prototype}"),
        "--assert",
        "function 0x100030=use",
        "--assert",
        "prototype use void use(long x)",
        "--assert-strict",
        "--json",
    ]);
    assert_eq!(status, 0, "{stderr}");
    let result: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(result["functions"][0]["error"].is_null(), "{stdout}");
    result["functions"][0]["code"].as_str().unwrap().to_string()
}

#[test]
fn a_computed_arm_select_round_trips() {
    let binary = common::scratch_file("iteexpr", "bin");
    std::fs::write(&binary, image()).unwrap();
    let next_flags = decompile(&binary, "0x100000", "next_flags", "int next_flags(long *n)");
    let pick = decompile(&binary, "0x100040", "pick", "long pick(long *n, int c)");
    let second = decompile(&binary, "0x100060", "second", "unsigned char second(unsigned char *p, int c)");
    let widen = decompile(&binary, "0x100080", "widen", "long widen(unsigned int *p, int *q, int c)");
    for code in [&next_flags, &pick, &second, &widen] {
        assert!(code.contains(" ? ") && !code.contains("if ("), "{code}");
    }
    let program = format!(
        r#"
static long seen;
void use(long x) {{ seen = x; }}
{next_flags}
{pick}
{second}
{widen}
struct node {{ struct node *next; long val; int flags; }};
int main(void) {{
    static const long vals[] = {{0, 1, -1, 0x7fffffff, -0x80000000L, 0x123456789L}};
    static const int flags[] = {{0, 5, -7, 0x7fffffff}};
    for (int i = 0; i < 6; i++) {{
        for (int j = 0; j < 4; j++) {{
            struct node tail = {{0, vals[i], flags[j]}};
            struct node head = {{&tail, vals[i], flags[j]}};
            int want = tail.flags;
            if (next_flags((long *)&head) != want * 3 || seen != want) return 1;
            if (next_flags((long *)&tail) != -3 || seen != -1) return 2;
            for (int c = 0; c < 2; c++) {{
                long v = c ? head.val : head.flags;
                if (pick((long *)&head, c) != v || seen != v) return 3;
                unsigned char bytes[2] = {{(unsigned char)vals[i], (unsigned char)flags[j]}};
                unsigned char b = c ? bytes[1] : 7;
                if (second(bytes, c) != b || seen != b) return 4;
                unsigned int u = (unsigned int)flags[j];
                int s = flags[j];
                long w = c ? (long)u : (long)s;
                if (widen(&u, &s, c) != w || seen != w) return 5;
            }}
        }}
    }}
    return 0;
}}
"#
    );
    let source = common::scratch_file("iteexpr", "c");
    std::fs::write(&source, program).unwrap();
    let mut compiled_any = false;
    for compiler in ["gcc", "clang"] {
        if process::optional_output(Command::new(compiler).arg("--version")).is_none() {
            continue;
        }
        compiled_any = true;
        for optimization in ["-O0", "-O2"] {
            let executable = common::scratch_file("iteexpr", "exe");
            let compiled = Command::new(compiler)
                .args([optimization, "-std=c11", "-w"])
                .arg(&source)
                .arg("-o")
                .arg(&executable)
                .capped_output()
                .unwrap();
            assert!(
                compiled.status.success(),
                "{compiler} {optimization}: {}",
                String::from_utf8_lossy(&compiled.stderr)
            );
            let run = Command::new(&executable).capped_output().unwrap();
            assert!(run.status.success(), "{compiler} {optimization}: exit {:?}", run.status.code());
        }
    }
    assert!(compiled_any, "the round trip requires a C compiler");
}
