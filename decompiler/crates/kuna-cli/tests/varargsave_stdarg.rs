//! The project header includes `<stdarg.h>` only for an export whose printer emitted a folded
//! AArch64 `va_start`. Its `va_start` is a two-argument macro, so a recovered function of that
//! name (`int va_start(int flag)`) would not compile beside it, and an AArch64 export that holds
//! one folds nothing.
use crate::common;
use common::process;
use std::process::Command;

fn export(fixture: &str, stem: &str) -> (String, String, std::path::PathBuf) {
    let dir = common::scratch_file(stem, "dir");
    std::fs::create_dir_all(&dir).unwrap();
    let image = common::fixture(fixture);
    let name = std::path::Path::new(&image).file_name().unwrap().to_str().unwrap().to_owned();
    let mut command = Command::new(env!("CARGO_BIN_EXE_kuna"));
    command
        .args(["decompile-project", &image, "--sleighpath"])
        .arg(common::repo_root().join("specs"))
        .arg("-o")
        .arg(&dir);
    process::required_output(&mut command);
    let header = std::fs::read_to_string(dir.join(format!("{name}.h"))).unwrap();
    let body = std::fs::read_to_string(dir.join(format!("{name}.c"))).unwrap();
    (header, body, dir)
}

#[test]
fn an_export_with_no_fold_leaves_stdarg_out_and_a_function_named_va_start_compiles() {
    let (header, body, dir) = export("varargsave_stdarg_name_x86_64", "stdarg-name");
    assert!(!header.contains("<stdarg.h>"), "{header}");
    assert!(body.contains("int va_start(int a0)"), "{body}");
    compiles_with_gcc(&dir, "varargsave_stdarg_name_x86_64.c");
}

/// clang treats `va_start` as a builtin with or without the header; GCC does not.
fn compiles_with_gcc(dir: &std::path::Path, source: &str) {
    let gnu = process::optional_output(Command::new("gcc").arg("--version"))
        .is_some_and(|out| String::from_utf8_lossy(&out.stdout).contains("Free Software Foundation"));
    if !gnu {
        return;
    }
    process::required_output(
        Command::new("gcc").args(["-fsyntax-only", "-std=gnu17", "-w", "-I"]).arg(dir).arg(dir.join(source)),
    );
}

#[test]
fn an_aarch64_export_holding_a_function_named_va_start_folds_nothing() {
    let (header, body, _dir) = export("varargsave_stdarg_mixed_a64", "stdarg-mixed");
    assert!(!header.contains("<stdarg.h>"), "{header}");
    assert!(!body.contains("va_start(*(va_list *)"), "{body}");
    assert!(body.contains("int va_start(int a0)"), "{body}");
    assert!(
        body.contains("Did not fold the va_start register saves: the program holds a function named `va_start`"),
        "{body}"
    );
}

#[test]
fn an_export_with_a_folded_va_start_includes_stdarg() {
    let (header, body, _dir) = export("varargsave_stdarg_a64", "stdarg-fold");
    assert!(body.contains("va_start(*(va_list *)"), "{body}");
    assert!(header.contains("#include <stdarg.h>\n"), "{header}");
}
