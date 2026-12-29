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

/// The same four instructions are a stub where no import is bound to them:
/// `plt_shaped_aarch64`'s `plt_shaped` is `adrp x16; ldr x17, [x16, #off]; add
/// x16, x16, #off; br x17` through a pointer in `.data`, in a static program, so
/// the loader names it for no import. kuna cannot read where the pointer goes,
/// so it does not follow the jump, and the function forwards what its caller
/// passed (`main` passes it 5): the export and decompile-all both state it as
/// taking any arguments, not the `(void)` nothing proved, as x86's one indirect
/// jump through memory is.
#[test]
fn an_aarch64_function_shaped_like_a_plt_entry_but_bound_to_no_import_takes_any_arguments() {
    let fixture = "plt_shaped_aarch64";
    let dir = export(fixture);
    let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
    let body = std::fs::read_to_string(dir.join(format!("{fixture}.c"))).unwrap();
    assert!(header.lines().any(|line| line.ends_with(" plt_shaped(KUNA_ANY_ARGS);")), "{header}");
    assert!(
        body.lines().any(|line| line.ends_with(" plt_shaped(KUNA_ANY_ARGS)")),
        "{fixture} does not define plt_shaped(KUNA_ANY_ARGS):\n{body}"
    );
    assert!(!header.contains("plt_shaped(void)") && !body.contains("plt_shaped(void)"), "{header}\n{body}");
    let specs = common::repo_root().join("specs");
    let (all, stderr, code) =
        common::run_kuna(&["decompile-all", &common::fixture(fixture), "--sleighpath", specs.to_str().unwrap()]);
    assert_eq!(code, 0, "kuna decompile-all {fixture}: {stderr}");
    assert!(all.contains("\nvoid plt_shaped(KUNA_ANY_ARGS)\n"), "{all}");
}

/// A PLT header, the lazy-binding trampoline at the start of `.plt`, is entered
/// from a lazily bound stub with the stub's caller's arguments still in
/// registers, and the dynamic linker's resolver hands them on. kuna cannot
/// follow its jump through `GOT+16`, so it takes any arguments, not `(void)`.
/// On x86-64 it is `push [GOT+8]; jmp [GOT+16]`: `gottailcall_x86_64.so`'s
/// `sub_1020`, which decompile-all finds. On AArch64 it is `stp x16, x30, [sp,
/// #-16]!` before an entry's four instructions: `plt_import_aarch64`'s `.plt` at
/// 0x4002c0, decompiled as asked from its first instruction and from its second.
#[test]
fn a_plt_header_takes_any_arguments() {
    let specs = common::repo_root().join("specs");
    let sleighpath = specs.to_str().unwrap();
    let fixture = "gottailcall_x86_64.so";
    let (all, stderr, code) = common::run_kuna(&["decompile-all", &common::fixture(fixture), "--sleighpath", sleighpath]);
    assert_eq!(code, 0, "kuna decompile-all {fixture}: {stderr}");
    assert!(all.contains("// Function: sub_1020 @ 0x1020\nvoid sub_1020(KUNA_ANY_ARGS)\n"), "{all}");
    let fixture = common::fixture("plt_import_aarch64");
    for address in ["0x4002c0", "0x4002c4"] {
        let (stdout, stderr, code) =
            common::run_kuna(&["decompile", &fixture, address, "--json", "--sleighpath", sleighpath]);
        assert_eq!(code, 0, "kuna decompile {address}: {stderr}");
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let text = document["functions"][0]["code"].as_str().unwrap_or_else(|| panic!("{address}: {stdout}"));
        let open = format!("void sub_{}(KUNA_ANY_ARGS)\n", &address[2..]);
        assert!(text.starts_with(&open), "{address}:\n{text}");
    }
}

