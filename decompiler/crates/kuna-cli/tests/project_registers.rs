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

/// Carmel: a frame save in the first issue stores at the entry stack pointer,
/// unless a load of `sp` is still in flight. The export wrote those pointers to
/// `Register0074`, which the header declares as an integer. The pointer is a
/// local, and the word it starts at is one too.
///
/// ```text
/// 40: link(r1,-5); nop; r1 -= 1; *r1++ = a0l; nop; leave(r1); return
/// ```
#[test]
fn an_export_assigns_no_pointer_to_the_stack_pointer() {
    const N: u32 = 0x2bec00;
    let words = [
        0xbffffb, 0xc60287, N, N, 0x2c8060, N, 0x315220, N, N, N, 0x2c5802, N, 0x2bd800, N,
    ];
    let image = common::scratch_file("joined-sp", "bin");
    let bytes: Vec<u8> = words.iter().flat_map(|w: &u32| w.to_le_bytes().into_iter().take(3)).collect();
    std::fs::write(&image, bytes).unwrap();
    let dir = common::scratch_file("joined-sp", "out");
    let (_stdout, stderr, code) = common::run_kuna(&[
        "decompile-project",
        image.to_str().unwrap(),
        "--raw-image",
        "--target",
        "Carmel:LE:24:default",
        "--base",
        "0x40",
        "--entry",
        "0x40",
        "-o",
        dir.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "kuna decompile-project: {stderr}");
    let stem = image.file_name().unwrap().to_str().unwrap();
    let body = std::fs::read_to_string(dir.join(format!("{stem}.c"))).unwrap();
    let header = std::fs::read_to_string(dir.join(format!("{stem}.h"))).unwrap();
    assert!(!body.contains("Register0074") && !header.contains("Register0074"), "{header}\n{body}");

    let word = body.lines().find_map(|line| line.trim().strip_suffix("; // stack + 0x0"));
    let word = word.and_then(|decl| decl.rsplit([' ', '*']).next()).unwrap_or_else(|| panic!("no local at sp:\n{body}"));
    let pointer = body.lines().find_map(|line| line.trim().strip_suffix(&format!(" = &{word};")));
    let pointer = pointer.unwrap_or_else(|| panic!("no address of {word}:\n{body}"));
    for loaded in ["pendingSp", "olderSp"] {
        let assigned = |line: &str| line.trim().starts_with(&format!("{pointer} = (")) && line.ends_with(&format!("*){loaded};"));
        assert!(body.lines().any(assigned), "{pointer} does not take {loaded}:\n{body}");
    }
    assert!(body.contains(&format!("*{pointer} = ")), "no store through {pointer}:\n{body}");
}
