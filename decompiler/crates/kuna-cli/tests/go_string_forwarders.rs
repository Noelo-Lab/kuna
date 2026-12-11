//! (`gostringargs`) Joining a Go string's two words changes no call's
//! arguments and no pointer evidence. Registers moved into the string's pieces
//! are that call's argument, not a variadic tail, so a forwarder still passes
//! them on. The data word is a pointer the string's declaration proves, so a
//! callee every caller hands it to takes a pointer parameter. A word of a
//! function's own string reaches a call as the incoming register it is, so a
//! callee that reads only the data word is not handed the length too.
use crate::common;

fn whole_binary(language: &str, grouped: bool) -> String {
    let binary = common::repo_root().join("tests/fixtures/go-dwarf-signatures/compressed");
    let (stdout, stderr, code) = common::run_kuna(&[
        "decompile-all",
        binary.to_str().unwrap(),
        "--language",
        language,
        "--option",
        "gostringargs",
        if grouped { "on" } else { "off" },
    ]);
    assert_eq!(code, 0, "{stderr}");
    stdout
}

#[test]
fn string_words_keep_forwarded_arguments_and_proven_pointers() {
    for (language, forward, keep) in [
        ("go", "return handOn(a0,a1,a2,a3)", "func keepPointer(a0 unsafe.Pointer, a1 *uint64)"),
        ("c", "return main.handOn(a0,a1,a2,a3);", "void main.keepPointer(void *a0,unsigned long *a1)"),
    ] {
        for grouped in [false, true] {
            let out = whole_binary(language, grouped);
            assert!(out.contains(forward) && out.contains(keep), "{language} grouped={grouped}\n{out}");
        }
    }
    assert!(whole_binary("go", false).contains("return keepFirst(s_data)"));
    assert!(whole_binary("c", true).contains("return main.keepFirst(s.str);"));
    let grouped = whole_binary("go", true);
    assert!(grouped.contains("stringBits(*(*string)(unsafe.Pointer(&struct { data *byte; len int64 }{a2,a3})))"), "{grouped}");
    assert!(grouped.contains("stringLen(*(*string)(unsafe.Pointer(&struct { data *byte; len int64 }{a0,a1})))"), "{grouped}");
    assert!(grouped.contains("return keepFirst(unsafe.StringData(s))"), "{grouped}");
}