/// An import's stub that kuna cannot follow takes any arguments on every
/// architecture, whatever its code's shape, as on x86-64 and AArch64. The image
/// links it as a stub: the loader names it for an import, it lies in an
/// import-stub section, or its jump reads a slot the dynamic linker fills. The
/// cases are ARM32's PLT entry (`armlibcmain_got_le32`'s `__libc_start_main`),
/// RISC-V's (`plt_riscv64`'s), PowerPC64's call stub and its lazy-binding
/// resolver (`plt_ppc64le`'s `__libc_start_main` and `sub_9b8`, its
/// `__glink_PLTresolve`), and a Mach-O arm64 stub
/// (`macho_stubs_stripped_arm64`'s `__chkstk_darwin`). A stub whose prototype
/// kuna's libc tables declare keeps it: `__stack_chk_fail` and `abort` take
/// nothing.
#[test]
fn an_import_stub_kuna_cannot_follow_takes_any_arguments_on_every_architecture() {
    let specs = common::repo_root().join("specs");
    let mut outputs = std::collections::BTreeMap::new();
    for (fixture, function, address, open) in [
        ("armlibcmain_got_le32", "__libc_start_main", "0x103d8", true),
        ("armlibcmain_got_le32", "__stack_chk_fail", "0x103f0", false),
        ("armlibcmain_got_le32", "abort", "0x10414", false),
        ("plt_riscv64", "__libc_start_main", "0x5d0", true),
        ("plt_ppc64le", "__libc_start_main", "0x620", true),
        ("plt_ppc64le", "sub_9b8", "0x9b8", true),
        ("macho_stubs_stripped_arm64", "__chkstk_darwin", "0x100000520", true),
    ] {
        let all: &String = outputs.entry(fixture).or_insert_with(|| {
            let (all, stderr, code) = common::run_kuna(&[
                "decompile-all",
                &common::fixture(fixture),
                "--sleighpath",
                specs.to_str().unwrap(),
            ]);
            assert_eq!(code, 0, "kuna decompile-all {fixture}: {stderr}");
            all
        });
        let header = format!("// Function: {function} @ {address}\n");
        let at = all.find(&header).unwrap_or_else(|| panic!("{fixture} has no {header:?}:\n{all}")) + header.len();
        let definition = all[at..].lines().next().unwrap_or_default();
        let wanted = if open { format!("{function}(KUNA_ANY_ARGS)") } else { format!("{function}(void)") };
        assert!(definition.ends_with(&wanted), "{fixture} {function}: {definition}");
    }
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

/// `decompile-all` (so `decompile --json` too, which emits the same document)
/// states a jump stub as the export does: its definition line is the export's
/// prototype without the `;`. A stub kuna recovered no parameters for takes
/// `(KUNA_ANY_ARGS)` there, as in the export, not a `(void)` that says it takes
/// nothing, and the token map (`--tokens`) reads the macro as punctuation with
/// no type, on x86-64 and on AArch64 (`plt_import_aarch64`'s PLT entry for
/// `strfry`, an import no declaration types); `abort`, whose prototype a library
/// declaration gave, keeps `(void)` in both.
#[test]
fn decompile_all_states_a_jump_stub_as_the_export_does() {
    let specs = common::repo_root().join("specs");
    for (fixture, stub, open) in [
        ("plt_import_x86_64", "strfry", true),
        ("jump_stubs_x86_64", "plain_stub", true),
        ("plt_import_aarch64", "strfry", true),
        ("noreturn_propagate_x86_64", "abort", false),
    ] {
        let dir = export(fixture);
        let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
        let prototypes = &header[header.find("/* function prototypes */").expect("a prototype block")..];
        let declared = prototypes
            .lines()
            .find(|line| line.ends_with(';') && (line.contains(&format!(" {stub}(")) || line.contains(&format!("*{stub}("))))
            .unwrap_or_else(|| panic!("{fixture}'s header declares no {stub}:\n{header}"));
        assert_eq!(declared.ends_with(&format!("{stub}(KUNA_ANY_ARGS);")), open, "{fixture}: {declared}");
        let (stdout, stderr, code) = common::run_kuna(&[
            "decompile-all",
            &common::fixture(fixture),
            "--functions",
            stub,
            "--json",
            "--tokens",
            "--sleighpath",
            specs.to_str().unwrap(),
        ]);
        assert_eq!(code, 0, "kuna decompile-all {fixture}: {stderr}");
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let record = &document["functions"][0];
        let text = record["code"].as_str().unwrap_or_else(|| panic!("{fixture}: no code for {stub}:\n{stdout}"));
        let lines: Vec<&str> = text.lines().collect();
        let definition = lines.windows(2).find(|pair| pair[1] == "{").map(|pair| pair[0]);
        assert_eq!(definition, Some(declared.trim_end_matches(';')), "{fixture}:\n{text}");
        assert!(record["tokens_error"].is_null(), "{fixture}: {}", record["tokens_error"]);
        let tokens = record["tokens"].as_array().unwrap();
        let macro_token = tokens.iter().find(|token| token["text"] == "KUNA_ANY_ARGS");
        assert_eq!(macro_token.is_some(), open, "{fixture}: {tokens:?}");
        // The printed signature is no statement of the parameters, so it says why
        // it is not taken as one; the caller's argument is still passed.
        if fixture == "plt_import_x86_64" {
            let pasted = format!("prototype {stub} {}", declared.trim_end_matches(';'));
            let (main, stderr, code) = common::run_kuna(&[
                "decompile", &common::fixture(fixture), "main", "--json", "--assert", &pasted, "--sleighpath", specs.to_str().unwrap(),
            ]);
            assert_eq!(code, 0, "{stderr}");
            assert!(main.contains("KUNA_ANY_ARGS stands for parameters kuna does not know"), "{main}{stderr}");
            assert!(main.contains("strfry(&v1)"), "{main}");
        }
        if let Some(token) = macro_token {
            assert_eq!(token["kind"], "punctuation", "{token}");
            assert!(token.get("type").is_none() && token.get("decl").is_none(), "{token}");
        }
    }
}

/// A jump stub whose jump kuna resolved keeps the prototype kuna proved, in
/// every render. `gottailcall_x86_64.so`'s `tick` jumps through `bump`'s GOT
/// slot (`-fno-plt`), and `bump` takes and returns nothing: decompile-all and
/// the export take the jump as a tail call once `bump` is filed, and
/// `decompile --json`, which decompiles `tick` alone, follows the jump into
/// `bump`'s body. Each states `void tick(void)`, where the stub rule printed
/// `(KUNA_ANY_ARGS)`, arguments kuna proved absent. A PLT stub whose tail call to
/// its export nothing proved still takes any: `pltstub_void_x86_64.so`'s
/// `tick_plt`.
#[test]
fn a_jump_stub_whose_jump_kuna_resolved_keeps_the_prototype_kuna_proved() {
    let specs = common::repo_root().join("specs");
    let sleighpath = specs.to_str().unwrap();
    let fixture = "gottailcall_x86_64.so";
    let (all, stderr, code) = common::run_kuna(&["decompile-all", &common::fixture(fixture), "--sleighpath", sleighpath]);
    assert_eq!(code, 0, "kuna decompile-all {fixture}: {stderr}");
    assert!(all.contains("// Function: tick @ 0x1120\nvoid tick(void)\n{\n  bump(); // tail-call\n}\n"), "{all}");
    let dir = export(fixture);
    let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
    let body = std::fs::read_to_string(dir.join(format!("{fixture}.c"))).unwrap();
    assert!(header.lines().any(|line| line == "void tick(void);"), "{header}");
    assert!(body.contains("\nvoid tick(void)\n{\n  bump(); // tail-call\n}\n"), "{body}");
    let (stdout, stderr, code) =
        common::run_kuna(&["decompile", &common::fixture(fixture), "tick", "--json", "--sleighpath", sleighpath]);
    assert_eq!(code, 0, "kuna decompile {fixture} tick: {stderr}");
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let alone = document["functions"][0]["code"].as_str().unwrap_or_else(|| panic!("no code for tick:\n{stdout}"));
    assert_eq!(alone, "void tick(void)\n{\n  ticks += 1;\n}", "{stdout}");
    let fixture = "pltstub_void_x86_64.so";
    let (all, stderr, code) = common::run_kuna(&["decompile-all", &common::fixture(fixture), "--sleighpath", sleighpath]);
    assert_eq!(code, 0, "kuna decompile-all {fixture}: {stderr}");
    assert!(all.contains("// Function: tick @ 0x13f0\nvoid tick_plt(KUNA_ANY_ARGS)\n"), "{all}");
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

/// `decompile-project` on `fixture` into a scratch directory, with `args` after
/// the fixed ones and `env` set for the run.
fn export_with(fixture: &str, args: &[&str], env: &[(&str, &str)]) -> PathBuf {
    let dir = common::scratch_file(fixture, "kuna");
    let specs = common::repo_root().join("specs");
    let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(["decompile-project", &common::fixture(fixture), "-o", dir.to_str().unwrap()])
        .args(["--sleighpath", specs.to_str().unwrap()])
        .args(args)
        .envs(env.iter().copied())
        .output()
        .expect("spawn kuna");
    assert_eq!(
        output.status.code(),
        Some(0),
        "kuna decompile-project {fixture}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    dir
}

fn ensure(ok: bool, message: impl FnOnce() -> String) -> Result<(), String> {
    ok.then_some(()).ok_or_else(message)
}

/// What the export of `twotype_global_x86_64` in `dir` must show: `mode`, a
/// `short` to `quarter` and an `unsigned short` to `scaled` and `set_mode`,
/// declared once at the type most use and read by `quarter` through casts; the
/// unit compiles; and linked with a driver that declares the three functions
/// exactly as the unit defines them, it computes at `-O0` and `-O2` what the
/// fixture source computes, written here and not taken from the export.
fn check_two_type_export(dir: &std::path::Path) -> Result<(), String> {
    let fixture = "twotype_global_x86_64";
    let c = dir.join(format!("{fixture}.c"));
    let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
    let body = std::fs::read_to_string(&c).unwrap();
    ensure(header.lines().any(|line| line == "extern unsigned short mode;"), || {
        format!("{fixture}'s header does not declare mode:\n{header}")
    })?;
    ensure(!header.contains("read at two types"), || format!("{fixture}'s header:\n{header}"))?;
    let quarter = body.split("// Function: ").find(|f| f.starts_with("quarter")).unwrap_or_default();
    ensure(quarter.contains("(*(short *)&mode)"), || format!("quarter does not read mode as a short:\n{body}"))?;
    ensure(!quarter.replace("(*(short *)&mode)", "").contains("mode"), || format!("a read is not cast:\n{body}"))?;
    let defined = |name: &str| -> Result<String, String> {
        let line = header
            .lines()
            .find(|line| line.contains(&format!(" {name}(")) && line.ends_with(';') && !line.starts_with("extern"))
            .ok_or_else(|| format!("{fixture}'s header has no prototype of {name}:\n{header}"))?;
        let definition = line.trim_end_matches(';');
        ensure(body.lines().any(|l| l == definition), || format!("{fixture} does not define {definition}:\n{body}"))?;
        Ok(line.to_string())
    };
    let (quarter, scaled, set_mode) = (defined("quarter")?, defined("scaled")?, defined("set_mode")?);
    for standard in ["-std=c11", "-std=c2x"] {
        let out = Command::new("cc")
            .args([standard, "-fsyntax-only"])
            .args(common::CC_GCC15_DEMOTE)
            .args(["-Werror=implicit-function-declaration", "-Werror=undef", "-DKUNA_DECLARE_HELPERS"])
            .arg(&c)
            .capped_output()
            .expect("spawn cc");
        ensure(out.status.success(), || {
            format!("{fixture}'s export failed cc {standard}:\n{}", String::from_utf8_lossy(&out.stderr))
        })?;
    }
    let driver = dir.join("twotype_driver.c");
    std::fs::write(
        &driver,
        format!(
            r#"
#include <stdio.h>
unsigned short mode;
{quarter}
{scaled}
{set_mode}
int main(void) {{
  static const short VAL[] = {{-32768, -32767, -8, -5, -4, -1, 0, 1, 3, 4, 5, 8, 32767}};
  int bad = 0;
  for (unsigned i = 0; i < sizeof VAL / sizeof VAL[0]; i++) {{
    short v = VAL[i];
    set_mode((unsigned short)v);
    long long q = quarter();
    long long s = scaled();
    if (mode != (unsigned short)v) {{ printf("set_mode(%d) left mode %u\n", v, mode); bad++; }}
    if (q != v / 4) {{ printf("quarter after %d: %lld, want %d\n", v, q, v / 4); bad++; }}
    if (s != (unsigned short)v / 4) {{ printf("scaled after %d: %lld, want %d\n", v, s, (unsigned short)v / 4); bad++; }}
  }}
  return bad != 0;
}}
"#
        ),
    )
    .unwrap();
    let executable = dir.join("twotype_run.exe");
    for opt in ["-O0", "-O2"] {
        let object = dir.join("twotype_export.o");
        process::required_output(
            Command::new("cc")
                .args([opt, "-std=gnu11", "-c", "-Dmain=exported_main", "-D_start=exported_start", "-DKUNA_DECLARE_HELPERS"])
                .args(common::CC_GCC15_DEMOTE)
                .arg("-I")
                .arg(dir)
                .arg(&c)
                .arg("-o")
                .arg(&object),
        );
        process::required_output(Command::new("cc").args([opt, "-std=gnu11"]).arg(&driver).arg(&object).arg("-o").arg(&executable));
        let run = process::output_with_timeout(
            &mut Command::new(&executable),
            std::time::Duration::from_secs(10),
            std::time::Duration::from_millis(10),
        )
        .expect("run the export");
        ensure(run.status.success(), || format!("{fixture} at {opt}:\n{}", String::from_utf8_lossy(&run.stdout)))?;
    }
    Ok(())
}

/// A global two functions read at two types is declared once, at the type
/// most of them use, and a function that used the other one reads the same
/// bytes at its own type. `twotype_global_x86_64`'s `mode` is a `short` to
/// `quarter`, which divides it, and an `unsigned short` to `scaled` and
/// `set_mode`: without this the header declared no `mode` at all.
#[test]
fn a_global_read_at_two_types_is_declared_once_and_cast_where_it_differs() {
    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("a_global_read_at_two_types_is_declared_once_and_cast_where_it_differs: skipping (no `cc`)");
        return;
    }
    let dir = export_with("twotype_global_x86_64", &[], &[]);
    check_two_type_export(&dir).unwrap();
}

/// The same check on an export whose functions several workers decompile: the
/// pool's finalizer must run the global pass over the workers' records, which
/// is the only place the functions of one export are all in view.
#[test]
fn a_pooled_export_declares_and_casts_a_global_read_at_two_types() {
    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("a_pooled_export_declares_and_casts_a_global_read_at_two_types: skipping (no `cc`)");
        return;
    }
    let dir = export_with("twotype_global_x86_64", &["--jobs", "2"], &[]);
    check_two_type_export(&dir).unwrap();
}

/// The seeded variant of the pooled check: with the pool told to reconcile only
/// the calls (`KUNA_JOBS_FAULT=reconcile:calls`), the check fails, on the
/// header that leaves `mode` undeclared. A pool that lost its global pass would
/// be caught by the check above for the same reason.
#[test]
fn a_pooled_export_without_the_global_pass_fails_the_two_type_check() {
    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("a_pooled_export_without_the_global_pass_fails_the_two_type_check: skipping (no `cc`)");
        return;
    }
    let dir = export_with("twotype_global_x86_64", &["--jobs", "2"], &[("KUNA_JOBS_FAULT", "reconcile:calls")]);
    let failure = check_two_type_export(&dir).expect_err("the check passes with no global pass in the pool");
    assert!(failure.contains("does not declare mode"), "{failure}");
}

