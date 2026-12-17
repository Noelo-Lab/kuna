use std::path::PathBuf;
use std::process::Command;

fn scan_list(extra: &[&str]) -> String {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/varhomes_copied_back_x86_64.elf");
    let out = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .arg("decompile-all")
        .arg(fixture)
        .args(["--filter", "^scan_list$"])
        .args(extra)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    stdout
}

// `result` is split into v1 and v4, which copy each other (`v1 = v4;` and
// `v4 = v1;`).  Both live in [rsp+0xc] (stack - 0x9c) through the loop;
// r12d holds the value only before the loop and after it.
#[test]
fn a_copy_a_variable_copies_back_is_named_for_their_shared_slot() {
    let out = scan_list(&[]);
    assert!(out.contains("      v1 = v4;\n") && out.contains("        v4 = v1;\n"), "{out}");
    assert!(out.contains("\n  int v1; // stack - 0x9c\n"), "{out}");
    assert!(out.contains("\n  int v4; // stack - 0x9c\n"), "{out}");
    let all = scan_list(&["--option", "varhomes", "all"]);
    assert!(all.contains("\n  int v1; // eax | r12d | stack - 0x9c\n"), "{all}");
}
