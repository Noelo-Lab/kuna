//! A flag's choice between two strings prints as a select that computes what
//! the function did for both values of the flag.

use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

fn image() -> Vec<u8> {
    let xml = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/stages/kuna-iteregion-truthselect.xml"
    ));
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
        "function 0x100080=use",
        "--assert",
        "prototype use void use(char *s)",
        "--assert",
        "readonly 0x101000+25",
        "--assert-strict",
        "--json",
    ]);
    assert_eq!(status, 0, "{stderr}");
    let result: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(result["functions"][0]["error"].is_null(), "{stdout}");
    result["functions"][0]["code"].as_str().unwrap().to_string()
}

#[test]
fn a_flag_choosing_between_two_strings_round_trips_as_a_select() {
    let binary = common::scratch_file("flag-select", "bin");
    std::fs::write(&binary, image()).unwrap();
    let pick = decompile(&binary, "0x100000", "pick", "void pick(int cancel)");
    let size = decompile(&binary, "0x100020", "size", "void size(int n)");
    assert!(pick.contains(r#"s = (!cancel) ? "request" : "cancel";"#), "{pick}");
    assert!(size.contains(r#"s = (n <= 5) ? "small" : "big";"#), "{size}");
    let program = format!(
        r#"
#include <string.h>
static const char *seen;
void use(char *s) {{ seen = s; }}
{pick}
{size}
int main(void) {{
    pick(1); if (strcmp(seen, "cancel")) return 1;
    pick(0); if (strcmp(seen, "request")) return 2;
    size(6); if (strcmp(seen, "big")) return 3;
    size(5); if (strcmp(seen, "small")) return 4;
    size(-7); if (strcmp(seen, "small")) return 5;
    return 0;
}}
"#
    );
    let source = common::scratch_file("flag-select", "c");
    std::fs::write(&source, program).unwrap();
    for compiler in ["gcc", "clang"] {
        if process::optional_output(Command::new(compiler).arg("--version")).is_none() {
            continue;
        }
        for optimization in ["-O0", "-O2"] {
            let executable = common::scratch_file("flag-select", "exe");
            let compiled = Command::new(compiler)
                .args([optimization, "-std=c11"])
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
}
