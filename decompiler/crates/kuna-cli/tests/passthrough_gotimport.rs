//! A hook its installer fills with an imported function, loading the import's
//! address from its GOT slot as a `-fPIE` build does, takes the register its
//! caller forwards: `runtime_hook = free` in `init_hooks`, then
//! `runtime_hook(p)` in `use_hook`.
use crate::common;

/// `use_hook`'s printed C from `kuna decompile-all` with `options`.
fn use_hook(options: &[&str]) -> String {
    let fixture = common::fixture("passthrough_gotimport_x86_64");
    let mut args = vec!["decompile-all"];
    args.extend_from_slice(options);
    args.push(&fixture);
    let (text, stderr, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "{text}\n{stderr}");
    let body = text
        .split("// Function: use_hook @")
        .nth(1)
        .unwrap_or_else(|| panic!("{text}"));
    body.split("// Function:").next().unwrap_or(body).to_owned()
}

#[test]
fn a_hook_filled_from_an_imports_got_slot_takes_the_forwarded_argument() {
    let on = use_hook(&[]);
    let off = use_hook(&["--option", "passthrough", "off"]);
    assert!(off.contains("(*runtime_hook)();"), "{off}");
    assert!(!on.contains("(*runtime_hook)();"), "{on}");
    assert!(on.contains("(*runtime_hook)(a0);"), "{on}");
}