/// What the export of `twotype_bytes_x86_64` in `dir` must show: `level`, a
/// `float` to `doubled` and an `unsigned int` to `bits` and `set_bits`, and
/// `handler`, a function pointer to `fire` and an integer to `set_handler` and
/// `tag`, each declared once by its bytes with a comment naming the types it is
/// read at, and each access that reads another type cast to it, stores
/// included; the unit compiles with incompatible pointer types an error; and
/// linked with a driver that declares the functions exactly as the unit defines
/// them, built with `-fno-strict-aliasing` as the comments ask, it computes at
/// `-O0` and `-O2` what the fixture source computes, written here and not taken
/// from the export.
fn check_bytes_export(dir: &std::path::Path) -> Result<(), String> {
    let fixture = "twotype_bytes_x86_64";
    let c = dir.join(format!("{fixture}.c"));
    let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
    let body = std::fs::read_to_string(&c).unwrap();
    for declaration in [
        "extern undefined4 level; /* level is read at two types (float, unsigned int): declared by its 4 bytes, \
         each access cast to the type it reads; rebuilding needs -fno-strict-aliasing */",
        "extern undefined8 handler; /* handler is read at two types (int (*)(int), unsigned long): declared by its 8 \
         bytes, each access cast to the type it reads; rebuilding needs -fno-strict-aliasing */",
    ] {
        ensure(header.lines().any(|line| line == declaration), || {
            format!("{fixture}'s header lacks {declaration}:\n{header}")
        })?;
    }
    ensure(!header.contains("read at two types, so it is not declared"), || format!("{fixture}'s header:\n{header}"))?;
    let function = |name: &str| {
        body.split("// Function: ").find(|f| f.starts_with(&format!("{name} @"))).unwrap_or_default().to_string()
    };
    for (name, line) in [
        ("doubled", "return (*(float *)&level) + (*(float *)&level);"),
        ("bits", "return (*(unsigned int *)&level) / 3;"),
        ("set_bits", "(*(unsigned int *)&level) = a0;"),
        ("set_handler", "(*(unsigned long *)&handler) = a0;"),
        ("fire", "v1 = (*(*(int (*(*))(int))&handler))(a0 + 1);"),
        ("tag", "return (*(unsigned long *)&handler) >> 4;"),
    ] {
        let text = function(name);
        ensure(text.lines().any(|l| l.trim() == line), || format!("{name} does not read `{line}`:\n{body}"))?;
    }
    let defined = |name: &str| -> Result<String, String> {
        let line = header
            .lines()
            .find(|line| line.contains(&format!(" {name}(")) && line.ends_with(';') && !line.starts_with("extern"))
            .ok_or_else(|| format!("{fixture}'s header has no prototype of {name}:\n{header}"))?;
        let definition = line.trim_end_matches(';');
        ensure(body.lines().any(|l| l == definition), || format!("{fixture} does not define {definition}:\n{body}"))?;
        Ok(line.to_string())
    };
    let prototypes = ["doubled", "bits", "set_bits", "set_handler", "fire", "armed", "tag", "twice"]
        .into_iter()
        .map(defined)
        .collect::<Result<Vec<_>, _>>()?
        .join("\n");
    for standard in ["-std=c11", "-std=c2x"] {
        let out = Command::new("cc")
            .args([standard, "-fsyntax-only"])
            .args(common::CC_GCC15_DEMOTE)
            .args([
                "-Werror=incompatible-pointer-types",
                "-Werror=implicit-function-declaration",
                "-Werror=undef",
                "-DKUNA_DECLARE_HELPERS",
            ])
            .arg(&c)
            .capped_output()
            .expect("spawn cc");
        ensure(out.status.success(), || {
            format!("{fixture}'s export failed cc {standard}:\n{}", String::from_utf8_lossy(&out.stderr))
        })?;
    }
    let driver = dir.join("bytes_driver.c");
    std::fs::write(
        &driver,
        format!(
            r#"
#include <stdbool.h>
#include <stdio.h>
unsigned int level;
unsigned long long handler;
{prototypes}
int main(void) {{
  int bad = 0;
  if (armed()) {{ printf("armed before set_handler\n"); bad++; }}
  set_bits(0x40400000u);
  if (level != 0x40400000u) {{ printf("set_bits left level %#x\n", level); bad++; }}
  if (doubled() != 6.0f) {{ printf("doubled: %f, want 6\n", (double)doubled()); bad++; }}
  if (bits() != 0x40400000u / 3) {{ printf("bits: %lu, want %u\n", (unsigned long)bits(), 0x40400000u / 3); bad++; }}
  set_handler((unsigned long)&twice);
  if (handler != (unsigned long long)(unsigned long)&twice) {{
    printf("set_handler left handler %#llx\n", handler);
    return 1;
  }}
  if (!armed()) {{ printf("not armed after set_handler\n"); bad++; }}
  if (fire(3) != 24) {{ printf("fire(3): %d, want 24\n", fire(3)); bad++; }}
  if (tag() != (unsigned long)&twice >> 4) {{ printf("tag: %#lx\n", (unsigned long)tag()); bad++; }}
  return bad != 0;
}}
"#
        ),
    )
    .unwrap();
    let executable = dir.join("bytes_run.exe");
    for opt in ["-O0", "-O2"] {
        let object = dir.join("bytes_export.o");
        process::required_output(
            Command::new("cc")
                .args([opt, "-std=gnu11", "-fno-strict-aliasing", "-c", "-Dmain=exported_main", "-D_start=exported_start"])
                .arg("-DKUNA_DECLARE_HELPERS")
                .args(common::CC_GCC15_DEMOTE)
                .arg("-I")
                .arg(dir)
                .arg(&c)
                .arg("-o")
                .arg(&object),
        );
        process::required_output(Command::new("cc").args([opt, "-std=gnu11"]).arg(&driver).arg(&object).arg("-o").arg(&executable));
        let run = process::output_with_timeout(
            &mut Command::new(&executable),
            std::time::Duration::from_secs(10),
            std::time::Duration::from_millis(10),
        )
        .expect("run the export");
        ensure(run.status.success(), || format!("{fixture} at {opt}:\n{}", String::from_utf8_lossy(&run.stdout)))?;
    }
    Ok(())
}

