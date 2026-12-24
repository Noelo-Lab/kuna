//! What a verdict may claim. A run that traps on both sides is not an
//! agreement, a loop of empty blocks spends the budget, a store to a local
//! a callee is given is compared at the call, and the CLI never reports success
//! for work it did not do. The x86-64 fixtures:
//!
//! ```c
//! int quot(int a, int b) { return a / b; }   // mov eax,edi; cdq; idiv esi; ret
//! void spin(void) { for (;;) ; }              // jmp spin
//! void give(void) { int x = 1; sink(&x); }    // sub rsp,24; mov [rsp+12],1; lea rdi,[rsp+12]; call sink; ...
//! ```

use std::path::PathBuf;
use std::process::Command;

use kuna_semcheck::{check_binary, Options, Verdict};
use object::write::{Object, Relocation, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, RelocationFlags, SectionKind, SymbolFlags, SymbolKind, SymbolScope,
};

fn specs() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../specs").canonicalize().unwrap().to_string_lossy().into_owned()
}

/// An object holding `.text` with the given functions, `(name, offset, size)`,
/// and a call to the undefined function named at each offset in `calls`.
fn object(name: &str, text: &[u8], functions: &[(&str, u64, u64)], calls: &[(u64, &str)]) -> PathBuf {
    object_for(Architecture::X86_64, name, text, functions, calls)
}

fn object_for(arch: Architecture, name: &str, text: &[u8], functions: &[(&str, u64, u64)], calls: &[(u64, &str)]) -> PathBuf {
    let mut obj = Object::new(BinaryFormat::Elf, arch, Endianness::Little);
    let code = obj.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    obj.append_section_data(code, text, 16);
    let sym = |obj: &mut Object, name: &str, value, size, section| {
        obj.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value,
            size,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section,
            flags: SymbolFlags::None,
        })
    };
    for &(f, at, size) in functions {
        sym(&mut obj, f, at, size, SymbolSection::Section(code));
    }
    let mut externs: Vec<(&str, object::write::SymbolId)> = Vec::new();
    for &(offset, callee) in calls {
        let symbol = match externs.iter().find(|(n, _)| *n == callee) {
            Some(&(_, id)) => id,
            None => {
                let id = sym(&mut obj, callee, 0, 0, SymbolSection::Undefined);
                externs.push((callee, id));
                id
            }
        };
        obj.add_relocation(code, Relocation { offset, symbol, addend: -4, flags: RelocationFlags::Elf { r_type: 4 } })
            .unwrap();
    }
    let dir = std::env::temp_dir().join(format!("kuna-semcheck-guards-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.o"));
    crate::zext_pair::write_whole(&path, &obj.write().unwrap());
    path
}

fn quot() -> PathBuf {
    object("quot", &[0x89, 0xf8, 0x99, 0xf7, 0xfe, 0xc3], &[("quot", 0, 6)], &[])
}

fn check(path: &PathBuf, functions: &[&str], opts: &Options) -> Vec<kuna_semcheck::Report> {
    let functions: Vec<String> = functions.iter().map(|f| f.to_string()).collect();
    check_binary(&path.to_string_lossy(), &functions, &[], &[specs()], None, opts).unwrap()
}

#[test]
fn runs_that_trap_on_both_sides_are_not_counted_as_agreeing() {
    let reports = check(&quot(), &["quot"], &Options { runs: 64, ..Options::default() });
    let r = &reports[0];
    let Verdict::Agrees(n) = r.verdict else { panic!("{}", r.render()) };
    assert!(n > 0 && n < 64, "{}", r.render());
    assert!(r.lines.iter().any(|l| l.contains("trapped on both sides")), "{}", r.render());
}

#[test]
fn a_loop_of_empty_blocks_spends_the_budget() {
    let spin = object("spin", &[0xeb, 0xfe], &[("spin", 0, 2)], &[]);
    let reports = check(&spin, &["spin"], &Options { runs: 1, budget: 1000, ..Options::default() });
    assert_eq!(reports[0].verdict.label(), "UNKNOWN(budget)", "{}", reports[0].render());
}

/// The local a callee receives is compared at the call; the default build
/// stores it as the machine does.
#[test]
fn a_local_a_callee_receives_is_compared_at_the_call() {
    let text = [
        0x48, 0x83, 0xec, 0x18, 0xc7, 0x44, 0x24, 0x0c, 0x01, 0, 0, 0, 0x48, 0x8d, 0x7c, 0x24, 0x0c, 0xe8, 0, 0, 0, 0, 0x48,
        0x83, 0xc4, 0x18, 0xc3,
    ];
    let give = object("give", &text, &[("give", 0, text.len() as u64)], &[(18, "sink")]);
    let reports = check(&give, &["give"], &Options { runs: 16, ..Options::default() });
    assert_eq!(reports[0].verdict, Verdict::Agrees(16), "{}", reports[0].render());
}

/// A local whose address an earlier call kept is compared at later calls:
/// `save(&x); x = 1; consume();`.
#[test]
fn a_local_an_earlier_call_kept_is_compared_later() {
    let text = [
        0x48, 0x83, 0xec, 0x18, 0x48, 0x8d, 0x7c, 0x24, 0x0c, 0xe8, 0, 0, 0, 0, 0xc7, 0x44, 0x24, 0x0c, 0x01, 0, 0, 0, 0xe8,
        0, 0, 0, 0, 0x48, 0x83, 0xc4, 0x18, 0xc3,
    ];
    let kept = object("kept", &text, &[("kept", 0, text.len() as u64)], &[(10, "save"), (23, "consume")]);
    let reports = check(&kept, &["kept"], &Options { runs: 16, ..Options::default() });
    assert_eq!(reports[0].verdict, Verdict::Agrees(16), "{}", reports[0].render());
}

/// A frame address rounded to 16 is checked from the entry stack pointer a
/// call leaves, 8 below a multiple of 16, where kuna folds the rounding:
/// `sub rsp,0x28; lea rdi,[rsp+0xf]; and rdi,-16; call use`.
#[test]
fn a_rounded_frame_address_is_checked_from_the_stack_a_call_leaves() {
    let text = [
        0x48, 0x83, 0xec, 0x28, 0x48, 0x8d, 0x7c, 0x24, 0x0f, 0x48, 0x83, 0xe7, 0xf0, 0xe8, 0, 0, 0, 0, 0x48, 0x83, 0xc4,
        0x28, 0xc3,
    ];
    let round = object("round", &text, &[("round", 0, text.len() as u64)], &[(14, "use")]);
    let reports = check(&round, &["round"], &Options { runs: 16, ..Options::default() });
    assert_eq!(reports[0].verdict, Verdict::Agrees(16), "{}", reports[0].render());
}

/// A call made with the stack pointer past the modelled stack still agrees:
/// the return address it pushes, and the callee's frame below it, are dead
/// stack kuna's side never writes, not memory outside the frame.
/// `sub rsp,0x1000000; call use; add rsp,0x1000000`.
#[test]
fn a_call_past_the_modelled_stack_pushes_no_memory_write() {
    let text = [
        0x48, 0x81, 0xec, 0, 0, 0, 0x01, 0xe8, 0, 0, 0, 0, 0x48, 0x81, 0xc4, 0, 0, 0, 0x01, 0xc3,
    ];
    let deep = object("deep", &text, &[("deep", 0, text.len() as u64)], &[(8, "use")]);
    let reports = check(&deep, &["deep"], &Options { runs: 4, ..Options::default() });
    assert_eq!(reports[0].verdict, Verdict::Agrees(4), "{}", reports[0].render());
}

