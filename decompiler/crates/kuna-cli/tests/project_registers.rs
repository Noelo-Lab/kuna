//! A project export declares the registers its C names as variables, so the
//! export compiles. The AArch64 image below reads `mpidr_el1` and sets bits in
//! `daif` in `sub_10000`, reads `mpidr_el1` again in its caller `sub_10020`,
//! and stores the stack pointer it was entered with in `sub_1003c`:
//!
//! ```text
//! 10000: mrs x0, mpidr_el1; mrs x1, daif; mov x2, #0x3c0; orr x1, x1, x2
//!        msr daif, x1; lsr x0, x0, #8; and x0, x0, #0xff; ret
//! 10020: stp x29, x30, [sp, #-16]!; mov x29, sp; bl 10000; mrs x1, mpidr_el1
//!        add x0, x0, x1; ldp x29, x30, [sp], #16; ret
//! 1003c: mov x1, sp; str x1, [x0]; ret
//! ```
use crate::common;
use common::process::{self, Capped};
use std::process::Command;

const WORDS: [u32; 18] = [
    0xd53800a0, 0xd53b4221, 0xd2807802, 0xaa020021, 0xd51b4221, 0xd348fc00, 0x92401c00, 0xd65f03c0,
    0xa9bf7bfd, 0x910003fd, 0x97fffff6, 0xd53800a1, 0x8b010000, 0xa8c17bfd, 0xd65f03c0,
    0x910003e1, 0xf9000001, 0xd65f03c0,
];

#[test]
fn an_export_declares_the_registers_its_code_names() {
    let image = common::scratch_file("sysreg", "bin");
    std::fs::write(&image, WORDS.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    let dir = common::scratch_file("sysreg", "out");
    let specs = common::repo_root().join("specs");
    let (_stdout, stderr, code) = common::run_kuna(&[
        "decompile-project",
        image.to_str().unwrap(),
        "--raw-image",
        "--target",
        "AARCH64:LE:64:v8A",
        "--base",
        "0x10000",
        "--entry",
        "0x10020",
        "--entry",
        "0x1003c",
        "-o",
        dir.to_str().unwrap(),
        "--sleighpath",
        specs.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "kuna decompile-project: {stderr}");
    let stem = image.file_name().unwrap().to_str().unwrap();
    let c = dir.join(format!("{stem}.c"));
    let body = std::fs::read_to_string(&c).unwrap();
    let header = std::fs::read_to_string(dir.join(format!("{stem}.h"))).unwrap();
    for name in ["mpidr_el1", "daif", "Register00000008"] {
        assert!(body.contains(name), "the export names no {name}:\n{body}");
        let declared: Vec<&str> =
            header.lines().filter(|line| line.starts_with("extern ") && line.ends_with(&format!(" {name};"))).collect();
        assert_eq!(declared.len(), 1, "{name} is not declared once:\n{header}");
    }
    assert!(header.contains("extern undefined8 mpidr_el1;\n"), "{header}");

    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("an_export_declares_the_registers_its_code_names: skipping cc (no `cc`)");
        return;
    }
    let out = Command::new("cc")
        .env("LC_ALL", "C")
        .args(["-std=c11", "-fsyntax-only", "-Werror=implicit-function-declaration"])
        .args(common::CC_GCC15_DEMOTE)
        .arg(&c)
        .capped_output()
        .expect("spawn cc");
    let stderr = String::from_utf8_lossy(&out.stderr);
    for name in ["mpidr_el1", "daif", "Register00000008"] {
        assert!(!stderr.contains(&format!("'{name}' undeclared")), "{name} is undeclared:\n{stderr}");
    }
}
