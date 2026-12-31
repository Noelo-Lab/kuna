//! A hook the library's user may replace takes the register its caller forwards, where a declared
//! function it is known to hold takes that register: `do_free(p)` with `p` still in the register it
//! arrived in, as a tail jump and as a call. The same shape gives no argument where nothing declares
//! the known function, whatever its body reads (`passthrough_setterhook.c`).
use std::collections::BTreeMap;

use crate::common;

/// Parks what each decompile finds of its function's prototype.
const LOCK: [&str; 3] = ["--option", "protoorder", "lock"];

/// Asserts that `kuna decompile-all` with `options` prints each call of `cases` in the function
/// named beside it.
fn assert_calls(fixture: &str, options: &[&str], cases: &[(&str, &str)]) {
    let image = common::fixture(fixture);
    let mut args = vec!["decompile-all", &image, "--json"];
    args.extend(options);
    let (json, stderr, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "{fixture} {options:?}: {stderr}");
    let run: serde_json::Value = serde_json::from_str(&json).expect("the run's JSON");
    let functions = run["functions"].as_array().expect("the functions");
    let bodies: BTreeMap<&str, &str> = functions
        .iter()
        .filter_map(|f| Some((f["name"].as_str()?, f["code"].as_str()?)))
        .collect();
    for (function, call) in cases {
        let body = bodies
            .get(function)
            .unwrap_or_else(|| panic!("{fixture}: no {function}"));
        assert!(
            body.contains(call),
            "{fixture} {options:?} {function} has no {call}: {body}"
        );
    }
}

#[test]
fn a_hook_a_setter_may_replace_takes_the_forwarded_argument() {
    for arch in ["x86_64", "aarch64"] {
        assert_calls(
            &format!("passthrough_setterhook_{arch}.so"),
            &[],
            &[
                ("drop", "(*do_free)(a0);"),
                ("drop_then", "(*do_free)(a0);"),
                ("report_if", "(*do_report)(a0);"),
                ("fire_noargs", "(*do_plain)(a0);"),
                ("fixed_drop", "(*do_fixed)(a0);"),
                ("log_if", "(*do_log)();"),
                ("tick_if", "(*do_tick)();"),
                ("note_if", "(*do_note)();"),
            ],
        );
    }
}

/// A function whose one use of its argument is to hand it to a hook takes it, so its callers pass
/// it, by name and through a pointer that nothing replaces (`passthrough_hookwrapper.c`).
#[test]
fn the_callers_of_a_function_that_forwards_to_a_hook_pass_its_argument() {
    let cases = [("call", "relay(a0);"), ("call_fixed", "(*fixed)(a0);")];
    assert_calls("passthrough_hookwrapper_x86_64.so", &[], &cases);
}

/// `inner` starts as `free`, and `note`, which nothing declares, is stored in it. `protoorder lock`
/// parks what the decompile of `note` found, which must not decide the hook
/// (`passthrough_unknownwriter.c`). The same holds for a hook that starts as an import nothing
/// declares, `lib_put`, and in which `perror` is stored (`passthrough_importowner.c`).
#[test]
fn a_prototype_a_decompile_found_does_not_decide_a_replaceable_hook() {
    for arch in ["x86_64", "aarch64"] {
        let fixture = format!("passthrough_unknownwriter_{arch}.so");
        assert_calls(&fixture, &LOCK, &[("use_inner", "(*inner)(a0);")]);
    }
    assert_calls(
        "passthrough_importowner_x86_64.so",
        &LOCK,
        &[("put", "(*do_put)(a0);")],
    );
}

/// A declaration that places its parameter itself is not read, so the hook that may hold the
/// function keeps no argument, not the one `free` alone gives it.
#[test]
fn a_known_function_whose_declaration_is_not_read_refuses_the_hook() {
    let stated = ["--assert", "param note::0 RSI void *p"];
    assert_calls(
        "passthrough_unknownwriter_x86_64.so",
        &stated,
        &[("use_inner", "(*inner)();")],
    );
}

/// Only the version of an import ties it to the C library, whose signatures are built in. The `free`
/// of `passthrough_importowner.c` has none, where `perror` has one.
#[test]
fn the_import_of_another_library_takes_no_built_in_signature() {
    let cases = [("drop", "(*do_free)();"), ("report", "(*do_report)(a0);")];
    assert_calls("passthrough_importowner_x86_64.so", &[], &cases);
}
