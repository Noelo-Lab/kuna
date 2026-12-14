//! (kuna, issue #1971) `--rva OFFSET` selects the function at the image base
//! plus OFFSET, and an address that is mapped only with the base added is
//! refused with the address it meant.

use crate::common;

/// A PE32+ whose optional header says `ImageBase 0x140000000`.
const PE: &str = "pe_addrtaken_x86_64.exe";

fn ok(args: &[&str]) -> String {
    let (stdout, stderr, code) = common::run_kuna(args);
    assert_eq!(code, 0, "{args:?}: {stderr}");
    stdout
}

#[test]
fn decompile_takes_an_rva_in_place_of_the_function() {
    let pe = common::fixture(PE);
    let by_vma = ok(&["decompile", &pe, "0x140001010"]);
    assert!(by_vma.contains("sub_140001010"), "{by_vma}");
    assert_eq!(ok(&["decompile", &pe, "--rva", "0x1010"]), by_vma);
    assert_eq!(ok(&["decompile", &pe, "--rva", "1010"]), by_vma);
    assert_eq!(
        ok(&["decompile", &pe, "--rva", "0x1010", "--json"]),
        ok(&["decompile", &pe, "0x140001010", "--json"])
    );

    // Off PE the base is the lowest address a segment of the file maps:
    // `__TEXT` on Mach-O, the first PT_LOAD on ELF.
    let macho = common::fixture("macho_ptrslots_offset_arm64");
    assert_eq!(ok(&["decompile", &macho, "--rva", "0x3c8"]), ok(&["decompile", &macho, "0x1000003c8"]));
    let elf = common::fixture("fauxware");
    assert_eq!(ok(&["decompile", &elf, "--rva", "0x71d"]), ok(&["decompile", &elf, "0x40071d"]));
}

#[test]
fn an_rva_passed_as_an_address_is_told_the_address_it_meant() {
    let pe = common::fixture(PE);
    let meant = "address 0x1010 is not mapped in this input; as an offset from the image base \
                 0x140000000 it is 0x140001010, which is mapped";
    let (_, stderr, code) = common::run_kuna(&["decompile", &pe, "0x1010"]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains(meant), "{stderr}");
    let (_, stderr, _) = common::run_kuna(&["decompile", &pe, "0x1010", "--json"]);
    assert!(stderr.contains(meant), "{stderr}");
    let (_, stderr, _) = common::run_kuna(&["decompile-all", &pe, "--addr", "0x1010", "--json"]);
    assert!(stderr.contains(meant), "{stderr}");

    let elf = common::fixture("fauxware");
    let (_, stderr, code) = common::run_kuna(&["decompile", &elf, "0x71d"]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("as an offset from the image base 0x400000 it is 0x40071d, which is mapped"), "{stderr}");

    // Unmapped either way: the plain refusal, with no base to suggest.
    let (_, stderr, code) = common::run_kuna(&["decompile", &pe, "0x999999999"]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("address 0x999999999 is not mapped in this input"), "{stderr}");
    assert!(!stderr.contains("image base"), "{stderr}");
}

#[test]
fn the_batch_surfaces_take_rva_lists_in_argv_order() {
    let pe = common::fixture(PE);
    let list = common::scratch_file("rva-list", "txt");
    std::fs::write(&list, "# from .pdata\n0x1010\n").unwrap();
    let file = format!("@{}", list.display());
    let by_vma = ok(&["decompile-all", &pe, "--json", "--addr", "0x140001030", "--addr", "0x140001010"]);
    assert_eq!(ok(&["decompile-all", &pe, "--json", "--rva", "0x1030", "--rva", &file]), by_vma);
    assert_eq!(ok(&["decompile-all", &pe, "--json", "--addr", "0x140001030", "--rva", "0x1010"]), by_vma);
    // A `--define-function` line selects its start, as in an `--addr` file.
    std::fs::write(&list, "0x1030-0x1040=first\n0x1010\n").unwrap();
    assert_eq!(ok(&["decompile-all", &pe, "--json", "--rva", &file]), by_vma);
}

#[test]
fn an_rva_needs_an_image_base_and_one_target() {
    let object = common::fixture("armfloatargs_calls_arm-O0.o");
    let (_, stderr, code) = common::run_kuna(&["decompile", &object, "--rva", "0x10"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("has no image base"), "{stderr}");
    let (_, stderr, code) = common::run_kuna(&["decompile-all", &object, "--rva", "0x10"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("has no image base"), "{stderr}");

    let pe = common::fixture(PE);
    let (_, stderr, code) = common::run_kuna(&["decompile", &pe, "main", "--rva", "0x1010"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("--rva selects the function"), "{stderr}");
    let (_, stderr, code) = common::run_kuna(&[
        "decompile", &pe, "--rva", "0x1010", "--raw-image", "--target", "x86:LE:64:default", "--base", "0x1000",
    ]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("a raw image declares none"), "{stderr}");
}
