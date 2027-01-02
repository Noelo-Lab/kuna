//! When mixed boolean-arithmetic is simplified: `--mba`, `--deobfuscate` and
//! `--option mba`, on a function that runs `(a ^ b) + (a & b) * 2` in its own
//! virtual machine.

use crate::common;

const RESPELLED: &str = "return (a0 ^ a1) + (a0 & a1) * 2;";
const PLAIN: &str = "return a0 + a1;";
const INTERPRETER: &str = "switch(";

fn printed(command: &str, flags: &[&str]) -> String {
    let binary = common::fixture("devirt_mba_x86_64");
    let name = "respelled_then_virtualized";
    let mut argv = vec![command, binary.as_str()];
    argv.extend(if command == "decompile" { vec![name] } else { vec!["--functions", name] });
    argv.extend(flags);
    let (stdout, stderr, status) = common::run_kuna(&argv);
    assert_eq!(status, 0, "{flags:?}: {stderr}");
    stdout
}

#[test]
fn the_arithmetic_is_simplified_only_where_it_is_asked_for() {
    for (flags, expected) in [
        (&[][..], RESPELLED),
        (&["--deobfuscate", "auto"], RESPELLED),
        (&["--deobfuscate", "devirtualize"], PLAIN),
        (&["--deobfuscate", "devirtualize,mba"], PLAIN),
        (&["--deobfuscate", "mba"], INTERPRETER),
        (&["--mba"], PLAIN),
        (&["--deobfuscate", "off", "--mba"], INTERPRETER),
        (&["--deobfuscate", "devirtualize", "--option", "mba", "off"], RESPELLED),
        (&["--option", "mba", "off", "--mba"], RESPELLED),
    ] {
        for command in ["decompile", "decompile-all"] {
            let text = printed(command, flags);
            for body in [RESPELLED, PLAIN, INTERPRETER] {
                assert_eq!(text.contains(body), body == expected, "{command} {flags:?} {body}: {text}");
            }
        }
    }
}

#[test]
fn a_jvm_input_refuses_the_flag_as_it_refuses_deobfuscate() {
    let class = common::repo_root().join("decompiler/managed/kuna-jvm/corpus/classes/custom/JsHurt.class");
    for flags in [&["--mba"][..], &["--deobfuscate", "devirtualize"]] {
        let mut argv = vec!["decompile-all", class.to_str().unwrap()];
        argv.extend(flags);
        let (_, stderr, status) = common::run_kuna(&argv);
        assert_eq!(status, 2, "{stderr}");
        assert!(stderr.contains(&format!("unknown option {}", flags[0])), "{stderr}");
    }
}