/// A global read at two types C does not let alias is declared by its bytes,
/// and each access reads them at the type it printed. `twotype_bytes_x86_64`'s
/// `level` is a `float` and the `unsigned int` of its bits, and its `handler`
/// a function pointer and an integer: without this the header declared
/// neither, and no function that uses them compiled.
#[test]
fn a_global_read_at_two_types_c_does_not_alias_is_declared_by_its_bytes() {
    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("a_global_read_at_two_types_c_does_not_alias_is_declared_by_its_bytes: skipping (no `cc`)");
        return;
    }
    let dir = export_with("twotype_bytes_x86_64", &[], &[]);
    check_bytes_export(&dir).unwrap();
}

/// The same check on an export whose functions several workers decompile: the
/// types each global is read at reach the header from the pool's own pass,
/// since the workers' results do not carry them.
#[test]
fn a_pooled_export_declares_a_global_read_at_two_types_by_its_bytes() {
    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("a_pooled_export_declares_a_global_read_at_two_types_by_its_bytes: skipping (no `cc`)");
        return;
    }
    let dir = export_with("twotype_bytes_x86_64", &["--jobs", "2"], &[]);
    check_bytes_export(&dir).unwrap();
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

/// A number an instruction states prints as a number, whatever lies at that
/// address: in a position-independent image only a RIP-relative operand forms an
/// address. `plain_immediate_x86_64.so`'s `keep_tag` and `keep_number` pass 0x10000
/// and 0x10010, where `callback` and `keep` start, and `keep_callback` passes
/// `callback`.
#[test]
fn a_plain_number_equal_to_a_function_address_prints_as_a_number() {
    let fixture = "plain_immediate_x86_64.so";
    let body = std::fs::read_to_string(export(fixture).join(format!("{fixture}.c"))).unwrap();
    let passes = |function: &str, spellings: &[&str]| {
        let definition = &body[body.find(&format!("// Function: {function} @")).expect(function)..];
        let argument = definition.split("  keep(a0,").nth(1).and_then(|rest| rest.split(')').next());
        assert!(argument.is_some_and(|a| spellings.contains(&a)), "{function} passes {argument:?}:\n{body}");
    };
    passes("keep_tag", &["0x10000", "65536"]);
    passes("keep_number", &["0x10010", "65552"]);
    passes("keep_callback", &["callback"]);
}

