//! A `name`/`type` directive is checked against the C its replay printed
//! (`assertions::check_printed`): a directive whose local the output does not
//! declare under its name, or with its type, is reported, never `applied`.
//!
//! Fixture: `kuna-analysis/tests/fixtures/stablenames_x86_64`'s `mix`. The
//! check is run against the C of the pass the directives were applied to,
//! which still prints the old names and types, so those expectations are unmet.

use std::path::PathBuf;

use kuna_console::assertions;
use kuna_console::decompile_step::{decompile_one, DecompileSeed};
use kuna_console::engine::{bootstrap_from_object, EntrySelector};
use kuna_console::grammar::{parse_type, DataOrg};
use kuna_console::ifacedecomp::{execute, register_decomp_commands, IfaceDecompData, DECOMPILE_MODULE};
use kuna_console::ifaceterm::ConsoleCommands;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn refusals(
    prog: &kuna_console::engine::ConsoleProgram,
    fd: &kuna_decomp::funcdata::Funcdata,
    code: &str,
    expected: &[assertions::Expected],
) -> Vec<(usize, String)> {
    assertions::check_printed(prog.arch(), fd, code, expected)
        .into_iter()
        .filter_map(|(i, shown)| match shown {
            assertions::Shown::Refused(reason) => Some((i, reason)),
            assertions::Shown::AppliedAs(_) => None,
        })
        .collect()
}

#[test]
fn a_directive_the_output_does_not_show_is_reported() {
    let root = repo_root();
    let spec_roots = vec![root.join("specs").to_str().unwrap().to_string()];
    let bin = root.join("decompiler/crates/kuna-analysis/tests/fixtures/stablenames_x86_64");
    let mut prog = bootstrap_from_object(bin.to_str().unwrap(), "", &spec_roots)
        .unwrap_or_else(|e| panic!("bootstrap stablenames_x86_64: {}", e.explain()));
    prog.commit_pending_analysis().expect("analysis commit");
    let entry = prog.resolve_entry(&EntrySelector::Name("mix".into())).expect("the fixture has a `mix`");
    let mut fd = decompile_one(
        prog.arch_mut(),
        &entry.name,
        entry.addr.clone(),
        entry.size as i32,
        &DecompileSeed::plain(&[], &[]),
        &[],
    )
    .result
    .expect("mix decompiles");
    let (addr_size, word_size) = prog.arch().data_org();
    let (float8, _) = parse_type("double", prog.arch().types(), DataOrg { addr_size, word_size }).expect("parses");

    let renamed = kuna_console::kuna_hightarget::apply_local(&mut fd, "v5", "hash", None, 8, None)
        .expect("applies")
        .expect("binds a Symbol");
    let retyped = kuna_console::kuna_hightarget::apply_local(&mut fd, "v7", "", Some(float8.clone()), 8, None)
        .expect("applies")
        .expect("binds a Symbol");
    let expected = assertions::expected_locals(&fd, &[(0, renamed, None), (1, retyped, Some(float8))]);
    let code = kuna_decomp::decompile_drive::print_c(prog.arch_mut(), &fd);
    let unapplied = refusals(&prog, &fd, &code, &expected);
    assert_eq!(unapplied.len(), 2, "{unapplied:?}");
    assert!(unapplied.contains(&(0, "nothing is declared as `hash` after it".into())), "{unapplied:?}");
    assert!(unapplied.iter().any(|(i, reason)| *i == 1 && reason.starts_with("`v7` is declared as")), "{unapplied:?}");

    let untouched = kuna_console::kuna_hightarget::apply_local(&mut fd, "v2", "v2", None, 8, None)
        .expect("applies")
        .expect("binds a Symbol");
    let expected = assertions::expected_locals(&fd, &[(2, untouched, None)]);
    assert!(refusals(&prog, &fd, &code, &expected).is_empty());
}

/// An undone edit takes the warnings of the decompile it reshaped with it.
///
/// Fixture: `resizeindex_x86_64`'s `low`, whose `v1` no longer exists once it is one byte wide. The
/// warning is stated here, in the place of one only the refused decompile would give.
#[test]
fn an_undone_edit_leaves_no_warning_behind() {
    let root = repo_root();
    let spec_roots = vec![root.join("specs").to_str().unwrap().to_string()];
    let bin = root.join("decompiler/crates/kuna-analysis/tests/fixtures/resizeindex_x86_64");
    let mut prog = bootstrap_from_object(bin.to_str().unwrap(), "", &spec_roots)
        .unwrap_or_else(|e| panic!("bootstrap resizeindex_x86_64: {}", e.explain()));
    prog.commit_pending_analysis().expect("analysis commit");
    let commands = ["load function low", "decompile", "print C", "retype v1 unsigned char", "decompile", "print C"];
    let mut status = ConsoleCommands::into_status(commands.iter().map(|c| c.to_string()).collect());
    register_decomp_commands(&mut status);
    let data = status.get_data_mut(DECOMPILE_MODULE).unwrap();
    data.as_any_mut().downcast_mut::<IfaceDecompData>().unwrap().conf = Some(prog);
    for _ in 0..4 {
        execute(&mut status);
    }
    let plain = status.optr.clone();
    let data = status.get_data_mut(DECOMPILE_MODULE).unwrap();
    let dcp = data.as_any_mut().downcast_mut::<IfaceDecompData>().unwrap();
    let entry = dcp.fd.as_ref().expect("low is decompiled").get_address().clone();
    dcp.conf.as_mut().unwrap().arch_mut().commentdb.add_comment_no_duplicate(
        kuna_decomp::architecture::comment_type::warningheader,
        &entry,
        &entry,
        "WARNING: left by the refused decompile",
    );
    for _ in 0..2 {
        execute(&mut status);
    }
    let undone = &status.optr[plain.len()..];
    let body = |text: &str| text.split_once("int4 low(").map(|(_, rest)| rest.split_once("\n}").unwrap().0.to_string());
    assert!(body(&plain).is_some_and(|body| body.contains("int4 v1;")), "{plain}");
    assert_eq!(body(&plain), body(undone), "{undone}");
    assert!(undone.contains("Rejected retype v1 unsigned char"), "{undone}");
    assert!(!undone.contains("left by the refused decompile"), "{undone}");
}
