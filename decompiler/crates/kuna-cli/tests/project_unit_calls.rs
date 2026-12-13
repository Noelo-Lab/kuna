//! A project export declares the p-code helpers (`SCARRY4`, `SUB168`),
//! user-defined operations (`invalidInstructionException`) and decode-failure
//! halts (`halt_baddata`) its C calls for code that defines
//! `KUNA_DECLARE_HELPERS`, and its `undefined16` takes arithmetic, so the
//! export compiles as C11 and as C2x, where `T f();` stops meaning "any
//! arguments". `checked_arith_x86_64`'s `scale` checks its add with SCARRY4 and
//! traps with `ud1`; `argclobber_pair_x86_64`'s `mk` returns a 16-byte rax:rdx
//! pair, which its caller splits with SUB168; `pseudo_names_x86_64`'s
//! `undecodable` holds a byte x86-64 does not decode.
use crate::common;
use common::process::{self, Capped};
use std::path::PathBuf;
use std::process::Command;

fn export(fixture: &str) -> PathBuf {
    let dir = common::scratch_file(fixture, "kuna");
    let specs = common::repo_root().join("specs");
    let (_stdout, stderr, code) = common::run_kuna(&[
        "decompile-project",
        &common::fixture(fixture),
        "-o",
        dir.to_str().unwrap(),
        "--sleighpath",
        specs.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "kuna decompile-project {fixture}: {stderr}");
    dir
}

fn declares(header: &str, name: &str) -> bool {
    header.lines().any(|line| {
        line.starts_with("extern ")
            && line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|word| word == name)
    })
}