/// A copy whose source wraps past the top of the address space onto its
/// destination overlaps it: `rep movsd` from 0xffffffff to 0 (i386
/// `copy32`, the second edge run) is the declared `copy-overlap`.
#[test]
fn a_copy_that_wraps_onto_its_destination_overlaps() {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../kuna-analysis/tests/fixtures/repstring_i386");
    let reports = check(&fixture, &["copy32"], &Options { runs: 4, ..Options::default() });
    assert_eq!(reports[0].verdict.label(), "DIVERGES(copy-overlap)", "{}", reports[0].render());
}

/// A function that fails to load gets its own verdict, and never a second
/// check of the function loaded before it.
#[test]
fn a_failed_load_does_not_check_the_previous_function_again() {
    let reports = check(&quot(), &["quot", "missing"], &Options { runs: 4, ..Options::default() });
    let names: Vec<&str> = reports.iter().map(|r| r.function.as_str()).collect();
    assert_eq!(names, ["quot", "missing"], "{reports:?}");
}

#[test]
fn check_opens_a_binary_whose_path_contains_spaces() {
    let path = object("with space", &[0xb8, 7, 0, 0, 0, 0xc3], &[("f", 0, 6)], &[]);
    let out = semcheck(&["check", &path.to_string_lossy(), "f", "--runs", "1", "--sleighpath", &specs()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("f  AGREES(1)"));
}

#[test]
fn mutate_reports_load_failures_in_process_and_in_workers() {
    let binary = quot();
    let missing = binary.with_file_name("nonexistent.o");
    for jobs in ["1", "2"] {
        for (path, name, diagnostic) in [(&missing, "quot", "No load image present"), (&binary, "nonexistent", "no function matches")] {
            let out = semcheck(&["mutate", &path.to_string_lossy(), name, "--jobs", jobs, "--runs", "1", "--sleighpath", &specs()]);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(3), "{stderr}");
            assert!(stderr.contains(diagnostic), "{stderr}");
        }
    }
}

#[test]
fn a_boolean_contract_converts_the_whole_return_value() {
    let path = object("bool contract", &[0xb8, 0, 1, 0, 0, 0xc3], &[("f", 0, 6)], &[]);
    let opts = Options { runs: 1, ..Options::default() };
    let functions = ["f".to_string()];
    for source in ["_Bool f(void);", "typedef _Bool result;\nresult f(void);"] {
        let reports = check_binary(&path.to_string_lossy(), &functions, &[], &[specs()], Some((source, "prototype.c")), &opts).unwrap();
        let r = &reports[0];
        assert_eq!(r.verdict.label(), "DIFFERS", "{}", r.render());
        assert!(r.lines.iter().any(|l| l.ends_with(" 0x01")), "{}", r.render());
    }
}

/// `dec` is `decompile`: an abbreviated command is checked too.
#[test]
fn an_abbreviated_decompile_is_checked() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/datatests/pointersub.xml");
    let res = kuna_semcheck::check_datatest(&path.to_string_lossy(), &[specs()], &Options { runs: 4, ..Options::default() });
    assert!(res.reports.iter().any(|r| r.function == "getOuter"), "{:?}", res.error);
}

#[test]
fn a_missing_corpus_path_is_a_usage_error() {
    let out = semcheck(&["corpus", "no-such-directory", "--jobs", "1"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
}

fn semcheck(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_kuna-semcheck")).args(args).output().unwrap()
}

#[test]
fn zero_runs_is_a_usage_error() {
    let out = semcheck(&["check", "nothing.o", "f", "--runs", "0"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_file_that_cannot_be_checked_fails_the_corpus() {
    let dir = std::env::temp_dir().join(format!("kuna-semcheck-badxml-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("broken.xml");
    std::fs::write(&bad, "<decompilertest><binaryimage arch=\"nosuch:LE:64:default\"></binaryimage><script><com>quit</com></script></decompilertest>").unwrap();
    let out = semcheck(&["corpus", &bad.to_string_lossy(), "--sleighpath", &specs(), "--jobs", "1"]);
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stdout));
}

/// `check` over worker processes reports each function once, with the
/// verdict it gets in one process.
#[test]
fn chunked_workers_give_the_verdicts_of_one_process() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../kuna-analysis/tests/fixtures/regglobal_fmt_x86_64");
    let path = path.to_string_lossy().into_owned();
    let entries = kuna_semcheck::session::function_entries(&path, &[], &[specs()]).unwrap();
    let functions: Vec<String> = entries.iter().take(40).map(|e| format!("{e:#x}")).collect();
    let rows = |jobs: &str| {
        let mut args = vec!["check", path.as_str()];
        args.extend(functions.iter().map(String::as_str));
        args.extend(["--json", "--runs", "2", "--jobs", jobs, "--sleighpath"]);
        let specs = specs();
        args.push(&specs);
        let out = semcheck(&args);
        let mut v: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| l.starts_with("{\"function"))
            .map(|l| {
                let j: serde_json::Value = serde_json::from_str(l).unwrap();
                format!("{} {}", j["function"], j["label"])
            })
            .collect();
        v.sort();
        v
    };
    let one = rows("1");
    assert_eq!(one.len(), 40);
    assert_eq!(rows("3"), one);
}

/// A call followed only by padding and then another function does not
/// return, whatever its callee: `die(1);` then `g`. The machine stops at it as
/// kuna's flow does, instead of running on into `g`.
#[test]
fn a_call_with_only_padding_after_it_does_not_return() {
    let text = [
        0xbf, 0x01, 0, 0, 0, 0xe8, 0, 0, 0, 0, 0x0f, 0x1f, 0x00, 0x66, 0x90, 0x90, 0xb8, 0x05, 0, 0, 0, 0xc3,
    ];
    let path = object("padded", &text, &[("f", 0, 16), ("g", 16, 6)], &[(6, "die")]);
    let reports = check(&path, &["f"], &Options { runs: 16, ..Options::default() });
    assert_eq!(reports[0].verdict, Verdict::Agrees(16), "{}", reports[0].render());
}

/// A corpus worker still running after `--file-seconds` is killed and its
/// file reported as an error, so one stuck file cannot hold a run up.
#[test]
fn a_corpus_worker_past_its_time_is_killed() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/datatests");
    let files = [dir.join("pointersub.xml"), dir.join("ccmp.xml")].map(|p| p.to_string_lossy().into_owned());
    let specs = specs();
    let started = std::time::Instant::now();
    let out = semcheck(&[
        "corpus", &files[0], &files[1], "--jobs", "2", "--runs", "2000000", "--file-seconds", "1", "--sleighpath", &specs,
    ]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(3), "{text}");
    assert!(text.contains("timeout: no verdicts in 1 s"), "{text}");
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
}

fn mutants(test: &str) -> Vec<serde_json::Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests").join(test).to_string_lossy().into_owned();
    let specs = specs();
    let out = semcheck(&["mutate", &path, "--jobs", "1", "--json", "--sleighpath", &specs]);
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).filter(|v| v.get("operator").is_some()).collect()
}

/// A direct call kuna names another function for is a difference, also where
/// the callee is outside the image (the datatest's bytes end before it).
#[test]
fn a_mutant_call_target_is_caught() {
    let rows = mutants("datatests/concat.xml");
    let targets: Vec<_> = rows.iter().filter(|r| r["operator"] == "call-target" && r["reached"] == true).collect();
    assert!(!targets.is_empty());
    assert!(targets.iter().all(|r| r["killed"] == true), "{targets:?}");
}

