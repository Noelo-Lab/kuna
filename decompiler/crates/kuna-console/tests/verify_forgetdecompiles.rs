//! A loaded program keeps what each decompile learns for the decompiles after
//! it, so one function decided twice in one process can be answered two ways.
//! `Architecture::kuna_forget_decompiles`, with `shard::forget_minted` for the
//! synthesized structures, puts the program back to the load, so the next
//! decompile decides its function as the first one after the load would.
//! `ledger::hide_minted` keeps the structures minted so far defined but out of
//! the next decompile's sight.
//!
//! Fixture: `request_order_x86_64`. `forward` tail-calls `take`, so deciding it
//! states `take`'s prototype, whose argument is a structure `take` reads;
//! `twice` passes its own argument to `take` untouched and goes on. Each
//! function is decided in a batch of its own with its tail callees stated
//! first, as `kuna decompile-all` decides one function.
//!
//! * Decided first, `twice` takes an integer: only its own body types it.
//! * Decided after `forward`, it takes `take`'s structure.
//! * After the forget, it states what it stated first.
//! * A function a VM protects (`devirt_interp_x86_64`) prints its recovered body
//!   each time it is asked for, whichever options and requests came between, and
//!   its interpreter with deobfuscation off. After the forget its instructions
//!   are read from the image again.
//! * `forward` decided again with its first structure hidden mints another one
//!   of the same layout, and the first stays defined.

use std::path::PathBuf;

use kuna_console::engine::{bootstrap_from_object, ConsoleProgram};
use kuna_console::project::decompile_export_targets;
use kuna_decomp::kuna_structsynth::{ledger, shard};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn bootstrap() -> ConsoleProgram {
    load("request_order_x86_64")
}

fn load(fixture: &str) -> ConsoleProgram {
    let bin = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(fixture);
    let specs = vec![repo_root().join("specs").to_str().unwrap().to_string()];
    let mut prog = bootstrap_from_object(bin.to_str().unwrap(), "", &specs)
        .expect("bootstrap fixture with built processor specs");
    prog.commit_pending_analysis().expect("analysis commit succeeds");
    prog
}

/// The prototype `name` states, decided in a batch of its own with its tail
/// callees stated first.
fn prototype(prog: &mut ConsoleProgram, name: &str) -> String {
    let entry = prog
        .function_entries_executable()
        .into_iter()
        .find(|entry| entry.name == name)
        .unwrap_or_else(|| panic!("no function {name}"));
    prog.arch_mut().kuna_tail_callee_batch = true;
    let results = decompile_export_targets(prog, vec![entry]);
    prog.arch_mut().kuna_tail_callee_batch = false;
    let result = results.into_iter().next().unwrap_or_else(|| panic!("no result for {name}"));
    result.proto.unwrap_or_else(|| panic!("no prototype for {name}: {:?}", result.error))
}

/// The `struct_N` names a prototype states.
fn structures(prototype: &str) -> Vec<&str> {
    prototype
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| word.strip_prefix("struct_").is_some_and(|n| n.parse::<u32>().is_ok()))
        .collect()
}

#[test]
fn a_forgotten_history_answers_as_the_first_decompile() {
    let mut prog = bootstrap();
    let before = prog.arch().kuna_before_decompiles();
    let at_load = shard::AtLoad::of(prog.arch().types_impl());

    let first = prototype(&mut prog, "twice");
    assert_eq!(structures(&first), Vec::<&str>::new(), "decided first, only its own body types the argument: {first}");
    let forward = prototype(&mut prog, "forward");
    assert_eq!(structures(&forward).len(), 1, "forward passes take's structure: {forward}");
    let learned = prototype(&mut prog, "twice");
    assert_eq!(structures(&learned), structures(&forward), "after forward, twice takes take's structure: {learned}");

    prog.arch_mut().kuna_forget_decompiles(&before);
    shard::forget_minted(prog.arch().types_impl(), at_load.held()).expect("forget the minted structures");
    assert_eq!(prototype(&mut prog, "twice"), first, "after the forget, twice states what it stated first");
}

#[test]
fn a_hidden_structure_types_no_later_decompile() {
    let mut prog = bootstrap();
    let before = prog.arch().kuna_before_decompiles();
    let at_load = shard::AtLoad::of(prog.arch().types_impl());

    let forward = prototype(&mut prog, "forward");
    let named = structures(&forward);
    let [minted] = named.as_slice() else { panic!("forward names one structure: {forward}") };
    let minted = (*minted).to_string();

    prog.arch_mut().kuna_forget_decompiles(&before);
    let hidden = ledger::hide_minted(prog.arch().types(), at_load.held());
    let again = prototype(&mut prog, "forward");
    drop(hidden);
    let named = structures(&again);
    let [other] = named.as_slice() else { panic!("forward names one structure: {again}") };
    assert_ne!(*other, minted, "a hidden structure answers no lookup, so forward mints its own: {again}");
    assert_eq!(again.replace(*other, &minted), forward, "the same prototype, under the next free name");
    assert!(
        prog.arch().types().find_by_name(&minted).ok().flatten().is_some(),
        "the hidden structure stays defined"
    );
}

#[test]
fn a_recovered_body_is_answered_the_same_after_other_requests() {
    let mut prog = load("devirt_interp_x86_64");
    let entry = prog
        .function_entries_executable()
        .into_iter()
        .find(|entry| entry.name == "sw_writable")
        .expect("the protected function");
    let vma = entry.addr.get_offset();
    let before = prog.arch().kuna_before_decompiles();
    let code = |prog: &mut ConsoleProgram| {
        let result = decompile_export_targets(prog, vec![entry.clone()]).pop().expect("one result");
        result.code.unwrap_or_else(|| panic!("no code: {:?}", result.error))
    };
    let flow: Vec<_> = (0..16).map(|at| prog.insn_flow(vma + at)).collect();

    let recovered = code(&mut prog);
    assert!(recovered.contains("devirtualize: VM-protected function recovered"), "{recovered}");
    assert_eq!(code(&mut prog), recovered, "asked again");
    prog.arch_mut().set_kuna_option("deobfuscate", "off").expect("off");
    let interpreter = code(&mut prog);
    assert!(interpreter.contains("switch") && !interpreter.contains("devirtualize:"), "{interpreter}");
    prog.arch_mut().set_kuna_option("deobfuscate", "auto").expect("auto");
    assert_eq!(code(&mut prog), recovered, "asked again after off");

    prog.arch_mut().kuna_forget_decompiles(&before);
    assert_eq!((0..16).map(|at| prog.insn_flow(vma + at)).collect::<Vec<_>>(), flow, "the image's instructions");
    assert_eq!(code(&mut prog), recovered, "asked again after the forget");
    prog.arch_mut().set_kuna_option("deobfuscate", "off").expect("off");
    prog.arch_mut().kuna_forget_decompiles(&before);
    assert_eq!(code(&mut prog), interpreter, "off after the forget");
}