/// The same for a number an addition or a displacement states: `page_end` protects
/// the page after the one it maps, 0x1000 bytes on, where `_init` starts, and hands
/// the page's size as the length.
#[test]
fn a_page_size_is_not_the_init_function() {
    let next_page = regex::Regex::new(r"^mprotect\(v[0-9]+ \+ (0x1000|4096),(0x1000|4096),0\);$").unwrap();
    for fixture in ["narrowload_clang_O0_x86_64", "narrowload_clang_O2_x86_64"] {
        let (code, err, status) = common::run_kuna(&["decompile-all", &common::fixture(fixture)]);
        assert_eq!(status, 0, "{err}");
        let calls: Vec<_> = code.lines().map(str::trim).filter(|line| line.starts_with("mprotect(")).collect();
        assert!(!calls.is_empty() && calls.iter().all(|call| next_page.is_match(call)), "{fixture}: {calls:?}\n{code}");
    }
}

/// A load-time relocation makes the immediate an address again. The first entry of
/// `loadertablestring_x86_64`'s `.rela.dyn` becomes an `R_X86_64_32` on the immediate
/// of `main`'s `mov $0x3a0,%edi`, so the loader fills in the ABI tag's address.
#[test]
fn a_relocated_immediate_keeps_its_name() {
    let mut image = std::fs::read(common::fixture("loadertablestring_x86_64")).unwrap();
    let relocation = [0x1166u64.to_le_bytes(), 10u64.to_le_bytes(), 0x3a0u64.to_le_bytes()].concat();
    image[0x550..0x568].copy_from_slice(&relocation);
    let path = common::scratch_file("relocated-immediate", "elf");
    std::fs::write(&path, image).unwrap();
    let (code, err, status) = common::run_kuna(&["decompile", path.to_str().unwrap(), "main"]);
    assert_eq!(status, 0, "{err}");
    assert!(code.contains("puts(&__abi_tag[0x14]);"), "{code}");
}