/// A call that passes fewer arguments than the declared prototype kuna gives
/// its callee is a difference (Noelo-Lab/kuna#1922's shape).
#[test]
fn a_call_short_of_its_declared_prototype_is_caught() {
    let rows = mutants("stages/kuna-narrowext.xml");
    let dropped: Vec<_> = rows
        .iter()
        .filter(|r| r["operator"] == "drop-arg" && r["reached"] == true && r["what"].as_str().unwrap_or("").contains("declared prototype kept"))
        .collect();
    assert!(!dropped.is_empty());
    assert!(dropped.iter().all(|r| r["killed"] == true), "{dropped:?}");
}

/// The caller returns callee(7) + 3. The callee reads its first cdecl slot,
/// then either doubles it or masks off its low bit before returning.
#[test]
fn a_cdecl_stack_argument_is_replayed_for_a_real_callee() {
    use kuna_semcheck::mutate::Operator;

    let opts = Options { runs: 8, ..Options::default() };
    let caller = [0x6a, 7, 0xe8, 7, 0, 0, 0, 0x83, 0xc4, 4, 0x83, 0xc0, 3, 0xc3];
    for (name, calc, differs) in [("twice", [0x6b, 0xc0, 2], true), ("even", [0x83, 0xe0, 0xfe], false)] {
        let text = [caller.as_slice(), &[0x8b, 0x44, 0x24, 4], &calc, &[0xc3]].concat();
        let path = object_for(Architecture::I386, name, &text, &[("caller", 0, 14), ("callee", 14, 8)], &[]);
        let script = kuna_semcheck::session::binary_script(&path.to_string_lossy(), &["caller".to_string()], &[]);
        let mut checked = false;
        kuna_semcheck::session::drive(script, None, &[specs()], |prog, fd| {
            let r = kuna_semcheck::check::check_function(prog, fd, None, &opts);
            assert_eq!(r.verdict, Verdict::Agrees(8), "{}", r.render());
            let env = kuna_semcheck::state::Env::new(prog, opts.seed).unwrap();
            let calls = kuna_semcheck::calls::sites(fd, &env);
            let program = kuna_semcheck::program::compile(prog, fd, &calls);
            let mutants = kuna_semcheck::mutate::mutants(&program, &calls);
            let constant = mutants.iter().copied().find(|m| {
                m.operator == Operator::Constant && matches!(program.blocks[m.block].ops[m.op].kind, kuna_semcheck::program::Kind::Call { .. })
            }).expect("a mutant of the cdecl stack argument");
            let (r, _, reached) = kuna_semcheck::check::check_mutant(prog, fd, &opts, constant).unwrap();
            assert!(reached);
            if differs {
                assert_eq!(r.verdict.label(), "DIFFERS", "{}", r.render());
                assert!(r.lines.iter().any(|l| l.contains("reads stack[0x4] = 0x07; kuna passes 0x06")), "{}", r.render());
                let no_replay = Options { call_reruns: 0, ..opts };
                let (r, _, _) = kuna_semcheck::check::check_mutant(prog, fd, &no_replay, constant).unwrap();
                assert!(r.verdict.label().starts_with("UNKNOWN(call-reruns"), "{}", r.render());
                let dropped = mutants.into_iter().find(|m| m.operator == Operator::DropArg).unwrap();
                let (r, _, reached) = kuna_semcheck::check::check_mutant(prog, fd, &opts, dropped).unwrap();
                assert!(reached);
                assert_eq!(r.verdict.label(), "DIFFERS", "{}", r.render());
                assert!(r.lines.iter().any(|l| l.contains("reads stack[0x4] = 0x07; kuna's call passes nothing")), "{}", r.render());
            } else {
                assert_eq!(r.verdict, Verdict::Agrees(8), "{}", r.render());
            }
            checked = true;
        }).unwrap();
        assert!(checked);
    }
}

/// `report(int tag, const char *fmt, ...)` from `kuna-varargsave` (gcc -O2)
/// hands its `va_list` to `vsink`, declared and outside the image, so the save
/// area is compared at the call. kuna's `varargsave` folds the stores that fill
/// it; the decompiled side fills it as `va_start` does, so both passes agree.
#[test]
fn a_folded_register_save_area_is_filled_as_va_start_does() {
    let text = "4881ecd8000000488954243048894c24384c894424404c894c244884c074370f\
294424500f294c24600f295424700f299c24800000000f29a424900000000f29\
ac24a00000000f29b424b00000000f29bc24c0000000488d8424e0000000488d\
542408c7442408100000004889442410488d442420c744240c30000000488944\
2418e869ffffff4881c4d8000000c390";
    let pass = "<com>lo fu report</com><com>decompile</com>";
    let xml = format!(
        "<decompilertest><binaryimage arch=\"x86:LE:64:default:gcc\">\
<bytechunk space=\"ram\" offset=\"0x100010\">{text}</bytechunk>\
<symbol space=\"ram\" offset=\"0x100000\" name=\"vsink\"/>\
<symbol space=\"ram\" offset=\"0x100010\" name=\"report\"/></binaryimage><script>\
<com>parse line struct va_tag {{ uint4 gp_offset; uint4 fp_offset; void *overflow_arg_area; void *reg_save_area; }};</com>\
<com>parse line extern int4 vsink(int4 tag, char *fmt, va_tag *ap);</com>\
{pass}<com>option varargsave off</com>{pass}</script></decompilertest>"
    );
    let dir = std::env::temp_dir().join(format!("kuna-semcheck-guards-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("vararg-report.xml");
    std::fs::write(&path, xml).unwrap();
    let res = kuna_semcheck::check_datatest(&path.to_string_lossy(), &[specs()], &Options { runs: 32, ..Options::default() });
    assert_eq!(res.error, None);
    let labels: Vec<String> = res.reports.iter().map(|r| r.verdict.label()).collect();
    assert_eq!(labels, ["AGREES(32)", "AGREES(32)"], "{}", res.reports.iter().map(|r| r.render()).collect::<String>());
}

/// `int thunk(int a) { return target(a, 0); }` as `xor esi,esi; jmp target`:
/// kuna recovers `a` as the low half of `RDI` and passes only that half on, so
/// the four bytes of `RDI` the callee could still read are a suspect. (The
/// review's AArch64 veneer case no longer narrows: kuna now passes a stated
/// pointer whole.)
#[test]
fn an_argument_cut_to_part_of_its_register_is_a_suspect() {
    let xml = "<decompilertest><binaryimage arch=\"x86:LE:64:default:gcc\"><bytechunk space=\"ram\" offset=\"0x401000\">\
f30f1efa4885f67402893e893def1f00008d447f01c3662e0f1f840000000000f30f1efa31f6ebd80f1f840000000000f30f1efa8935c61f00000faff28d043e\
c30f1f400066662e0f1f840000000000f30f1efa83c601ebd70f1f8000000000f30f1efabf01000000ba03000000e8adffffffbe0200000089c1e8d1ffffff01\
c8c30f1f0066662e0f1f840000000000f30f1efabf01000000ba03000000e87dffffffbe02000000eba6</bytechunk>\
<symbol space=\"ram\" offset=\"0x401000\" name=\"target\"/><symbol space=\"ram\" offset=\"0x401020\" name=\"thunk\"/>\
<symbol space=\"ram\" offset=\"0x401030\" name=\"helper\"/><symbol space=\"ram\" offset=\"0x401050\" name=\"pass\"/></binaryimage><script>\
<com>lo fu thunk</com><com>decompile</com><com>print C</com><com>quit</com></script></decompilertest>";
    let dir = std::env::temp_dir().join(format!("kuna-semcheck-guards-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("narrowed-thunk.xml");
    std::fs::write(&path, xml).unwrap();
    let res = kuna_semcheck::check_datatest(&path.to_string_lossy(), &[specs()], &Options { runs: 32, ..Options::default() });
    assert_eq!(res.error, None);
    let r = &res.reports[0];
    assert_eq!(r.verdict.label(), "AGREES(32)", "{}", r.render());
    assert_eq!(r.suspects, ["call 1 to 0x401000, argument 1: kuna passes 4 bytes of RDI, whose other bytes the machine sets"], "{}", r.render());
}

/// A call the machine makes through a register and kuna prints direct
/// (`lea rax,[rip+one]; call rax` as `one()`) has its target compared, and the
/// machine's callee effect is replayed only for the same callee: a mutant that
/// names `two` instead is caught.
#[test]
fn a_devirtualized_call_to_the_wrong_function_is_caught() {
    let text = [
        0xb8, 0x01, 0, 0, 0, 0xc3, 0xb8, 0x02, 0, 0, 0, 0xc3, 0x48, 0x83, 0xec, 0x08, 0x48, 0x8d, 0x05, 0xe9, 0xff, 0xff, 0xff,
        0xff, 0xd0, 0x83, 0xc0, 0x0a, 0x48, 0x83, 0xc4, 0x08, 0xc3,
    ];
    let path = object("devirt", &text, &[("one", 0, 6), ("two", 6, 6), ("callvia", 12, 21)], &[]);
    let specs = specs();
    let out = semcheck(&["mutate", &path.to_string_lossy(), "callvia", "--json", "--sleighpath", &specs]);
    let rows: Vec<serde_json::Value> =
        String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| serde_json::from_str(l).ok()).filter(|v: &serde_json::Value| v.get("operator").is_some()).collect();
    let targets: Vec<_> = rows.iter().filter(|r| r["operator"] == "call-target" && r["reached"] == true).collect();
    assert!(!targets.is_empty(), "{rows:?}");
    assert!(targets.iter().all(|r| r["killed"] == true), "{targets:?}");
}

/// A frame address stored at an unaligned address (a packed structure's
/// pointer field) still makes the object it points to reachable by a callee:
/// `x = 1; *(int **)0x600001 = &x; sink();` with `x = 0` planted is caught.
#[test]
fn a_pointer_stored_unaligned_still_escapes() {
    let text = [
        0x48, 0x83, 0xec, 0x28, 0xc7, 0x44, 0x24, 0x14, 0x01, 0, 0, 0, 0x48, 0x8d, 0x44, 0x24, 0x14, 0x3e, 0x48, 0x89, 0x04, 0x25,
        0x01, 0x00, 0x60, 0x00, 0xe8, 0, 0, 0, 0, 0x48, 0x83, 0xc4, 0x28, 0xc3,
    ];
    let path = object("unaligned", &text, &[("give", 0, text.len() as u64)], &[(27, "sink")]);
    let specs = specs();
    let out = semcheck(&["mutate", &path.to_string_lossy(), "give", "--per-function", "20", "--json", "--sleighpath", &specs]);
    let rows: Vec<serde_json::Value> =
        String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| serde_json::from_str(l).ok()).filter(|v: &serde_json::Value| v.get("operator").is_some()).collect();
    let planted: Vec<_> = rows.iter().filter(|r| r["what"].as_str().unwrap_or("").starts_with("constant 0x1 -> 0x0")).collect();
    assert_eq!(planted.len(), 1, "{rows:?}");
    assert_eq!(planted[0]["killed"], true, "{planted:?}");
}

/// A binary that cannot be loaded is a file that could not be checked (3), not
/// a usage error (2).
#[test]
fn a_binary_that_cannot_be_loaded_exits_3() {
    let missing = std::env::temp_dir().join(format!("kuna-semcheck-missing-{}.o", std::process::id()));
    let specs = specs();
    let out = semcheck(&["check", &missing.to_string_lossy(), "f", "--sleighpath", &specs]);
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stderr));
}

