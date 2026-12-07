//! A call to an undeclared ELF import passes the arguments its caller loads,
//! tests and hands it (`importtestedarg`), and in the default callee-first
//! `decompile-all` the `double` it returns reaches a caller that moves `xmm0`
//! whole (`movapd %xmm0,%xmm1`), as in a single-function decompile. The
//! fixture's controls keep their empty lists. The stage test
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
fn an_undeclared_import_takes_the_values_its_caller_tests() {
    let on = decompile_all(&[]);
    assert_eq!(on.matches("return 0.0 < elapsed(v1,v2);").count(), 2, "{on}");
    assert!(on.contains("return (double)v1 + elapsed(v2,v3);"), "{on}");
    assert!(on.contains("ext1(((long *)a0)[1]); // tail-call"), "{on}");
    assert!(!on.contains("elapsed()"), "{on}");
    assert_eq!(on.matches("ext0();").count(), 4, "{on}");
    // Each stub's own header is the one other mention.
    assert_eq!(on.matches("ext0(").count(), 5, "{on}");
    assert_eq!(on.matches("ext2(").count(), on.matches("ext2();").count() + 1, "{on}");
    assert!(on.contains("return ext1(); // tail-call"), "{on}");

    let off = decompile_all(&["--option", "importtestedarg", "off"]);
    assert_eq!(off.matches("elapsed();").count(), 3, "{off}");
    assert!(off.contains("return (double)v1 + elapsed();"), "the result stays connected:\n{off}");
    assert!(off.contains("    ext1(); // tail-call"), "{off}");
}
