//! Verdicts on stage tests that pin harness behavior. Each of these was once a
//! false `DIFFERS` or a wrong `AGREES`, so a change that brings one back fails
//! here instead of reading as a kuna bug.

use std::path::PathBuf;

use kuna_semcheck::{check_datatest, Options};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// `(function, verdict label)` for every function the test's script decompiles.
fn verdicts(test: &str) -> Vec<(String, String)> {
    let specs = repo().join("specs").to_string_lossy().into_owned();
    let path = repo().join("tests/stages").join(format!("{test}.xml"));
    let res = check_datatest(&path.to_string_lossy(), &[specs], &Options::default());
    assert_eq!(res.error, None, "{test}");
    res.reports.iter().map(|r| (r.function.clone(), r.verdict.label())).collect()
}

fn of<'a>(v: &'a [(String, String)], names: &[&str]) -> Vec<&'a str> {
    v.iter().filter(|(f, _)| names.contains(&f.as_str())).map(|(_, l)| l.as_str()).collect()
}

/// The first pass sets `narrowext off`, the bug the test pins; the second is the
/// fix. Inputs keep the documented RV64 extension in both.
#[test]
fn narrowext_bug_pass_differs_and_fix_pass_agrees() {
    let v = verdicts("kuna-narrowext");
    let all = "AGREES(256)";
    assert_eq!(
        of(&v, &["pi", "pus", "pu", "psc"]),
        ["DIFFERS", all, "DIFFERS", "DIFFERS", all, all, all, all]
    );
}

#[test]
fn an_alternative_for_omitted_register_bytes_can_prove_a_difference() {
    let v = verdicts("gh1922-pushpad-caller-readarg-thumb");
    assert_eq!(of(&v, &["vsend", "vsendz"]), ["DIFFERS"; 2]);
}

/// The machine starts with the value an `entry-register` directive states, and
/// the function with the same body and no directive still gets any value.
#[test]
fn a_stated_entry_register_holds_on_both_sides() {
    let v = verdicts("kuna-entry-register");
    assert_eq!(of(&v, &["worker", "twin"]), ["AGREES(256)"; 2]);
}