/// A mistyped function name fails the run, in process and in the workers, and the
/// functions named beside it are still checked.
#[test]
fn a_function_that_does_not_exist_fails_the_check() {
    let path = quot();
    let (path, specs) = (path.to_string_lossy(), specs());
    for extra in [&[][..], &["--fn-seconds", "600", "--jobs", "2"][..]] {
        let mut args = vec!["check", &path, "quot", "nosuch", "--runs", "64", "--sleighpath", &specs];
        args.extend(extra);
        let out = semcheck(&args);
        let (text, err) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.status.code(), Some(3), "{text}{err}");
        assert!(err.contains("no function nosuch"), "{err}");
        assert!(text.contains("quot  AGREES"), "{text}");
    }
}

/// Two thunks that reach the same function are the same call only when they
/// leave the arguments alone: `add edi,1; jmp f` and `add edi,2; jmp f` are
/// not, so a mutant that calls the second instead of the first is caught.
#[test]
fn thunks_that_change_an_argument_are_different_calls() {
    let text = [
        0x89, 0xf8, 0xc3, 0x83, 0xc7, 0x01, 0xeb, 0xf8, 0x83, 0xc7, 0x02, 0xeb, 0xf3, 0x48, 0x83, 0xec, 0x08, 0xe8, 0xed, 0xff, 0xff,
        0xff, 0x48, 0x83, 0xc4, 0x08, 0xc3,
    ];
    let path = object("thunks", &text, &[("f", 0, 3), ("plus1", 3, 5), ("plus2", 8, 5), ("caller", 13, 14)], &[]);
    let specs = specs();
    let out = semcheck(&["mutate", &path.to_string_lossy(), "caller", "--json", "--sleighpath", &specs]);
    let rows: Vec<serde_json::Value> =
        String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| serde_json::from_str(l).ok()).filter(|v: &serde_json::Value| v.get("operator").is_some()).collect();
    let targets: Vec<_> = rows.iter().filter(|r| r["operator"] == "call-target" && r["reached"] == true).collect();
    assert!(!targets.is_empty(), "{rows:?}");
    assert!(targets.iter().all(|r| r["killed"] == true), "{targets:?}");
}

/// A callee that reads past the object kuna gives it (kuna types `[rsp]` as
/// four bytes, the callee reads `[rdi+4]`) is compared there too, when the
/// bytes are another of kuna's locals: `v2 = 4` planted for `v2 = 5` is caught.
#[test]
fn a_callee_reading_past_kuna_s_object_is_compared() {
    let text = [
        0x8b, 0x47, 0x04, 0xc3, 0x48, 0x83, 0xec, 0x18, 0xc6, 0x04, 0x24, 0x07, 0xc7, 0x44, 0x24, 0x04, 0x05, 0, 0, 0, 0x48, 0x89,
        0xe7, 0xe8, 0xe4, 0xff, 0xff, 0xff, 0x48, 0x83, 0xc4, 0x18, 0xc3,
    ];
    let path = object("pastobject", &text, &[("reader", 0, 4), ("give", 4, 29)], &[]);
    let specs = specs();
    let out = semcheck(&["mutate", &path.to_string_lossy(), "give", "--per-function", "20", "--json", "--sleighpath", &specs]);
    let rows: Vec<serde_json::Value> =
        String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| serde_json::from_str(l).ok()).filter(|v: &serde_json::Value| v.get("operator").is_some()).collect();
    let planted: Vec<_> = rows.iter().filter(|r| r["what"].as_str().unwrap_or("").starts_with("constant 0x5 -> 0x4")).collect();
    assert_eq!(planted.len(), 1, "{rows:?}");
    assert_eq!(planted[0]["killed"], true, "{planted:?}");
}

fn mutant_rows(path: &std::path::Path, function: &str) -> Vec<serde_json::Value> {
    let specs = specs();
    let out = semcheck(&["mutate", &path.to_string_lossy(), function, "--per-function", "20", "--json", "--sleighpath", &specs]);
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| serde_json::from_str(l).ok()).filter(|v: &serde_json::Value| v.get("operator").is_some()).collect()
}

