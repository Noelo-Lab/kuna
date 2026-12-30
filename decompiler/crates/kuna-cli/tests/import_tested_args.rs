//! In the default callee-first `decompile-all`, the `double` an undeclared ELF
//! import returns reaches a caller that moves `xmm0` whole (`movapd
//! %xmm0,%xmm1`, `movq %xmm0,%rax`), as in a single-function decompile, and a
//! caller that keeps the double's bits as an integer leaves the PLT stub
//! returning `double`. With `--option importtestedarg on`, a call to such an
//! import also passes the arguments its caller loads, tests and hands it, and
//! the fixture's controls keep their empty lists. The stage test
//! `tests/stages/kuna-importtestedarg.xml` covers the single-function side.
use crate::common;

fn decompile_all(extra: &[&str]) -> String {
    let fixture = common::fixture("importtestedarg_x64.so");
    let mut args = vec!["decompile-all", fixture.as_str()];
    args.extend_from_slice(extra);
    let (code, err, rc) = common::run_kuna(&args);
    assert_eq!(rc, 0, "{extra:?}: {err}");
    code
}

#[test]
fn an_import_result_read_whole_is_connected_and_keeps_its_type() {
    let out = decompile_all(&[]);
    assert!(out.contains("return (double)v1 + elapsed();"), "the result stays connected:\n{out}");
    assert!(out.contains("double dval(KUNA_ANY_ARGS)"), "{out}");
    assert!(!out.contains("void dval("), "{out}");
    let pun = "((union { double from; unsigned long long to; }){ .from = dval() }).to;";
    assert_eq!(out.matches(pun).count(), 2, "{out}");
    assert!(!out.contains("    dval();"), "{out}");
}

#[test]
fn importtestedarg_passes_the_values_a_caller_tests() {
    let off = decompile_all(&[]);
    assert_eq!(off.matches("elapsed()").count(), 3, "off by default:\n{off}");
    assert!(off.contains("    ext1(); // tail-call"), "{off}");

    let on = decompile_all(&["--option", "importtestedarg", "on"]);
    // newer and zeroed return `... && (0.0 < elapsed(v1,v2))` (boolbranch tree).
    assert_eq!(on.matches("(0.0 < elapsed(v1,v2)));").count(), 2, "{on}");
    assert!(on.contains("return (double)v1 + elapsed(v2,v3);"), "{on}");
    assert!(on.contains("ext1(((long *)a0)[1]); // tail-call"), "{on}");
    assert!(!on.contains("elapsed()"), "{on}");
    assert_eq!(on.matches("ext0();").count(), 4, "{on}");
    // Each stub's own header is the one other mention.
    assert_eq!(on.matches("ext0(").count(), 5, "{on}");
    assert_eq!(on.matches("ext2(").count(), on.matches("ext2();").count() + 1, "{on}");
    assert!(on.contains("return ext1(); // tail-call"), "{on}");
}
