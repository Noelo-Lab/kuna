use crate::common;

fn listing(fixture: &str) -> String {
    let specs = common::repo_root().join("specs");
    let (stdout, stderr, code) = common::run_kuna(&[
        "decompile-all",
        &common::fixture(fixture),
        "--sleighpath",
        specs.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    stdout
}

fn assert_prints(listing: &str, wanted: &[&str]) {
    for want in wanted {
        assert!(listing.contains(want), "missing `{want}`:\n{listing}");
    }
}

#[test]
fn an_argument_is_returned_when_the_first_caller_only_passes_the_result_on() {
    assert_prints(
        &listing("keptarg_aarch64_clang_O1"),
        &[
            "unsigned long keep_or_call(unsigned long a0,unsigned long a1)",
            "return keep_or_call(a0,a1 + 1) * 3 ^ a1;",
            "long * store_or_call(long *a0,long a1)",
            "void store_only(long *a0,long a1)",
            "return *a0 ^ a1;",
        ],
    );
}

#[test]
fn a_result_no_caller_computes_with_proves_no_return() {
    assert_prints(
        &listing("keptarg_aarch64_clang_O1"),
        &["void keep_or_mix(long a0,unsigned long a1)"],
    );
}

#[test]
fn an_argument_arm_copies_onto_itself_is_returned() {
    assert_prints(
        &listing("keptarg_arm_clang_O1"),
        &[
            "unsigned int keep_or_call(unsigned int a0,unsigned int a1)",
            "return keep_or_call(a0,a1 + 1) * 3 ^ a1;",
            "int * store_or_call(int *a0,int a1)",
            "void store_only(int *a0,int a1)",
        ],
    );
}