/// Thunks that push a different argument before `jmp f` (`push 1; jmp f`,
/// `push 2; jmp f`, where `f` pops and returns it) are different calls: a
/// store or a stack-pointer change is never transparent.
#[test]
fn thunks_that_push_an_argument_are_different_calls() {
    let text = [
        0x58, 0x59, 0x51, 0xc3, 0x6a, 0x01, 0xeb, 0xf8, 0x6a, 0x02, 0xeb, 0xf4, 0x48, 0x83, 0xec, 0x08, 0xe8, 0xef, 0xff, 0xff,
        0xff, 0x48, 0x83, 0xc4, 0x08, 0xc3,
    ];
    let path = object("pushthunks", &text, &[("f", 0, 4), ("push1", 4, 4), ("push2", 8, 4), ("caller", 12, 14)], &[]);
    let rows = mutant_rows(&path, "caller");
    let targets: Vec<_> = rows.iter().filter(|r| r["operator"] == "call-target" && r["reached"] == true).collect();
    assert!(!targets.is_empty(), "{rows:?}");
    assert!(targets.iter().all(|r| r["killed"] == true), "{targets:?}");
}

/// A thunk that only jumps is transparent: calling `f` instead of `jt`
/// (`jt: jmp f`) is the same call, so that mutant is not reported.
#[test]
fn a_jump_only_thunk_is_the_function_it_jumps_to() {
    let text = [0xeb, 0x00, 0x89, 0xf8, 0xc3, 0x48, 0x83, 0xec, 0x08, 0xe8, 0xf2, 0xff, 0xff, 0xff, 0x48, 0x83, 0xc4, 0x08, 0xc3];
    let path = object("jumpthunk", &text, &[("jt", 0, 2), ("f", 2, 3), ("caller", 5, 14)], &[]);
    let rows = mutant_rows(&path, "caller");
    let targets: Vec<_> = rows.iter().filter(|r| r["operator"] == "call-target" && r["reached"] == true).collect();
    assert_eq!(targets.len(), 1, "{rows:?}");
    assert!(targets[0]["what"].as_str().unwrap_or("").contains("0x400000 -> 0x400002"), "{targets:?}");
    assert_eq!(targets[0]["killed"], false, "{targets:?}");
}

/// A loop bounded by its argument (`while (n) { r++; n--; }`) runs past the op
/// budget on both sides for a large `n`; those runs are counted apart, and the
/// runs that finish are compared.
#[test]
fn runs_past_the_budget_on_both_sides_are_counted_apart() {
    let text = [0x31, 0xc0, 0x85, 0xff, 0x74, 0x08, 0x83, 0xc0, 0x01, 0x83, 0xef, 0x01, 0xeb, 0xf4, 0xc3];
    let path = object("countdown", &text, &[("countdown", 0, text.len() as u64)], &[]);
    let reports = check(&path, &["countdown"], &Options { runs: 64, budget: 20_000, ..Options::default() });
    let r = &reports[0];
    let Verdict::Agrees(n) = r.verdict else { panic!("{}", r.render()) };
    assert!(n > 0 && n < 64, "{}", r.render());
    assert!(r.lines.iter().any(|l| l.contains("on both sides; they are not compared")), "{}", r.render());
}

/// Thunks that set a scratch register the callee then reads (`mov r10d,1;
/// jmp helper` against `mov r10d,2; jmp helper`, `helper: mov eax,r10d`) are
/// different calls: only the ABI's veneer registers may be written by a
/// transparent thunk.
#[test]
fn thunks_that_set_a_scratch_register_are_different_calls() {
    let text = [
        0x44, 0x89, 0xd0, 0xc3, 0x41, 0xba, 0x01, 0, 0, 0, 0xeb, 0xf4, 0x41, 0xba, 0x02, 0, 0, 0, 0xeb, 0xec, 0x48, 0x83, 0xec,
        0x08, 0xe8, 0xe7, 0xff, 0xff, 0xff, 0x48, 0x83, 0xc4, 0x08, 0xc3,
    ];
    let path = object("scratchthunks", &text, &[("helper", 0, 4), ("set1", 4, 8), ("set2", 12, 8), ("caller", 20, 14)], &[]);
    let rows = mutant_rows(&path, "caller");
    let targets: Vec<_> = rows.iter().filter(|r| r["operator"] == "call-target" && r["reached"] == true).collect();
    assert!(!targets.is_empty(), "{rows:?}");
    assert!(targets.iter().all(|r| r["killed"] == true), "{targets:?}");
}

/// `gap`: `mov eax,1; mov edi,2; mov edx,3; syscall; ret`. kuna's IR reads
/// RAX, RDI and RDX and skips RSI, so the order its C passes them in does not
/// say which registers the kernel gets: the check cannot tell, and says so
/// instead of agreeing.
#[test]
fn a_system_call_that_skips_a_register_is_not_an_agreement() {
    let text = [0xb8, 1, 0, 0, 0, 0xbf, 2, 0, 0, 0, 0xba, 3, 0, 0, 0, 0x0f, 0x05, 0xc3];
    let path = object("gap", &text, &[("gap", 0, text.len() as u64)], &[]);
    let r = &check(&path, &["gap"], &Options::default())[0];
    let label = r.verdict.label();
    assert!(label.starts_with("UNKNOWN(unsupported-op: system call at 0x"), "{}", r.render());
    assert!(label.contains("not the first ones in order"), "{}", r.render());
}

/// An overlap after a call whose argument must be replayed: if the
/// replay budget leaves the argument unverified, the run cannot be called a
/// copy-overlap divergence, because a real argument mismatch may hide before it.
#[test]
fn an_overlap_with_unchecked_argument_replay_is_unknown() {
    let text = [
        0x53, 0x55, 0x48, 0x89, 0xfb, 0x89, 0xf5,   // save the copy inputs
        0xc7, 0x43, 0x40, 7, 0, 0, 0,               // mov dword ptr [rbx+64], 7
        0xbf, 7, 0, 0, 0,                           // mov edi, 7
        0xe8, 21, 0, 0, 0,                          // call callee
        0x83, 0xe5, 7, 0x48, 0x89, 0xde,            // and ebp, 7; mov rsi, rbx
        0x48, 0x8d, 0x7c, 0x2b, 1,                  // lea rdi, [rbx+rbp+1]
        0xb9, 16, 0, 0, 0,                          // mov ecx, 16
        0xf3, 0xa4, 0x5d, 0x5b, 0xc3,               // rep movsb; pop rbp; pop rbx; ret
        0x89, 0x3d, 0, 1, 0, 0, 0xc3,               // callee: mov [rip+256], edi; ret
    ];
    let path = object("overlap_unchecked", &text, &[("caller", 0, 45), ("callee", 45, 7)], &[]);
    let opts = Options { runs: 8, ..Options::default() };
    let script = kuna_semcheck::session::binary_script(&path.to_string_lossy(), &["caller".to_string()], &[]);
    let mut checked = false;
    kuna_semcheck::session::drive(script, None, &[specs()], |prog, fd| {
        let r = kuna_semcheck::check::check_function(prog, fd, None, &opts);
        assert_eq!(r.verdict.label(), "DIVERGES(copy-overlap)", "{}", r.render());
        let env = kuna_semcheck::state::Env::new(prog, opts.seed).unwrap();
        let calls = kuna_semcheck::calls::sites(fd, &env);
        let program = kuna_semcheck::program::compile(prog, fd, &calls);
        let mutants = kuna_semcheck::mutate::mutants(&program, &calls);
        let dropped = mutants
            .iter()
            .copied()
            .find(|m| m.operator == kuna_semcheck::mutate::Operator::DropArg)
            .expect("a mutant of the callee argument");
        let (r, _, reached) = kuna_semcheck::check::check_mutant(prog, fd, &opts, dropped).unwrap();
        assert!(reached);
        assert_eq!(r.verdict.label(), "DIFFERS", "{}", r.render());
        let no_replay = Options { call_reruns: 0, ..opts };
        let (r, _, reached) = kuna_semcheck::check::check_mutant(prog, fd, &no_replay, dropped).unwrap();
        assert!(reached);
        assert!(r.verdict.label().starts_with("UNKNOWN(call-reruns"), "{}", r.render());
        checked = true;
    })
    .unwrap();
    assert!(checked);
}

