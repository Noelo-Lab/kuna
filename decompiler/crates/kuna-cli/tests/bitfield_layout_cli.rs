//! A struct with bitfields loaded with `--types` takes the layout the image's
//! compiler gives it: an arm64 Mach-O follows Apple's rule (an unnamed
//! bitfield does not align its struct), an AArch64 ELF follows AAPCS (it
//! does), and an armv7 Mach-O (the old APCS) keeps Ghidra's layout.
//!
//! The objects in `fixtures/bitfield_layout` are built from the `.c` files
//! there: `clang -target arm64-apple-macos11 -O2 -c apple.c`, `clang -target
//! aarch64-linux-gnu -O2 -c apple.c` and `clang -target armv7-apple-ios9 -O2 -c
//! apcs.c` (clang 14).
use crate::common;

fn fixture(name: &str) -> String {
    common::repo_root()
        .join("decompiler/crates/kuna-cli/tests/fixtures/bitfield_layout")
        .join(name)
        .to_str()
        .unwrap()
        .to_owned()
}

fn decompile_all(object: &str, header: &str, extra: &[&str]) -> String {
    let (image, types) = (fixture(object), fixture(header));
    let mut args = vec!["decompile-all", image.as_str(), "--types", types.as_str()];
    args.extend(extra);
    let (out, stderr, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stderr.contains("rejected"), "{stderr}");
    out
}

/// `struct U { char a; int : 3; char u; }` is 3 bytes aligned to 1 on Apple's
/// arm64 (`after` at 4 in `struct WU`) and 4 bytes aligned to 4 under AAPCS
/// (`after` at 8). Each getter reads the member it names either way.
#[test]
fn an_unnamed_bitfield_aligns_its_struct_only_where_the_compiler_says() {
    for object in ["apple_arm64_macos.o", "apple_aarch64_linux.o"] {
        let c = decompile_all(object, "apple.h", &[]);
        assert_eq!(c.matches("return p->after;").count(), 2, "{object}:\n{c}");
        assert!(c.contains("return (p->s).u;"), "{object}:\n{c}");
        assert!(!c.contains("field_0x"), "{object}:\n{c}");
    }
}

/// APCS does not align a bitfield by its type: `struct S { char a : 7; char b
/// : 2; char c; }` has `b` at bit 7, where AAPCS starts it at bit 8.
#[test]
fn an_apcs_image_keeps_the_layout_that_ignores_the_bitfield_type() {
    let c = decompile_all("apcs_armv7_ios.o", "apcs.h", &["--isa", "thumb"]);
    assert_eq!(c.matches("return p->b;").count(), 2, "{c}");
}

#[test]
fn a_member_after_two_bitfields_stays_after_them_in_the_definition() {
    let c = decompile_all("apcs_armv7_ios.o", "apcs.h", &["--isa", "thumb", "--option", "structdefs", "on"]);
    let body = c.split_once("struct S {").unwrap().1.split_once('}').unwrap().0;
    let a = body.find(" a : 7;").unwrap();
    let b = body.find(" b : 2;").unwrap();
    let tail = body.find(" c;").unwrap();
    assert!(a < b && b < tail, "{c}");
}