#[test]
fn an_export_that_calls_helpers_and_operations_compiles() {
    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("an_export_that_calls_helpers_and_operations_compiles: skipping (no `cc`)");
        return;
    }
    for (fixture, names) in [
        ("checked_arith_x86_64", &["SCARRY4", "invalidInstructionException"][..]),
        ("argclobber_pair_x86_64", &["SUB168"][..]),
        ("pseudo_names_x86_64", &["halt_baddata"][..]),
    ] {
        let dir = export(fixture);
        let c = dir.join(format!("{fixture}.c"));
        let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
        let body = std::fs::read_to_string(&c).unwrap();
        for name in names {
            assert!(body.contains(&format!("{name}(")), "{fixture} calls no {name}:\n{body}");
            assert!(declares(&header, name), "{fixture}'s header does not declare {name}:\n{header}");
        }
        for standard in ["-std=c11", "-std=c2x"] {
            let out = Command::new("cc")
                .args([standard, "-fsyntax-only"])
                .args(common::CC_GCC15_DEMOTE)
                .args(["-Werror=implicit-function-declaration", "-Werror=undef", "-DKUNA_DECLARE_HELPERS"])
                .arg(&c)
                .capped_output()
                .expect("spawn cc");
            assert!(
                out.status.success(),
                "{fixture}'s export failed cc {standard}:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

/// A jump stub forwards whatever its caller passes, so an export gives one kuna
/// recovered `(void)` for the parameter list `(KUNA_ANY_ARGS)`, in its prototype
/// and its definition, and declares the GOT slot a PLT stub jumps through, but
/// not the code address a jump names. `plt_import_x86_64`'s `main` calls
/// `strfry` through its PLT stub, which jumps through the GOT slot 0x10024f8;
/// `jump_stubs_x86_64`'s `main` passes two arguments to each of
/// `endbr64; jmp *slot`, `endbr64; bnd jmp *slot` and `jmp *slot`. Each `_start`
/// ends in `jmp .`, at 0x10013ce and 0x10012fe.
#[test]
fn an_export_that_calls_through_jump_stubs_compiles() {
    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("an_export_that_calls_through_jump_stubs_compiles: skipping (no `cc`)");
        return;
    }
    for (fixture, stubs, slots, branch_target) in [
        ("plt_import_x86_64", &["strfry"][..], &["dat_10024f8"][..], "dat_10013ce"),
        ("jump_stubs_x86_64", &["ibt_stub", "bnd_stub", "plain_stub"][..], &[][..], "dat_10012fe"),
    ] {
        let dir = export(fixture);
        let c = dir.join(format!("{fixture}.c"));
        let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
        let body = std::fs::read_to_string(&c).unwrap();
        for stub in stubs {
            let open = format!("{stub}(KUNA_ANY_ARGS)");
            assert!(
                header.lines().any(|line| line.ends_with(&format!(" {open};")) || line.ends_with(&format!("*{open};"))),
                "{fixture}'s header does not declare {open}:\n{header}"
            );
            let lines: Vec<&str> = body.lines().collect();
            assert!(
                lines.windows(2).any(|pair| pair[0].contains(&open) && !pair[0].ends_with(';') && pair[1] == "{"),
                "{fixture} does not define {open}:\n{body}"
            );
            let void = format!("{stub}(void)");
            assert!(!header.contains(&void) && !body.contains(&void), "{fixture} keeps {void}");
        }
        for slot in slots {
            assert!(declares(&header, slot), "{fixture}'s header does not declare {slot}:\n{header}");
        }
        assert!(!declares(&header, branch_target), "{fixture}'s header declares {branch_target}:\n{header}");
        for standard in ["-std=c11", "-std=c2x"] {
            if !defines_any_args(&dir, fixture, standard) {
                eprintln!("{fixture}: skipping cc {standard}, which cannot define a function taking any arguments");
                continue;
            }
            let out = Command::new("cc")
                .args([standard, "-fsyntax-only"])
                .args(common::CC_GCC15_DEMOTE)
                .args(["-Werror=implicit-function-declaration", "-Werror=undef", "-DKUNA_DECLARE_HELPERS"])
                .arg(&c)
                .capped_output()
                .expect("spawn cc");
            assert!(
                out.status.success(),
                "{fixture}'s export failed cc {standard}:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

/// A data import the code reads through its GOT slot prints by the import's
/// name, so an export declares it, `extern T name;`, at the type the code reads
/// it at. `elf_gotdata_*.so` read `imported_counter`, `environ` and `stdout`
/// through slots they leave undefined, as an arm64 program reads `stderr`.
#[test]
fn an_export_declares_the_data_imports_it_reads_through_their_got_slots() {
    for fixture in ["elf_gotdata_x86_64.so", "elf_gotdata_aarch64.so"] {
        let dir = export(fixture);
        let c = dir.join(format!("{fixture}.c"));
        let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
        let body = std::fs::read_to_string(&c).unwrap();
        for name in ["imported_counter", "environ", "stdout"] {
            assert!(body.contains(name), "{fixture} does not read {name}:\n{body}");
            let object = |line: &str| {
                line.starts_with("extern ") && !line.contains('(') && line.ends_with(&format!("{name};"))
            };
            assert!(header.lines().any(object), "{fixture}'s header does not declare the object {name}:\n{header}");
        }
        if process::optional_output(Command::new("cc").arg("--version")).is_none() {
            continue;
        }
        let out = Command::new("cc")
            .args(["-std=c11", "-fsyntax-only"])
            .args(common::CC_GCC15_DEMOTE)
            .args(["-Werror=implicit-function-declaration", "-Werror=undef", "-DKUNA_DECLARE_HELPERS"])
            .arg(&c)
            .capped_output()
            .expect("spawn cc");
        assert!(out.status.success(), "{fixture}'s export failed cc:\n{}", String::from_utf8_lossy(&out.stderr));
        assert_declared_width(&dir, fixture, "imported_counter", 4);
    }
}

/// The header declares `name` at `size` bytes: a declaration `cc` accepts at
/// any width would let a read of the wrong byte count through (`extern short`
/// compiles `return imported_counter;` too).
fn assert_declared_width(dir: &std::path::Path, fixture: &str, name: &str, size: usize) {
    let probe = dir.join(format!("{name}_width.c"));
    let text = format!(
        "#include \"{fixture}.h\"\n_Static_assert(sizeof({name}) == {size}, \"{name} is not {size} bytes\");\n"
    );
    std::fs::write(&probe, text).unwrap();
    let out = Command::new("cc")
        .args(["-std=c11", "-fsyntax-only"])
        .args(common::CC_GCC15_DEMOTE)
        .arg("-I")
        .arg(dir)
        .arg(&probe)
        .capped_output()
        .expect("spawn cc");
    assert!(out.status.success(), "{fixture}'s header declares {name} at the wrong width:\n{}", String::from_utf8_lossy(&out.stderr));
}

/// `cc -std=c11 -fsyntax-only` on the export of `fixture` in `dir`, with `flags`.
fn compile_export(dir: &std::path::Path, fixture: &str, flags: &[&str]) -> std::process::Output {
    Command::new("cc")
        .args(["-std=c11", "-fsyntax-only"])
        .args(common::CC_GCC15_DEMOTE)
        .args(flags)
        .arg(dir.join(format!("{fixture}.c")))
        .capped_output()
        .expect("spawn cc")
}

/// Lines of the header that declare `name` as an object: `extern T name;`.
fn object_lines<'h>(header: &'h str, name: &str) -> Vec<&'h str> {
    header
        .lines()
        .filter(|line| line.starts_with("extern ") && !line.contains('(') && line.ends_with(&format!("{name};")))
        .collect()
}

/// A data import the code only takes the address of, `wait(&imported_counter)`,
/// is declared at the type that address points to: nothing reads the object, so
/// the declaration comes from the address alone. The whole unit compiles with
/// `wait(int *)` declared and incompatible pointer types an error, so a
/// declaration at another type, `extern float imported_counter;` too, fails it.
#[test]
fn an_export_declares_a_data_import_whose_address_is_all_it_takes() {
    for fixture in ["elf_gotaddr_x86_64.so", "elf_gotaddr_aarch64.so"] {
        let dir = export(fixture);
        let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
        let body = std::fs::read_to_string(dir.join(format!("{fixture}.c"))).unwrap();
        assert!(body.contains("(&imported_counter)"), "{fixture} does not take the address:\n{body}");
        assert!(
            body.lines().any(|line| line.starts_with("int wait(int *")),
            "{fixture} does not define wait(int *):\n{body}"
        );
        assert!(!object_lines(&header, "imported_counter").is_empty(), "{fixture}'s header does not declare imported_counter:\n{header}");
        if process::optional_output(Command::new("cc").arg("--version")).is_some() {
            assert_declared_width(&dir, fixture, "imported_counter", 4);
            let out = compile_export(
                &dir,
                fixture,
                &["-Werror=incompatible-pointer-types", "-Werror=implicit-function-declaration", "-Werror=undef", "-DKUNA_DECLARE_HELPERS"],
            );
            assert!(out.status.success(), "{fixture}'s export failed cc:\n{}", String::from_utf8_lossy(&out.stderr));
        }
    }
}

/// An address that points to no sized type (`free(&imported_blob)`, a `void *`
/// parameter) is no candidate for a declaration: the header declares nothing,
/// so the unit fails to compile on the name instead of compiling at a guess.
/// (Two sized pointees for one import are covered below the export: the
/// collector's `every_sized_pointee_of_one_import_is_kept_and_an_unsized_one_is_not`
/// and the header's `two_address_only_pointees_in_one_function_are_left_undeclared`.)
#[test]
fn an_export_does_not_guess_the_type_of_an_import_whose_address_is_untyped() {
    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("an_export_does_not_guess_the_type_of_an_import_whose_address_is_untyped: skipping (no `cc`)");
        return;
    }
    for fixture in ["elf_gotedge_x86_64.so", "elf_gotedge_aarch64.so"] {
        let dir = export(fixture);
        let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
        let body = std::fs::read_to_string(dir.join(format!("{fixture}.c"))).unwrap();
        assert!(body.contains("&imported_blob"), "{fixture} does not take imported_blob's address:\n{body}");
        assert!(body.contains("&imported_pair"), "{fixture} does not take imported_pair's address:\n{body}");
        assert!(object_lines(&header, "imported_blob").is_empty(), "{fixture} declares imported_blob at a guess:\n{header}");
        let out = compile_export(
            &dir,
            fixture,
            &["-Werror=incompatible-pointer-types", "-Werror=implicit-function-declaration", "-DKUNA_DECLARE_HELPERS"],
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && stderr.contains("imported_blob"), "{fixture} compiles with no type for imported_blob:\n{stderr}");
    }
}

/// An import named like a macro of the recompile prelude, `NULL` here, cannot be
/// declared, since the preprocessor would rewrite `extern void *NULL;`. The
/// export refuses the function that reads it, with a reason that names the prelude macro,
/// and still compiles: the header never declares the name, and the function that
/// reads an ordinary import is exported as before.
#[test]
fn an_export_refuses_a_function_that_reads_a_data_import_named_like_a_prelude_macro() {
    for fixture in ["elf_gotnull_x86_64.so", "elf_gotnull_aarch64.so"] {
        let dir = export(fixture);
        let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
        let body = std::fs::read_to_string(dir.join(format!("{fixture}.c"))).unwrap();
        let refusal = body
            .lines()
            .find(|line| line.starts_with("// Function: get_null @") && line.contains("(error:"))
            .unwrap_or_else(|| panic!("{fixture} does not refuse get_null:\n{body}"));
        assert!(refusal.contains("`NULL`") && refusal.contains("macro of the recompile prelude"), "{refusal}");
        assert!(!body.contains("return (void *)NULL"), "{fixture} still reads NULL:\n{body}");
        assert!(!header.lines().any(|line| line.starts_with("extern") && line.contains("NULL")), "{fixture}'s header declares NULL:\n{header}");
        assert!(body.contains("return imported_counter;"), "{fixture} lost get_counter:\n{body}");
        assert!(!object_lines(&header, "imported_counter").is_empty(), "{fixture}'s header does not declare imported_counter:\n{header}");
        if process::optional_output(Command::new("cc").arg("--version")).is_some() {
            let out = compile_export(&dir, fixture, &["-Werror=implicit-function-declaration", "-Werror=undef", "-DKUNA_DECLARE_HELPERS"]);
            assert!(out.status.success(), "{fixture}'s export failed cc:\n{}", String::from_utf8_lossy(&out.stderr));
        }
    }
}

/// An AArch64 PLT entry is a jump stub too: `adrp x16; ldr x17, [x16]; add x16;
/// br x17` loads the import's GOT slot and branches through it, so it forwards
/// whatever its caller passes. `plt_import_aarch64`'s `main` calls `strfry`
/// through one with an argument, which a `(void)` stub refuses,
/// `plt_import_aarch64_bti_pac`'s entry opens with `bti c` and authenticates with
/// `autia1716` before its `br x17`, and `plt_import_aarch64_lld_pauth`'s is
/// lld's PAuth ABI entry, which ends `braa x17, x16` and has a nonzero slot
/// offset.
#[test]
fn an_aarch64_plt_stub_takes_any_arguments() {
    for fixture in ["plt_import_aarch64", "plt_import_aarch64_bti_pac", "plt_import_aarch64_lld_pauth"] {
        an_aarch64_plt_stub_of(fixture);
    }
}

fn an_aarch64_plt_stub_of(fixture: &str) {
    let dir = export(fixture);
    let c = dir.join(format!("{fixture}.c"));
    let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
    let body = std::fs::read_to_string(&c).unwrap();
    let open = "strfry(KUNA_ANY_ARGS)";
    assert!(header.lines().any(|line| line.ends_with(&format!(" {open};"))), "{header}");
    let lines: Vec<&str> = body.lines().collect();
    assert!(
        lines.windows(2).any(|pair| pair[0].ends_with(open) && pair[1] == "{"),
        "{fixture} does not define {open}:\n{body}"
    );
    assert!(!header.contains("strfry(void)") && !body.contains("strfry(void)"), "{header}\n{body}");
    assert!(body.contains("strfry(v1)") || body.contains("strfry(&"), "main passes strfry its buffer:\n{body}");
    if process::optional_output(Command::new("cc").arg("--version")).is_some() {
        let out = Command::new("cc")
            .args(["-std=c11", "-fsyntax-only", "-DKUNA_DECLARE_HELPERS"])
            .arg(&c)
            .capped_output()
            .expect("spawn cc");
        let stderr = String::from_utf8_lossy(&out.stderr);
        let refused = |line: &str| line.contains("error") && line.contains("too many arguments");
        assert!(!stderr.lines().any(refused), "{stderr}");
    }
}

/// The same four instructions are no stub where no import is bound to them:
/// `plt_shaped_aarch64`'s `plt_shaped` is `adrp x16; ldr x17, [x16, #off]; add
/// x16, x16, #off; br x17` through a pointer in `.data`, in a static program, so
/// the loader names it for no import. The export keeps its `(void)`: the shape
/// alone, without the loader's import identity, opens nothing.
#[test]
fn an_aarch64_function_shaped_like_a_plt_entry_but_bound_to_no_import_keeps_void() {
    let fixture = "plt_shaped_aarch64";
    let dir = export(fixture);
    let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
    let body = std::fs::read_to_string(dir.join(format!("{fixture}.c"))).unwrap();
    assert!(header.lines().any(|line| line.ends_with(" plt_shaped(void);")), "{header}");
    assert!(
        body.lines().any(|line| line.ends_with(" plt_shaped(void)")),
        "{fixture} does not define plt_shaped(void):\n{body}"
    );
    assert!(!header.contains("plt_shaped(KUNA_ANY_ARGS)") && !body.contains("plt_shaped(KUNA_ANY_ARGS)"), "{header}\n{body}");
}

/// Can `cc` at `standard` define a function as taking `(KUNA_ANY_ARGS)` and
/// then call it with arguments? gcc before 13 cannot at `-std=c2x`: it rejects
/// `f(...)` and reads the definition `f()` as taking nothing.
fn defines_any_args(dir: &std::path::Path, fixture: &str, standard: &str) -> bool {
    let probe = dir.join("defines_any_args.c");
    let text = format!(
        "#include \"{fixture}.h\"\nint kuna_probe(KUNA_ANY_ARGS) {{ return 0; }}\n\
         int kuna_probe_call(void) {{ return kuna_probe(1); }}\n"
    );
    std::fs::write(&probe, text).unwrap();
    let out = Command::new("cc").args([standard, "-fsyntax-only"]).arg(&probe).capped_output().expect("spawn cc");
    out.status.success()
}

/// A jump stub whose prototype a library declaration gave keeps it: its callers
/// pass what that prototype says. `noreturn_propagate_x86_64`'s `abort` is GNU
/// ld's `endbr64; bnd jmp *slot` `.plt.sec` stub, and `abort` takes nothing.
#[test]
fn a_jump_stub_with_a_declared_prototype_keeps_it() {
    let fixture = "noreturn_propagate_x86_64";
    let dir = export(fixture);
    let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
    let body = std::fs::read_to_string(dir.join(format!("{fixture}.c"))).unwrap();
    assert!(header.lines().any(|line| line == "void abort(void);"), "{fixture}'s header:\n{header}");
    assert!(body.lines().any(|line| line == "void abort(void)"), "{fixture}:\n{body}");
    assert!(!header.contains("abort(KUNA_ANY_ARGS)") && !body.contains("abort(KUNA_ANY_ARGS)"));
}

/// A call through an import's GOT slot prints as a call by the import's name,
/// so an export declares an import no prototype table lists as taking any
/// arguments, at the type of its call's output, whether or not the including
/// code defines `KUNA_DECLARE_HELPERS`. `got_import_x86_64`'s `_start` hands
/// `main` to `__libc_start_main` through its slot, as glibc's crt1.o does, and
/// `main` returns 1 more than `got_value` returns.
#[test]
fn an_export_that_calls_imports_through_their_got_slots_compiles() {
    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("an_export_that_calls_imports_through_their_got_slots_compiles: skipping (no `cc`)");
        return;
    }
    let fixture = "got_import_x86_64";
    let dir = export(fixture);
    let c = dir.join(format!("{fixture}.c"));
    let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
    let body = std::fs::read_to_string(&c).unwrap();
    for (name, declaration) in [
        ("__libc_start_main", "extern void __libc_start_main(KUNA_ANY_ARGS);"),
        ("got_value", "extern undefined4 got_value(KUNA_ANY_ARGS);"),
    ] {
        assert!(body.contains(&format!("{name}(")), "{fixture} calls no {name}:\n{body}");
        assert!(header.lines().any(|line| line == declaration), "{fixture}'s header lacks {declaration}:\n{header}");
    }
    for standard in ["-std=c11", "-std=c2x"] {
        let out = Command::new("cc")
            .args([standard, "-fsyntax-only"])
            .args(common::CC_GCC15_DEMOTE)
            .args(["-Werror=implicit-function-declaration", "-Werror=undef"])
            .arg(&c)
            .capped_output()
            .expect("spawn cc");
        assert!(
            out.status.success(),
            "{fixture}'s export failed cc {standard}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// A body prints a null pointer as `NULL`, so an export's prelude declares it.
/// `calleescratchbody_x86_64`'s `chkstk`, MSVC's stack probe, sets the limit it
/// computes to a null pointer when the frame it is asked for is larger than the
/// address space below the stack (`cmovc` on the unsigned underflow). The test
/// compiles the export; it does not run the probe.
#[test]
fn an_export_whose_body_prints_null_compiles() {
    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("an_export_whose_body_prints_null_compiles: skipping (no `cc`)");
        return;
    }
    let fixture = "calleescratchbody_x86_64";
    let dir = export(fixture);
    let c = dir.join(format!("{fixture}.c"));
    let body = std::fs::read_to_string(&c).unwrap();
    assert!(body.contains(" = NULL;"), "{fixture} prints no NULL:\n{body}");
    for standard in ["-std=c11", "-std=c2x"] {
        let out = Command::new("cc")
            .args([standard, "-fsyntax-only"])
            .args(common::CC_GCC15_DEMOTE)
            .args(["-Werror=implicit-function-declaration", "-Werror=undef", "-DKUNA_DECLARE_HELPERS"])
            .arg(&c)
            .capped_output()
            .expect("spawn cc");
        assert!(
            out.status.success(),
            "{fixture}'s export failed cc {standard}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