/// The caller overwrites EAX after the call. When a missing argument takes
/// the callee through an unsupported instruction, the stub still lets the
/// caller return zero. That zero gives no evidence about the callee.
#[test]
fn a_register_argument_replay_that_falls_back_to_a_stub_is_unknown() {
    use kuna_semcheck::mutate::Operator;

    let text = [
        0x31, 0xff,             // xor edi, edi
        0xe8, 3, 0, 0, 0,      // call callee
        0x31, 0xc0, 0xc3,      // xor eax, eax; ret
        0x85, 0xff, 0x75, 1,   // callee: test edi, edi; jne unsupported
        0xc3, 0x0f, 0x0b,      // ret; ud2
    ];
    let path = object("register_replay_stub", &text, &[("caller", 0, 10), ("callee", 10, 7)], &[]);
    let script = kuna_semcheck::session::binary_script(&path.to_string_lossy(), &["caller".to_string()], &[]);
    let opts = Options { runs: 8, ..Options::default() };
    let mut checked = false;
    kuna_semcheck::session::drive(script, None, &[specs()], |prog, fd| {
        let r = kuna_semcheck::check::check_function(prog, fd, None, &opts);
        assert_eq!(r.verdict, Verdict::Agrees(8), "{}", r.render());
        let env = kuna_semcheck::state::Env::new(prog, opts.seed).unwrap();
        let calls = kuna_semcheck::calls::sites(fd, &env);
        let program = kuna_semcheck::program::compile(prog, fd, &calls);
        let drop = kuna_semcheck::mutate::mutants(&program, &calls).into_iter()
            .find(|m| m.operator == Operator::DropArg).expect("a callee register argument");
        let (r, _, reached) = kuna_semcheck::check::check_mutant(prog, fd, &opts, drop).unwrap();
        assert!(reached);
        assert!(r.verdict.label().starts_with("UNKNOWN(callee-replay"), "{}", r.render());
        assert!(r.verdict.label().contains("did not complete a concrete replay"), "{}", r.render());
        checked = true;
    }).unwrap();
    assert!(checked);
}

/// `g(p, n)`: `p[16] = 7` (an int), `sink()`, then `rep movsb` of 16 bytes
/// from `p` to `p + (n & 7) + 1`, an overlap kuna's `memcpy` does not define
/// and kuna cannot see. The copy is a declared divergence, but what the run did
/// before it is still compared: a mutant of the store dies at the call.
#[test]
fn a_call_before_an_overlapping_copy_is_still_compared() {
    let text = [
        0x53, 0x55, 0x48, 0x89, 0xfb, 0x89, 0xd5, 0xc7, 0x43, 0x40, 7, 0, 0, 0, 0xe8, 0, 0, 0, 0, 0x83, 0xe5, 0x07, 0x48, 0x89, 0xde,
        0x48, 0x8d, 0x7c, 0x2b, 0x01, 0xb9, 0x10, 0, 0, 0, 0xf3, 0xa4, 0x5d, 0x5b, 0xc3,
    ];
    let path = object("overlap", &text, &[("g", 0, text.len() as u64)], &[(15, "sink")]);
    let r = &check(&path, &["g"], &Options::default())[0];
    assert_eq!(r.verdict.label(), "DIVERGES(copy-overlap)", "{}", r.render());
    let script = kuna_semcheck::session::binary_script(&path.to_string_lossy(), &["g".to_string()], &[]);
    let mut killed = Vec::new();
    kuna_semcheck::session::run_steps(script, None, &[specs()], true, None, |step| {
        let kuna_semcheck::session::Step::Decompiled { prog, fd, .. } = step else { return };
        let opts = Options::default();
        let env = kuna_semcheck::state::Env::new(prog, opts.seed).unwrap();
        let calls = kuna_semcheck::calls::sites(fd, &env);
        let program = kuna_semcheck::program::compile(prog, fd, &calls);
        for m in kuna_semcheck::mutate::mutants(&program, &calls).into_iter().filter(|m| m.operator == kuna_semcheck::mutate::Operator::Constant) {
            if let Some((r, what, _)) = kuna_semcheck::check::check_mutant(prog, fd, &opts, m) {
                killed.push((what, r.verdict.label()));
            }
        }
    })
    .unwrap();
    let stored: Vec<_> = killed.iter().filter(|(what, _)| what.ends_with("at 0x400007")).collect();
    assert!(!stored.is_empty(), "{killed:?}");
    assert!(stored.iter().all(|(_, label)| label == "DIFFERS"), "{killed:?}");
}

/// The first store is outside both copy ranges, with no call to snapshot it.
#[test]
fn memory_and_operands_of_an_overlapping_copy_are_compared_without_a_call() {
    let text = [
        0xc7, 0x47, 0x40, 7, 0, 0, 0, 0x83, 0xe2, 0x07, 0x48, 0x89, 0xfe, 0x48, 0x8d, 0x7c, 0x17, 0x01, 0xb9, 16, 0, 0, 0, 0xf3, 0xa4, 0xc3,
    ];
    let path = object("overlap_prefix", &text, &[("g", 0, text.len() as u64)], &[]);
    let opts = Options { runs: 16, ..Options::default() };
    let r = &check(&path, &["g"], &opts)[0];
    assert_eq!(r.verdict.label(), "DIVERGES(copy-overlap)", "{}", r.render());

    let script = kuna_semcheck::session::binary_script(&path.to_string_lossy(), &["g".to_string()], &[]);
    let mut checked = false;
    kuna_semcheck::session::drive(script, None, &[specs()], |prog, fd| {
        let env = kuna_semcheck::state::Env::new(prog, opts.seed).unwrap();
        let calls = kuna_semcheck::calls::sites(fd, &env);
        let program = kuna_semcheck::program::compile(prog, fd, &calls);
        let mutants = kuna_semcheck::mutate::mutants(&program, &calls);
        let store = mutants.iter().copied()
            .find(|m| m.operator == kuna_semcheck::mutate::Operator::DropStore)
            .expect("a mutant that drops the first store");
        let (r, _, reached) = kuna_semcheck::check::check_mutant(prog, fd, &opts, store).unwrap();
        assert!(reached);
        assert_eq!(r.verdict.label(), "DIFFERS", "{}", r.render());
        assert!(r.lines.iter().any(|l| l.starts_with("memory before overlapping copy")), "{}", r.render());

        let mask = mutants.into_iter().find(|m| {
            m.operator == kuna_semcheck::mutate::Operator::Constant
                && matches!(program.blocks[m.block].ops[m.op].kind, kuna_semcheck::program::Kind::Eval(kuna_num::opcodes::OpCode::CPUI_INT_AND))
        }).expect("a mutant that changes the destination mask");
        let (r, _, reached) = kuna_semcheck::check::check_mutant(prog, fd, &opts, mask).unwrap();
        assert!(reached);
        assert_eq!(r.verdict.label(), "DIFFERS", "{}", r.render());
        assert!(r.lines.iter().any(|l| l.starts_with("overlapping copy at")), "{}", r.render());
        checked = true;
    })
    .unwrap();
    assert!(checked);
}