/// The value stated for the return register is what both sides read there, and
/// a jump to it, straight or through a copy, returns on both.
#[test]
fn a_stated_return_address_is_the_one_both_sides_return_to() {
    let specs = repo().join("specs").to_string_lossy().into_owned();
    let dir = std::env::temp_dir().join(format!("kuna-semcheck-return-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // move v0,ra; jr ra; nop, then move t9,ra; jr t9; li v0,7, in each byte order. Last
    // mv t3,ra; li ra,0x1018; mv t1,ra; li a0,7; jr t1, whose target adds 1 and does
    // jr t3: a jump to another known address is no return on either side.
    for (n, (arch, body)) in [
        ("MIPS:BE:32:default", "03e0102503e0000800000000"),
        ("MIPS:LE:32:default", "2510e0030800e00300000000"),
        ("MIPS:BE:32:default", "03e0c8250320000824020007"),
        ("MIPS:LE:32:default", "25c8e0030800200307000224"),
        ("RISCV:LE:64:default", "138e0000b7100000938080011383000013057000670003001305150067000e00"),
    ].into_iter().enumerate() {
        let path = dir.join(format!("{n}.xml"));
        std::fs::write(&path, format!(
            "<decompilertest><binaryimage arch=\"{arch}\"><bytechunk space=\"ram\" offset=\"0x1000\">{body}</bytechunk>\
             <symbol space=\"ram\" offset=\"0x1000\" name=\"f\"/></binaryimage><script><com>map entry-register f ra 0x2000</com>\
             <com>lo fu f</com><com>decompile</com><com>quit</com></script></decompilertest>"
        )).unwrap();
        let res = check_datatest(&path.to_string_lossy(), &[specs.clone()], &Options::default());
        assert_eq!(res.error, None);
        let labels: Vec<_> = res.reports.iter().map(|r| r.verdict.label()).collect();
        assert_eq!(labels, ["AGREES(256)"], "{arch} {n}: {}", res.reports[0].render());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Where a function returns to is the same whether or not something is stated of
/// another register.
#[test]
fn another_stated_register_leaves_the_return_address_alone() {
    let specs = repo().join("specs").to_string_lossy().into_owned();
    let dir = std::env::temp_dir().join(format!("kuna-semcheck-other-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // move v0,s0; jr ra; nop, twice.
    for (order, body) in [("BE", "0200102503e0000800000000"), ("LE", "251000020800e00300000000")] {
        let path = dir.join(format!("{order}.xml"));
        std::fs::write(&path, format!(
            "<decompilertest><binaryimage arch=\"MIPS:{order}:32:default\"><bytechunk space=\"ram\" offset=\"0x1000\">{body}{body}</bytechunk>\
             <symbol space=\"ram\" offset=\"0x1000\" name=\"stated\"/><symbol space=\"ram\" offset=\"0x100c\" name=\"plain\"/></binaryimage>\
             <script><com>map entry-register stated s0 0x2000</com><com>lo fu stated</com><com>decompile</com>\
             <com>lo fu plain</com><com>decompile</com><com>quit</com></script></decompilertest>"
        )).unwrap();
        let (prog, commands, _env) =
            kuna_semcheck::session::load_datatest(&path.to_string_lossy(), &[specs.clone()]).unwrap();
        let mut held = Vec::new();
        kuna_semcheck::session::run(commands, Some(prog), &[specs.clone()], false, None, |prog, fd| {
            let prepared = kuna_semcheck::check::prepare(prog, fd, &Options::default(), false).unwrap_or_else(|r| panic!("{}", r.render()));
            let loc = prog.arch().get_register_varnode(b"ra").unwrap();
            let space = loc.space.unwrap();
            let bytes: [u8; 4] = std::array::from_fn(|i| prepared.env().initial_byte(0, &space, loc.offset + i as u64));
            let ra = if order == "BE" { u32::from_be_bytes(bytes) } else { u32::from_le_bytes(bytes) };
            assert_eq!(prepared.env().ret_addr, Some(u64::from(ra)), "{order} {}", fd.get_name());
            held.push(ra);
        })
        .unwrap();
        assert!(held.len() == 2 && held[0] == held[1], "{order}: {held:x?}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A directive for half of a register the whole program tracks. In the function
/// it names, the register holds the default with that half replaced, whichever
/// end the half is at; the same body elsewhere has the default; and a register
/// nothing states is chosen anew for each run.
#[test]
fn a_stated_half_and_a_wider_default_make_one_value() {
    // `return r12;` twice and `return r13;`, then the same of s0 and s1, and of t9
    // and s1 where the loader's probe gives t9, whose low half starts where t9 does.
    let x64 = ("x86:LE:64:default:gcc", ["4c89e0c3", "4c89e0c3", "4c89e8c3"], ["R12", "R12D", "R13"]);
    let mips = (
        "MIPS:BE:64:default",
        ["0200102503e0000800000000", "0200102503e0000800000000", "0220102503e0000800000000"],
        ["s0", "s0_lo", "s1"],
    );
    let probed = (
        "MIPS:LE:64:default",
        ["251020030800e00300000000", "251020030800e00300000000", "251020020800e00300000000"],
        ["t9", "t9_lo", "s1"],
    );
    let specs = repo().join("specs").to_string_lossy().into_owned();
    let dir = std::env::temp_dir().join(format!("kuna-semcheck-entry-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (n, (arch, bodies, [whole, half, free])) in [x64, mips, probed].into_iter().enumerate() {
        let names = ["worker", "twin", "other"];
        let mut image = String::new();
        let mut script = format!("<com>map entry-register worker {half} 5</com>");
        if whole != "t9" {
            // A range, since x86-64's specification tracks DF over all of `ram`,
            // which hides a value without one.
            script = format!("<com>set track {whole} 0x1111111122222222 0x1000 0x1030</com>{script}");
        }
        for (i, (name, body)) in names.iter().zip(bodies).enumerate() {
            let at = 0x1000 + 0x10 * i;
            image += &format!("<bytechunk space=\"ram\" offset=\"{at:#x}\">{body}</bytechunk><symbol space=\"ram\" offset=\"{at:#x}\" name=\"{name}\"/>");
            script += &format!("<com>lo fu {name}</com><com>decompile</com>");
        }
        let path = dir.join(format!("{n}.xml"));
        std::fs::write(&path, format!(
            "<decompilertest><binaryimage arch=\"{arch}\">{image}</binaryimage><script>{script}<com>quit</com></script></decompilertest>"
        )).unwrap();
        let (mut prog, commands, _env) =
            kuna_semcheck::session::load_datatest(&path.to_string_lossy(), &[specs.clone()]).unwrap();
        if whole == "t9" {
            let loc = prog.arch().get_register_varnode(b"t9").unwrap();
            prog.arch_mut().loader_mips_t9 = Some((loc, std::rc::Rc::new(|_| Some(0x1111_1111_2222_2222))));
        }
        let mut seen = Vec::new();
        let opts = Options::default();
        kuna_semcheck::session::run(commands, Some(prog), &[specs.clone()], false, None, |prog, fd| {
            let prepared = kuna_semcheck::check::prepare(prog, fd, &opts, false).unwrap_or_else(|r| panic!("{}", r.render()));
            let register = |name: &str, run: u32| {
                let loc = prog.arch().get_register_varnode(name.as_bytes()).unwrap();
                let space = loc.space.unwrap();
                let byte = |i| prepared.env().initial_byte(run, &space, loc.offset + i);
                let bytes: [u8; 8] = std::array::from_fn(|i| byte(i as u64));
                if space.is_big_endian() { u64::from_be_bytes(bytes) } else { u64::from_le_bytes(bytes) }
            };
            let known = if fd.get_name() == "worker" { 0x1111_1111_0000_0005 } else { 0x1111_1111_2222_2222 };
            assert!((0..256).all(|run| register(whole, run) == known), "{arch} {}: {:#x}", fd.get_name(), register(whole, 0));
            // Some runs take their values from a short list of edge cases, so they repeat.
            let random: std::collections::BTreeSet<u64> = (0..256).map(|run| register(free, run)).collect();
            assert!(random.len() > 128, "{arch} {}: {}", fd.get_name(), random.len());
            for (name, chosen) in [(whole, false), (free, true)] {
                let loc = prog.arch().get_register_varnode(name.as_bytes()).unwrap();
                let space = loc.space.unwrap();
                assert!((0..8).all(|i| prepared.env().input_place(&space, loc.offset + i).is_some() == chosen), "{arch} {name}");
            }
            let report = kuna_semcheck::check::check_function(prog, fd, None, &opts);
            seen.push((fd.get_name().to_string(), report.verdict.label()));
        })
        .unwrap();
        assert_eq!(seen, names.map(|name| (name.to_string(), "AGREES(256)".to_string())), "{arch}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A 32-bit `int` argument in a 64-bit RISC-V register arrives sign-extended.
#[test]
fn riscv_arguments_keep_their_abi_extension() {
    let v = verdicts("kuna-constptrdeclared-riscv");
    assert_eq!(of(&v, &["rq", "ru", "rl"]), ["AGREES(256)"; 3]);
}

/// A stack slot kuna writes as a varnode is the memory a later LOAD reads.
#[test]
fn stack_varnode_writes_reach_loads() {
    let v = verdicts("kuna-arrayextent");
    let agree = of(&v, &["h_clang", "h_gcc", "m_clang", "m_gcc"]);
    assert!(!agree.is_empty() && agree.iter().all(|l| *l == "AGREES(256)"), "{agree:?}");
}

/// Cut run-on rows are a declared divergence, and the placeholder label of a
/// table's default row never matches a selector.
#[test]
fn run_on_switch_rows_are_declared() {
    let v = verdicts("kuna-switchrunonguard");
    assert_eq!(of(&v, &["pick", "pick2"]), ["DIVERGES(switchrunon-cut-row)"; 2]);
}

/// A return kept in a temporary is compared at the register the model
/// returns its type in.
#[test]
fn return_in_a_temporary_is_compared_at_the_model_register() {
    let v = verdicts("kuna-gobool");
    assert_eq!(of(&v, &["is_one"]), ["AGREES(256)"; 2]);
}

/// A switch row goes to the out-edge its table entry reaches, never silently to
/// the default.
#[test]
fn switch_rows_follow_their_table_entries() {
    let v = verdicts("regionstructure-switch");
    assert_eq!(of(&v, &["dispatch"]), ["AGREES(256)"; 2]);
}

/// A `bool` passed on the stack is 0 or 1 in its low byte, as one in a register.
#[test]
fn stack_bool_parameters_are_zero_or_one() {
    let v = verdicts("kuna-stackobjects");
    let checked = of(&v, &["param_reuse", "param_pair", "param_scalar_escaped"]);
    assert!(!checked.is_empty() && checked.iter().all(|l| *l == "AGREES(256)"), "{checked:?}");
}

/// A return kuna folded to a constant is compared at the register the model
/// returns it in.
#[test]
fn constant_returns_are_compared_at_the_model_register() {
    let v = verdicts("kuna-bejoin-sparc");
    let checked = of(&v, &["same", "one_after", "zero_after", "keep_zero"]);
    assert!(!checked.is_empty() && checked.iter().all(|l| l.starts_with("AGREES(")), "{checked:?}");
}

/// A call whose prototype has no output keeps its value in a temporary that a
/// copy moves to a register: the value is the register's after the call.
#[test]
fn a_call_value_cast_into_a_register_is_the_registers() {
    let v = verdicts("ghdec-realtypes-pointee");
    let checked = of(&v, &["acl_calc_mask"]);
    assert!(!checked.is_empty() && checked.iter().all(|l| *l == "AGREES(256)"), "{checked:?}");
}

/// Reading past an array into a callee-saved register's spill is undefined in
/// C: kuna never stores the spill, so its side reads uninitialized stack, and
/// the run is not a difference.
#[test]
fn reading_a_register_spill_past_an_array_is_undefined() {
    let v = verdicts("kuna-arrayextent");
    let checked = of(&v, &["q_clang", "w_clang"]);
    assert!(!checked.is_empty() && checked.iter().all(|l| l.starts_with("UNKNOWN")), "{checked:?}");
}

/// A system call writes the kernel's result register: `on` agrees, `off` (the
/// bug the test pins) differs, and `auto` on an image that names no operating
/// system leaves the register unwritten, which is declared.
#[test]
fn system_call_result_follows_the_kernel() {
    let v = verdicts("kuna-syscallregs-arm");
    assert_eq!(of(&v, &["pair"]), ["AGREES(256)", "DIFFERS", "DIVERGES(syscall-result)"]);
    let v = verdicts("kuna-x64syscall");
    assert_eq!(of(&v, &["kernel_call"]), ["DIFFERS", "AGREES(256)", "AGREES(256)"]);
    assert_eq!(of(&verdicts("kuna-ownreturn"), &["sys2nr"]), ["DIVERGES(syscall-result)"]);
}

/// A removed Go bounds-check panic and a cut arm64e pointer-authentication
/// trap are declared; the checks kuna keeps agree.
#[test]
fn removed_checks_are_declared() {
    let v = verdicts("kuna-gobounds");
    assert_eq!(of(&v, &["pick"]), ["AGREES(256)", "DIVERGES(panic-check)", "AGREES(256)"]);
    let specs = repo().join("specs").to_string_lossy().into_owned();
    let path = repo().join("tests/stages/kuna-ptrauthtrap.xml");
    let res = check_datatest(&path.to_string_lossy(), &[specs], &Options::default());
    let v: Vec<_> = res.reports.iter().map(|r| (r.function.clone(), r.verdict.label())).collect();
    assert_eq!(of(&v, &["x30check", "x30forged"]), ["DIVERGES(ptrauth-trap)", "AGREES(256)"]);
}

/// A call kuna knows does not return only by its callee's name (flow plants a
/// halt after it) ends the run as kuna's does, instead of running on past it.
#[test]
fn a_call_flow_halts_after_does_not_return() {
    let v = verdicts("ghangr-noreturn_extern");
    let victim = of(&v, &["victim"]);
    assert!(!victim.is_empty() && victim.iter().all(|l| *l == "AGREES(256)"), "{v:?}");
}

/// x86's segment bases point at a TLS block, not into the image: the
/// stack-protector guard at `fs:0x28` reads the same before and after a call.
#[test]
fn the_stack_guard_survives_a_call() {
    let specs = repo().join("specs").to_string_lossy().into_owned();
    let path = repo().join("decompiler/crates/kuna-analysis/tests/fixtures/katavm_level1_x86_64");
    let reports =
        kuna_semcheck::check_binary(&path.to_string_lossy(), &["sub_12d0".into()], &[], &[specs], None, &Options::default()).unwrap();
    let labels: Vec<String> = reports.iter().map(|r| r.verdict.label()).collect();
    assert_eq!(labels, ["AGREES(256)"]);
}

/// A Thumb `bx` to Thumb code switches to the mode the target decodes in
/// anyway, and barriers and the exclusive monitor change nothing on one thread.
#[test]
fn thumb_interworking_and_barriers_run() {
    for (test, names) in [("kuna-veneer-tailcall", &["ret_veneer", "plain_veneer"][..]), ("kuna-syscallregs-arm", &["fence"])] {
        let v = verdicts(test);
        let got = of(&v, names);
        assert!(!got.is_empty() && got.iter().all(|l| *l == "AGREES(256)"), "{test}: {v:?}");
    }
}

/// x87: `fild`, `fld1` and a spill to a `float` slot run in the 80-bit format,
/// and a `double` returned in `ST0` is rounded from it before the compare.
#[test]
fn x87_extended_values_run_and_return() {
    let v = verdicts("kuna-integer-float-rounding-x87");
    assert_eq!(of(&v, &["cmpf", "lt1", "l2d2f"]), ["AGREES(256)", "AGREES(256)", "AGREES(256)"]);
}

/// A parameter kuna's recovered prototype types `bool` keeps both sides to 0
/// and 1, which is kuna's claim, not the program's; a second pass gives it any
/// byte, and `flagparam` agrees there too.
#[test]
fn an_inferred_bool_parameter_is_also_checked_with_any_byte() {
    let specs = repo().join("specs").to_string_lossy().into_owned();
    let path = repo().join("tests/stages/kuna-boolbyte.xml");
    let res = check_datatest(&path.to_string_lossy(), &[specs], &Options::default());
    let rows: Vec<_> = res.reports.iter().filter(|r| r.function == "flagparam").collect();
    let all: String = rows.iter().map(|r| r.render()).collect();
    assert!(rows.iter().all(|r| r.verdict.label() == "AGREES(256)"), "{all}");
    assert!(rows.iter().any(|r| r.lines.iter().any(|l| l.contains("types bool also took any byte"))), "{all}");
}

/// `f` keeps a register over a call kuna's IR says the callee preserves; the
/// callee is stubbed, so the machine kills it as the convention allows, and
/// whether `f` agrees then rests on kuna's unchecked claim: not AGREES.
#[test]
fn a_preservation_kuna_claims_for_a_stubbed_callee_is_not_agreement() {
    let v = verdicts("kuna-calleescratchbody");
    let f = of(&v, &["f"]);
    assert!(f.iter().all(|l| l.starts_with("UNKNOWN(guessed-callee")), "{v:?}");
}

/// An indirect jump out of the image to anything but the return address,
/// where kuna makes no call, is not taken for a return.
#[test]
fn an_indirect_jump_out_of_the_image_is_not_a_return() {
    let v = verdicts("kuna-gottailcall");
    assert!(of(&v, &["notfn"]).iter().all(|l| l.contains("indirect jump") && l.contains("out of the image")), "{v:?}");
}

/// `localize` names the rule application after which `csc` differs with `narrowext`
/// off: the `propagatecopy` at 0x10036 that carries the unextended byte on.
#[test]
fn localize_names_the_copy_rule() {
    use kuna_semcheck::localize::{localize, Finding, Source};
    let specs = repo().join("specs").to_string_lossy().into_owned();
    let path = repo().join("tests/stages/kuna-narrowext.xml").to_string_lossy().into_owned();
    let found = localize(&Source::Datatest(&path), &[specs], "csc", None, &Options::default()).unwrap();
    let text = found.render();
    let Finding::Rules { culprits, .. } = found.finding else { panic!("{text}") };
    let latest = culprits.last().unwrap();
    assert_eq!((latest.rule.as_str(), latest.addr), ("propagatecopy", Some(0x10036)), "{text}");
}