/// (`kernlog`) An exported kernel module defines each log-level macro its code
/// prints, so a `printk` format compiles, and a worker prints the same macros.
#[test]
fn a_kernel_module_export_defines_its_log_levels() {
    let fixture = "kernlog_module.o";
    let all = |jobs: &str| {
        let (text, stderr, code) = common::run_kuna(&["decompile-all", &common::fixture(fixture), "--jobs", jobs, "--option", "protoorder", "off"]);
        assert_eq!(code, 0, "{stderr}");
        text
    };
    let serial = all("1");
    assert!(serial.contains("printk(KERN_ERR \"walked\\n\");"), "{serial}");
    assert_eq!(serial, all("4"), "a worker prints the same macros");
    let dir = export(fixture);
    let header = std::fs::read_to_string(dir.join(format!("{fixture}.h"))).unwrap();
    for (name, level) in [("KERN_ERR", '3'), ("KERN_WARNING", '4'), ("KERN_INFO", '6'), ("KERN_CONT", 'c')] {
        let define = format!("#ifndef {name}\n#define {name} \"\\001\" \"{level}\"\n#endif");
        assert!(header.contains(&define), "{define}: {header}");
    }
    assert!(!header.contains("KERN_NOTICE"), "{header}");
    if process::optional_output(Command::new("cc").arg("--version")).is_some() {
        let out = Command::new("cc")
            .args(["-fsyntax-only", "-w"])
            .args(common::CC_GCC15_DEMOTE)
            .arg(dir.join(format!("{fixture}.c")))
            .capped_output()
            .expect("spawn cc");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    std::fs::remove_dir_all(&dir).ok();
}
