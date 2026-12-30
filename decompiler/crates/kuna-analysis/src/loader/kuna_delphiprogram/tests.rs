//! Unit tests for the recognition of a Delphi program.

use super::*;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

fn is_delphi(bytes: &[u8]) -> bool {
    is_delphi_program(&object::File::parse(bytes).expect("parse the sample"))
}

/// A Delphi program needs both its linker's section and `TObject`, as a C++Builder
/// program that links Delphi's library has the class alone.
#[test]
fn a_delphi_program_has_its_linkers_section_and_tobject() {
    let delphi = fixture("delphi_register_pe_i386.exe");
    assert!(is_delphi(&delphi));
    assert!(!is_delphi(&fixture("crtnames_pe_i386.exe")));
    for text in [&b".itext"[..], b"TObject"] {
        let mut changed = delphi.clone();
        let at = changed.windows(text.len()).position(|b| b == text).expect("the text is there");
        changed[at + 1] = b'X';
        assert!(!is_delphi(&changed));
    }
}

/// A PE32+ header that claims i386 can put its code at the top of the 64-bit address
/// space, where a class header's end overflows. It is refused, and nothing panics.
#[test]
fn a_64_bit_header_that_claims_i386_is_refused() {
    let mut image = vec![0; 0x300];
    let mut put = |at: usize, bytes: &[u8]| image[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"MZ");
    put(0x3c, &0x40u32.to_le_bytes());
    put(0x40, b"PE\0\0");
    put(0x44, &0x14cu16.to_le_bytes()); // i386
    put(0x46, &1u16.to_le_bytes()); // one section
    put(0x54, &240u16.to_le_bytes()); // the optional header's size
    put(0x58, &0x20bu16.to_le_bytes()); // PE32+
    put(0x70, &(0u64.wrapping_sub(0x1100)).to_le_bytes()); // the image base
    put(0x148, b".itext");
    for (at, word) in [(0x150, 0x100u32), (0x154, 0x1000), (0x158, 0x100), (0x15c, 0x200)] {
        put(at, &word.to_le_bytes()); // the section's sizes and places
    }
    put(0x16c, &0x6000_0020u32.to_le_bytes()); // executable code
    let file = object::File::parse(image.as_slice()).expect("parse the image");
    assert_eq!(file.sections().next().unwrap().address(), 0u64.wrapping_sub(0x100));
    assert!(!is_delphi_program(&file));
}