#[test]
fn a_wide_copy_counts_bytes_instead_of_elements() {
    let text = [
        0x83, 0xe2, 0x07, 0x48, 0x89, 0xfe, 0x48, 0x8d, 0x7c, 0x17, 0x01,
        0xb9, 2, 0, 0, 0, 0xf3, 0x48, 0xa5, 0xc3,
    ];
    let path = object("overlap_wide", &text, &[("g", 0, text.len() as u64)], &[]);
    let r = &check(&path, &["g"], &Options { runs: 16, ..Options::default() })[0];
    assert_eq!(r.verdict.label(), "DIVERGES(copy-overlap)", "{}", r.render());
}

#[test]
fn a_copy_in_a_loop_is_compared_at_the_overlapping_visit() {
    let text = [
        0x49, 0x89, 0xf8, 0x48, 0x89, 0xfe, 0x48, 0x8d, 0xbf, 0x80, 0, 0, 0, 0xba, 2, 0, 0, 0, 0xb9, 16, 0, 0, 0,
        0xf3, 0xa4, 0x4c, 0x89, 0xc6, 0x49, 0x8d, 0x78, 0x01, 0xff, 0xca, 0x75, 0xee, 0xc3,
    ];
    let path = object("copy_loop", &text, &[("g", 0, text.len() as u64)], &[]);
    let r = &check(&path, &["g"], &Options { runs: 16, ..Options::default() })[0];
    assert_eq!(r.verdict.label(), "DIVERGES(copy-overlap)", "{}", r.render());
}

/// `g`: `mov ebx, 5; call h; mov eax, ebx; ret`, where `h` is `mov ebx, 7;
/// ret`. `h` changes RBX, which the convention says it preserves; kuna's C
/// follows the convention and returns 5, the program returns 7. The machine
/// puts RBX back as kuna assumes, so only the rerun that keeps the change
/// tells the run apart from an agreement.
#[test]
fn a_callee_that_breaks_the_convention_is_not_an_agreement() {
    let text = [0xbb, 5, 0, 0, 0, 0xe8, 6, 0, 0, 0, 0x89, 0xd8, 0xc3, 0x90, 0x90, 0x90, 0xbb, 7, 0, 0, 0, 0xc3];
    let path = object("clobber", &text, &[("g", 0, 13), ("h", 16, 6)], &[]);
    let r = &check(&path, &["g"], &Options::default())[0];
    let label = r.verdict.label();
    assert!(label.starts_with("UNKNOWN(abi-violation: the callee at 0x"), "{}", r.render());
    assert!(label.contains("changes RBX"), "{}", r.render());
}

/// `g`: `mov r11d, 5; call h; mov eax, r11d; ret`, where `h` is `mov r11d, 7;
/// ret`. The convention does not say a callee preserves R11 (the x86-64 cspec
/// lists only RAX, RDX and XMM0 as killed, and the argument and scratch
/// registers not at all), so the machine keeps the 7 `h` left. kuna's C keeps
/// the 5 across the call. Putting R11 back on the machine side made that an
/// agreement.
#[test]
fn a_register_the_convention_does_not_preserve_keeps_the_callee_s_value() {
    let text = [0x41, 0xbb, 5, 0, 0, 0, 0xe8, 5, 0, 0, 0, 0x44, 0x89, 0xd8, 0xc3, 0x90, 0x41, 0xbb, 7, 0, 0, 0, 0xc3];
    let path = object("r11", &text, &[("g", 0, 15), ("h", 16, 7)], &[]);
    let r = &check(&path, &["g"], &Options::default())[0];
    assert_eq!(r.verdict.label(), "DIFFERS", "{}", r.render());
    assert!(r.lines.iter().any(|l| l.contains("machine  RAX = 0x0000000000000007")), "{}", r.render());
}

/// `h` returns with `pop rcx; jmp rcx`, an indirect jump to its return
/// address, as ARM's `ldr pc, [sp], #8` does. The machine took that jump as a
/// branch inside the callee and ran the rest of `g` there, so `g`'s `pop rbx`
/// looked like `h` changing RBX.
#[test]
fn a_callee_that_jumps_to_its_return_address_returns() {
    let text = [0x53, 0xbb, 5, 0, 0, 0, 0xe8, 4, 0, 0, 0, 0x89, 0xd8, 0x5b, 0xc3, 0x59, 0xff, 0xe1];
    let path = object("jmp_return", &text, &[("g", 0, 15), ("h", 15, 3)], &[]);
    let r = &check(&path, &["g"], &Options::default())[0];
    assert!(r.verdict.label().starts_with("AGREES"), "{}", r.render());
    assert!(!r.render().contains("changes RBX"), "{}", r.render());
}

/// `skip`: `add rsp, 8; ret` returns past the harness's return address, to
/// whatever the stack holds above it. That is not the return kuna's C makes.
#[test]
fn a_return_to_another_address_is_not_a_return() {
    let text = [0x48, 0x83, 0xc4, 0x08, 0xc3];
    let path = object("skip", &text, &[("skip", 0, text.len() as u64)], &[]);
    let r = &check(&path, &["skip"], &Options::default())[0];
    let label = r.verdict.label();
    assert!(label.starts_with("UNKNOWN(unsupported-op: return at 0x"), "{}", r.render());
    assert!(label.contains("not to the return address"), "{}", r.render());
}

#[test]
fn a_concrete_callee_returning_to_unmapped_code_does_not_resume_its_caller() {
    let text = [
        0x48, 0x83, 0xec, 0x08, 0xe8, 0x0a, 0, 0, 0, 0x48, 0x83, 0xc4, 0x08, 0xb8, 7, 0, 0, 0, 0xc3,
        0x48, 0xc7, 0x04, 0x24, 0, 0, 0x50, 0, 0xc3,
    ];
    let path = object("nested_return", &text, &[("caller", 0, 19), ("helper", 19, 9)], &[]);
    let r = &check(&path, &["caller"], &Options { runs: 1, ..Options::default() })[0];
    assert!(r.verdict.label().starts_with("UNKNOWN(unsupported-op: a callee returned to unmapped address 0x500000"), "{}", r.render());
}

#[test]
fn a_wrong_return_after_a_concrete_call_does_not_count_as_agreement() {
    let text = [
        0x48, 0x83, 0xec, 0x08, 0xe8, 0x0c, 0, 0, 0, 0x48, 0x83, 0xc4, 0x08,
        0x83, 0xc0, 0x04, 0x48, 0x83, 0xc4, 0x08, 0xc3, 0xb8, 3, 0, 0, 0, 0xc3,
    ];
    let path = object("caller_return", &text, &[("caller", 0, 21), ("helper", 21, 6)], &[]);
    let r = &check(&path, &["caller"], &Options { runs: 1, ..Options::default() })[0];
    assert!(r.verdict.label().starts_with("UNKNOWN(unsupported-op: return at"), "{}", r.render());
    assert!(r.verdict.label().contains("not to the return address"), "{}", r.render());
}

#[test]
fn a_wrong_return_does_not_hide_an_earlier_call_difference() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/datatests/injectoverride.xml");
    let opts = Options { runs: 16, ..Options::default() };
    let result = kuna_semcheck::check_datatest(&path.to_string_lossy(), &[specs()], &opts);
    assert!(result.error.is_none(), "{:?}", result.error);
    let report = result.reports.iter().find(|r| r.function == "callind_inject").unwrap();
    assert_eq!(report.verdict.label(), "DIFFERS", "{}", report.render());
    assert!(report.lines.iter().any(|l| l.starts_with("call 1 ")), "{}", report.render());
}

