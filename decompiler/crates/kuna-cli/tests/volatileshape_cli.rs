//! `option volatileshape`: the structuring passes read a Cortex-M firmware's
//! device-register accesses as the reads and assignments they print as.

use crate::common;

/// The C of `name` in a whole-binary run of the fixture (`decompile-all`, so a
/// callee's return value is known from its callers).  `reliable`: the small
/// file's `aggressive` preset turns on `rettriangle`, which keeps every
/// one-block `if` merged in front of a shared return anyway.
fn function(args: &[&str], name: &str) -> String {
    let bin = common::fixture("volatileshape_thumbv7m.elf");
    let mut all = vec!["decompile-all", bin.as_str(), "--mode", "reliable"];
    all.extend_from_slice(args);
    let (out, err, code) = common::run_kuna(&all);
    assert_eq!(code, 0, "{all:?}: {err}");
    let head = format!("// Function: {name} @");
    let start = out.find(&head).unwrap_or_else(|| panic!("no {name}: {out}"));
    let rest = &out[start..];
    rest[..rest.find("\n}\n").map_or(rest.len(), |e| e + 3)].to_owned()
}

#[test]
fn a_register_write_in_an_arm_keeps_the_merged_return() {
    let on = function(&[], "sub_8000040");
    assert!(on.contains("  if (v1 == 9) {\n"), "one guarded block: {on}");
    assert_eq!(on.matches("return v1;").count(), 1, "one return: {on}");
    let off = function(&["--option", "volatileshape", "off"], "sub_8000040");
    assert!(off.contains("  if (v1 != 9)\n    return v1;\n"), "off returns early: {off}");
    for c in [&on, &off] {
        let lines: Vec<&str> = c.lines().map(str::trim).collect();
        let first = ["dat_40023c10 = dat_40023c10 & 0xfffffcff;", "dat_40023c10 = dat_40023c10 | 0x200;", "*a0 = a1;"];
        assert_eq!(lines.windows(3).filter(|w| *w == first).count(), 1, "both writes, once, in order: {c}");
        assert_eq!(c.matches("dat_40023c10 = dat_40023c10 & 0xfffffffe;").count(), 1, "{c}");
    }
}

#[test]
fn register_writes_after_a_guard_keep_the_guard_clause() {
    let on = function(&[], "sub_8000078");
    assert!(on.contains("  if (!v2)\n    return;\n"), "guard clause: {on}");
    let off = function(&["--option", "volatileshape", "off"], "sub_8000078");
    assert!(off.contains("  if (v2) {\n"), "off wraps the writes: {off}");
    for c in [&on, &off] {
        assert_eq!(c.matches("dat_40013c00 = v2 | v1;").count(), 1, "{c}");
        assert_eq!(c.matches("dat_40013c00 = v1 & ~v2;").count(), 1, "{c}");
    }
}
