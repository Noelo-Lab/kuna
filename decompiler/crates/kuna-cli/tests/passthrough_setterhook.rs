//! A hook the library's user may replace takes the register its caller forwards, where a declared
//! function it is known to hold takes that register: `do_free(p)` with `p` still in the register it
//! arrived in, as a tail jump and as a call. The same shape gives no argument where nothing declares
//! the known function, whatever its body reads (`passthrough_setterhook.c`).
use crate::common;

/// The printed C of `function` in a `kuna decompile-all` run's `text`.
fn body<'t>(text: &'t str, function: &str) -> &'t str {
    text.split(&format!("// Function: {function} @"))
        .nth(1)
        .and_then(|rest| rest.split("// Function:").next())
        .unwrap_or_else(|| panic!("no {function}: {text}"))
}

#[test]
fn a_hook_a_setter_may_replace_takes_the_forwarded_argument() {
    for arch in ["x86_64", "aarch64"] {
        let fixture = common::fixture(&format!("passthrough_setterhook_{arch}.so"));
        let (text, stderr, code) = common::run_kuna(&["decompile-all", &fixture]);
        assert_eq!(code, 0, "{arch}: {text}\n{stderr}");
        for (function, call) in [
            ("drop", "(*do_free)(a0);"),
            ("drop_then", "(*do_free)(a0);"),
            ("report_if", "(*do_report)(a0);"),
            ("fire_noargs", "(*do_plain)(a0);"),
            ("fixed_drop", "(*do_fixed)(a0);"),
            ("log_if", "(*do_log)();"),
            ("tick_if", "(*do_tick)();"),
            ("note_if", "(*do_note)();"),
        ] {
            let body = body(&text, function);
            assert!(
                body.contains(call),
                "{arch} {function} has no {call}: {body}"
            );
        }
    }
}

/// A function whose one use of its argument is to hand it to a hook takes it, so its callers pass
/// it, by name and through a pointer that nothing replaces (`passthrough_hookwrapper.c`).
#[test]
fn the_callers_of_a_function_that_forwards_to_a_hook_pass_its_argument() {
    let fixture = common::fixture("passthrough_hookwrapper_x86_64.so");
    let (text, stderr, code) = common::run_kuna(&["decompile-all", &fixture]);
    assert_eq!(code, 0, "{text}\n{stderr}");
    for (function, call) in [("call", "relay(a0);"), ("call_fixed", "(*fixed)(a0);")] {
        let body = body(&text, function);
        assert!(body.contains(call), "{function} has no {call}: {body}");
    }
}