#[test]
fn tail_calls_can_return_through_an_unmodelled_link_register() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/stages/kuna-calleereadarg-a64.xml");
    let opts = Options { runs: 4, ..Options::default() };
    let result = kuna_semcheck::check_datatest(&path.to_string_lossy(), &[specs()], &opts);
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(result.reports.len(), 2);
    for report in &result.reports {
        assert_eq!(report.verdict, Verdict::Agrees(4), "{}", report.render());
    }
}

/// `f(a)`: `sink(a)`, then `a - 3`, negated when negative. The checks of a
/// function's mutants share its setup and the machine's runs; each mutant
/// still gets what a check of it alone gets, whatever ran before it, a
/// `noreturn` mutant whose call every run reaches included.
#[test]
fn a_mutant_checked_on_shared_runs_ends_as_it_does_alone() {
    let text = [
        0x53, 0x89, 0xfb, 0xe8, 0, 0, 0, 0, 0x8d, 0x43, 0xfd, 0x85, 0xdb, 0x79, 0x02, 0xf7, 0xd8, 0x5b, 0xc3,
    ];
    let path = object("shared_mutants", &text, &[("f", 0, text.len() as u64)], &[(4, "sink")]);
    let opts = Options { runs: 32, ..Options::default() };
    let script = kuna_semcheck::session::binary_script(&path.to_string_lossy(), &["f".to_string()], &[]);
    let mut operators = std::collections::BTreeSet::new();
    let mut killed = 0;
    kuna_semcheck::session::drive(script, None, &[specs()], |prog, fd| {
        let env = kuna_semcheck::state::Env::new(prog, opts.seed).unwrap();
        let calls = kuna_semcheck::calls::sites(fd, &env);
        let program = kuna_semcheck::program::compile(prog, fd, &calls);
        let mutants = kuna_semcheck::mutate::mutants(&program, &calls);
        let alone: Vec<_> = mutants.iter().map(|&m| kuna_semcheck::check::check_mutant(prog, fd, &opts, m)).collect();
        let prepared = kuna_semcheck::check::prepare(prog, fd, &opts, false).unwrap_or_else(|r| panic!("{}", r.render()));
        let shared = kuna_semcheck::check::Shared::new(&prepared);
        let base = kuna_semcheck::check::check_shared(prog, fd, &opts, &shared);
        let fresh = kuna_semcheck::check::check_function(prog, fd, None, &opts);
        assert_eq!((base.verdict.label(), &base.lines), (fresh.verdict.label(), &fresh.lines));
        let key = |r: &Option<(kuna_semcheck::report::Report, String, bool)>| {
            r.as_ref().map(|(r, what, reached)| (r.verdict.label(), r.lines.clone(), what.clone(), *reached))
        };
        for order in [false, true] {
            let mut picked: Vec<_> = mutants.iter().copied().zip(&alone).collect();
            if order {
                picked.reverse();
            }
            for (m, alone) in picked {
                let got = kuna_semcheck::check::check_mutant_shared(prog, fd, &opts, m, &shared);
                assert_eq!(key(&got), key(alone), "{m:?}");
                operators.insert(format!("{:?}", m.operator));
                killed += usize::from(got.is_some_and(|(r, _, _)| r.verdict.label() == "DIFFERS"));
            }
        }
    })
    .unwrap();
    assert!(operators.contains("NoReturn") && operators.contains("Branch") && operators.contains("Constant"), "{operators:?}");
    assert!(killed > 0);
}

/// `x == 0x1badb002` is a branch no random run takes; with concolic
/// queries z3 gives the input that takes it, and one more run agrees. Skipped
/// where z3 is not installed.
#[test]
fn concolic_inputs_reach_a_branch_random_runs_miss() {
    if Command::new("z3").arg("-version").output().is_err() {
        assert!(std::env::var_os("KUNA_SEMCHECK_REQUIRE_Z3").is_none(), "KUNA_SEMCHECK_REQUIRE_Z3 is set and z3 does not run");
        return;
    }
    let text = [
        0x55, 0x48, 0x89, 0xe5, 0x89, 0xf9, 0x83, 0xe1, 0x01, 0x81, 0xff, 0x02, 0xb0, 0xad, 0x1b, 0xb8, 0x07, 0x00, 0x00, 0x00,
        0x0f, 0x45, 0xc1, 0x5d, 0xc3,
    ];
    let path = object("magic", &text, &[("magic", 0, text.len() as u64)], &[]);
    let report = |concolic| check(&path, &["magic"], &Options { runs: 64, concolic, ..Options::default() }).remove(0);
    assert_eq!(report(0).verdict.label(), "AGREES(64)");
    let r = report(8);
    assert_eq!(r.verdict.label(), "AGREES(65)");
    let s = r.concolic.unwrap();
    assert_eq!((s.models, s.solver), (1, kuna_semcheck::concolic::SolverState::Ran), "{}", r.render());
}

/// `--concolic` with no z3 to run says so, in the lines and the JSON, instead
/// of an `AGREES` that looks like the random runs and the concolic ones both
/// passed.
#[test]
fn concolic_without_z3_says_so() {
    let text = [
        0x55, 0x48, 0x89, 0xe5, 0x89, 0xf9, 0x83, 0xe1, 0x01, 0x81, 0xff, 0x02, 0xb0, 0xad, 0x1b, 0xb8, 0x07, 0x00, 0x00, 0x00,
        0x0f, 0x45, 0xc1, 0x5d, 0xc3,
    ];
    let path = object("magic_noz3", &text, &[("magic", 0, text.len() as u64)], &[]);
    let out = Command::new(env!("CARGO_BIN_EXE_kuna-semcheck"))
        .args(["check", &path.to_string_lossy(), "magic", "--runs", "16", "--concolic", "4", "--json", "--sleighpath", &specs()])
        .env("PATH", "")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let row: serde_json::Value = text.lines().find(|l| l.starts_with('{')).map(|l| serde_json::from_str(l).unwrap()).unwrap();
    assert_eq!(row["z3"]["solver"], "unavailable", "{text}");
    assert!(row["lines"].as_array().unwrap().iter().any(|l| l.as_str().unwrap().contains("z3 could not be started")), "{text}");
}

/// The lift check's kuna side runs one instruction from the named registers: `sub rsp,
/// 8` moves the stack pointer down 8, `call rax` pushes the return address
/// and goes to `rax`, and the same seed gives the same lines.
#[test]
fn step_runs_one_instruction_from_the_named_registers() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../kuna-analysis/tests/fixtures/katavm_level1_x86_64");
    let path = path.to_string_lossy().into_owned();
    let specs = specs();
    let args = ["step", &path, "--regs", "RSP,RAX", "--flags", "CF,ZF", "--limit", "8", "--states", "1", "--canonical", "--sleighpath", &specs];
    let out = semcheck(&args);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let lines: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let hex = |v: &serde_json::Value| u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
    let sub = lines.iter().find(|l| l["form"] == "sub RSP,#").expect("a sub rsp");
    assert_eq!(hex(&sub["out"]["RSP"]), hex(&sub["in"]["RSP"]) - 8);
    let call = lines.iter().find(|l| l["form"] == "call RAX").expect("a call rax");
    assert_eq!(hex(&call["next"]), hex(&call["in"]["RAX"]));
    assert_eq!(call["writes"].as_object().unwrap().len(), 8);
    assert_eq!(String::from_utf8_lossy(&semcheck(&args).stdout), text);
}
