//! A conditional value an unoptimized function computes over a short-circuit
//! test, and two on one test, print as the selects they were written as and
//! compute what the functions did.

use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

fn image() -> Vec<u8> {
    let xml = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tests/stages/kuna-iteregion-chain.xml"));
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
        "function 0x10010d=use",
        "--assert",
        "prototype use void use(int x)",
        "--assert",
        "function 0x100117=use2",
        "--assert",
        "prototype use2 void use2(int x, int y)",
        "--assert-strict",
        "--json",
    ]);
    assert_eq!(status, 0, "{stderr}");
    let result: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(result["functions"][0]["error"].is_null(), "{stdout}");
    result["functions"][0]["code"].as_str().unwrap().to_string()
}

#[test]
fn a_select_over_a_short_circuit_test_round_trips() {
    let binary = common::scratch_file("chain-select", "bin");
    std::fs::write(&binary, image()).unwrap();
    let chain = decompile(&binary, "0x100000", "chain", "int chain(int a, int b)");
    let either = decompile(&binary, "0x10005b", "either", "void either(int a, int b)");
    let pair = decompile(&binary, "0x100089", "pair", "void pair(int c)");
    assert!(chain.contains("((a) && (b)) ? 4 : 5;"), "{chain}");
    assert!(either.contains("((a <= 2) && (!b)) ? 6 : a;"), "{either}");
    assert!(pair.contains("(c) ? 1 : 2;") && pair.contains("(c) ? 10 : 0x14;") && !pair.contains("if ("), "{pair}");
    let program = format!(
        r#"
static int seen_x, seen_y;
void use(int x) {{ seen_x = x; }}
void use2(int x, int y) {{ seen_x = x; seen_y = y; }}
{chain}
{either}
{pair}
int main(void) {{
    static const int v[] = {{-3, 0, 1, 2, 3, 7}};
    for (int i = 0; i < 6; i++) {{
        for (int j = 0; j < 6; j++) {{
            int a = v[i], b = v[j];
            if (chain(a, b) != ((a && b) ? 4 : 5) + 1) return 1;
            either(a, b);
            if (seen_x != ((a > 2 || b) ? a : 6)) return 2;
        }}
        pair(v[i]);
        if (seen_x != (v[i] ? 10 : 20) || seen_y != (v[i] ? 1 : 2)) return 3;
    }}
    return 0;
}}
"#
    );
    let source = common::scratch_file("chain-select", "c");
    std::fs::write(&source, program).unwrap();
    let mut compiled_any = false;
    for compiler in ["gcc", "clang"] {
        if process::optional_output(Command::new(compiler).arg("--version")).is_none() {
            continue;
        }
        compiled_any = true;
        for optimization in ["-O0", "-O2"] {
            let executable = common::scratch_file("chain-select", "exe");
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
