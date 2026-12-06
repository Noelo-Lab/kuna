//! The dynamic segment as the only source of import markup.
//!
//! `dynseg_plt_x86_64` (generator alongside it) is a section-table-free ELF64
//! PIE importing `puts` and `memcpy` through `.plt.sec`-shaped stubs — the
//! reduction of round-4 crackme `KataVM_L1`. Nothing in it is reachable by
//! section name, so any name these tests see came through `PT_DYNAMIC`.

use super::*;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{}", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

#[test]
fn names_both_got_slots_from_pt_dynamic() {
    let bytes = fixture("dynseg_plt_x86_64");
    let imports = dynamic_imports(&bytes).expect("PT_DYNAMIC present");
    assert_eq!(imports.pltgot, Some(0x300));
    assert_eq!(imports.got_to_name.get(&0x318).map(Vec::as_slice), Some(&b"puts"[..]));
    assert_eq!(imports.got_to_name.get(&0x320).map(Vec::as_slice), Some(&b"memcpy"[..]));
    assert_eq!(imports.got_to_name.len(), 2);
}

/// The section table is what `object` reads, and it is genuinely empty here —
/// so the fixture really does isolate the segment path.
#[test]
fn fixture_has_no_sections_for_object_to_read() {
    use object::read::Object;
    let bytes = fixture("dynseg_plt_x86_64");
    let file = object::File::parse(&*bytes).expect("parses");
    assert_eq!(file.sections().count(), 0);
    assert!(file.dynamic_relocations().map(|r| r.count()).unwrap_or(0) == 0);
}

/// Only the `PF_X` `PT_LOAD` is a stub window: the read-only segment holds the
/// relocation and symbol tables, and the read-write one is the GOT.
#[test]
fn exec_segments_are_the_executable_loads_only() {
    let bytes = fixture("dynseg_plt_x86_64");
    let segs = exec_segments(&bytes);
    assert_eq!(segs.len(), 1);
    assert_eq!(segs[0].0, 0x240);
    assert_eq!(&segs[0].1[..4], &[0xf3, 0x0f, 0x1e, 0xfa]); // endbr64
}

/// End to end: both stubs are named at their own entry addresses, and `main` —
/// a third 16-byte-aligned run of code immediately after them — is not. A reader
/// that guessed a PLT extent out of the executable segment would name it too.
#[test]
fn resolves_stub_names_without_naming_the_code_after_them() {
    let bytes = fixture("dynseg_plt_x86_64");
    let file = object::File::parse(&*bytes).expect("parses");
    let mut syms = super::super::elf_plt::resolve_plt_imports(&file, &bytes);
    syms.sort_by_key(|s| s.addr);
    let got: Vec<(u64, String)> =
        syms.iter().map(|s| (s.addr, String::from_utf8_lossy(&s.name).into_owned())).collect();
    assert_eq!(got, vec![(0x240, "puts".to_string()), (0x250, "memcpy".to_string())]);
}

/// A sectionless *static* image has no `PT_DYNAMIC` at all: no tags, no names,
/// and no panic on the way to saying so.
#[test]
fn sectionless_static_image_yields_nothing() {
    let bytes = fixture("noshdr_x86_64");
    assert!(dynamic_imports(&bytes).is_none());
    let file = object::File::parse(&*bytes).expect("parses");
    assert!(super::super::elf_plt::resolve_plt_imports(&file, &bytes).is_empty());
}

/// Truncation at every length must be answered, not crashed on. The dynamic
/// tables point at offsets the prefix no longer contains, which is exactly the
/// shape a hostile file uses.
#[test]
fn truncated_images_never_panic() {
    let bytes = fixture("dynseg_plt_x86_64");
    for n in 0..bytes.len() {
        let head = &bytes[..n];
        let _ = dynamic_imports(head);
        let _ = exec_segments(head);
    }
}

/// A `DT_PLTRELSZ` far larger than the file must not turn into an unbounded
/// walk, and the entries that *are* readable still resolve.
#[test]
fn oversized_relocation_table_size_is_bounded() {
    let mut bytes = fixture("dynseg_plt_x86_64");
    // DT_PLTRELSZ is the 6th tag (0-based 5) of the dynamic segment at 0x120.
    let at = 0x120 + 5 * 16;
    assert_eq!(u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()), 2);
    bytes[at + 8..at + 16].copy_from_slice(&u64::MAX.to_le_bytes());
    let imports = dynamic_imports(&bytes).expect("PT_DYNAMIC present");
    assert_eq!(imports.got_to_name.get(&0x318).map(Vec::as_slice), Some(&b"puts"[..]));
}

/// A non-ELF input is not this module's business and is refused up front.
#[test]
fn non_elf_is_refused() {
    assert!(dynamic_imports(b"MZ\x90\x00not an elf at all........").is_none());
    assert!(exec_segments(b"MZ\x90\x00not an elf at all........").is_empty());
}

const PLAIN: &[u8] = include_bytes!("../../../../../../tests/fixtures/elf-export-jumps/plain.so");
const MIXED: &[u8] = include_bytes!("../../../../../../tests/fixtures/elf-export-jumps/mixed-noshdr.so");

fn check_exported_jump(bytes: &[u8], release: u64, plt: Option<u64>) {
    let file = object::File::parse(bytes).unwrap();
    let stubs = super::super::elf_plt::resolve_plt_imports(&file, bytes);
    let actual: Vec<_> = stubs.iter().map(|s| (s.addr, s.name.as_slice())).collect();
    let expected: Vec<_> = plt.into_iter().map(|addr| (addr, b"free".as_slice())).collect();
    assert_eq!(actual, expected);
    let image = crate::loadimage_object::ObjectLoadImage::from_bytes("image.so", bytes).unwrap();
    assert!(image.func_symbols().contains(&(release, "release".into())));
    assert!(!image.func_symbols().iter().any(|(addr, _)| *addr == release + 0x28));
}

#[test]
fn exported_jumps_and_instruction_immediates_are_not_import_entries() {
    check_exported_jump(PLAIN, 0x1000, None);
    check_exported_jump(MIXED, 0x1110, Some(0x1100));
}

// Add .shstrtab and one executable section to an image whose code VMA
// equals its file offset. All dynamic tables remain accessible by segment.
fn with_code_section(image: &[u8], name: &str, addr: u64, size: u64) -> Vec<u8> {
    let mut bytes = image.to_vec();
    let names = format!("\0.shstrtab\0{name}\0");
    let names_offset = bytes.len();
    bytes.extend_from_slice(names.as_bytes());
    let shoff = bytes.len().next_multiple_of(8);
    bytes.resize(shoff + 3 * 64, 0);
    bytes[40..48].copy_from_slice(&(shoff as u64).to_le_bytes());
    bytes[58..64].copy_from_slice(&[64, 0, 3, 0, 1, 0]);
    let strings = &mut bytes[shoff + 64..shoff + 128];
    strings[0] = 1; // .shstrtab
    strings[4] = 3; // SHT_STRTAB
    strings[24..32].copy_from_slice(&(names_offset as u64).to_le_bytes());
    strings[32] = names.len() as u8;
    let text = &mut bytes[shoff + 128..];
    text[0] = 11; // second section name
    text[4] = 1; // SHT_PROGBITS
    text[8] = 6; // SHF_ALLOC | SHF_EXECINSTR
    text[16..24].copy_from_slice(&addr.to_le_bytes());
    text[24..32].copy_from_slice(&addr.to_le_bytes());
    text[32..40].copy_from_slice(&size.to_le_bytes());
    bytes
}

#[test]
fn partial_sections_with_a_merged_plt_still_use_dynamic_definitions() {
    let size = exec_segments(MIXED)[0].1.len() as u64;
    let bytes = with_code_section(MIXED, ".text", 0x1000, size);
    use object::{Object, ObjectSection};
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(file.section_by_name(".text").unwrap().size(), size);
    check_exported_jump(&bytes, 0x1110, Some(0x1100));
}

#[test]
fn symbol_names_share_the_import_string_limit() {
    let mut name = vec![b'X'; 4097];
    name[4096] = 0;
    assert!(bounded_name(&name).is_none());
    assert_eq!(bounded_name(&name[1..]).unwrap().len(), 4095);
}

#[test]
fn isolated_cet_jumps_through_ordinary_got_slots_are_not_plt_entries() {
    let mut bytes = fixture("dynseg_plt_x86_64");
    // Change the first JUMP_SLOT to GLOB_DAT. An ordinary tail wrapper
    // compiled with branch protection can have exactly this padded layout.
    bytes[0x210] = object::elf::R_X86_64_GLOB_DAT as u8;
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let stubs = super::super::elf_plt::resolve_plt_imports(&file, &bytes);
    assert_eq!(stubs.len(), 1);
    assert_eq!((stubs[0].addr, stubs[0].name.as_slice()), (0x250, b"memcpy".as_slice()));
}


#[test]
fn a_surviving_plt_section_can_cover_just_one_entry() {
    // The second range starts at BND and leaves the preceding ENDBR64
    // outside the surviving section. Both ranges establish the same entry.
    for (addr, size) in [(0x240, 16), (0x244, 12)] {
        let bytes = with_code_section(&fixture("dynseg_plt_x86_64"), ".plt.sec", addr, size);
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let stubs = super::super::elf_plt::resolve_plt_imports(&file, &bytes);
        let actual: Vec<_> = stubs.iter().map(|s| (s.addr, s.name.as_slice())).collect();
        assert_eq!(actual, [(0x240, b"puts".as_slice()), (0x250, b"memcpy".as_slice())]);
    }
}

#[test]
fn an_unnamed_plt_entry_preserves_the_boundary_for_a_compact_stub() {
    let mut bytes = fixture("dynseg_plt_x86_64");
    // The first CET entry has an anonymous IRELATIVE relocation. The compact
    // entry immediately after it jumps through the named GLOB_DAT at 0x320.
    bytes[0x210..0x218].copy_from_slice(&u64::from(object::elf::R_X86_64_IRELATIVE).to_le_bytes());
    bytes[0x218..0x220].copy_from_slice(&0x260u64.to_le_bytes());
    bytes[0x228] = object::elf::R_X86_64_GLOB_DAT as u8;
    bytes[0x250..0x258].copy_from_slice(&[0xff, 0x25, 0xca, 0, 0, 0, 0x66, 0x90]);
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let stubs = super::super::elf_plt::resolve_plt_imports(&file, &bytes);
    assert_eq!(stubs.len(), 1);
    assert_eq!((stubs[0].addr, stubs[0].name.as_slice()), (0x250, b"memcpy".as_slice()));
}


#[test]
fn a_marked_jump_slot_identifies_its_indirect_instruction() {
    let mut bytes = fixture("dynseg_plt_x86_64");
    bytes[0x218..0x220].copy_from_slice(&0x245u64.to_le_bytes());
    let names = |image: &[u8]| {
        let file = object::File::parse(image).unwrap();
        super::super::elf_plt::resolve_plt_imports(&file, image)
            .into_iter().map(|s| s.addr).collect::<Vec<_>>()
    };
    assert_eq!(names(&bytes), [0x240, 0x250]);
    bytes[0x218] += 3;
    assert_eq!(names(&bytes), [0x250]);
    bytes[0x218] -= 3;
    bytes[0x230..0x238].copy_from_slice(&0x245u64.to_le_bytes());
    assert_eq!(names(&bytes), [0x240]);
}

#[test]
fn a_section_entry_anchors_the_adjacent_compact_entry() {
    let mut bytes = fixture("dynseg_plt_x86_64");
    bytes[0x210] = object::elf::R_X86_64_GLOB_DAT as u8;
    bytes[0x228] = object::elf::R_X86_64_GLOB_DAT as u8;
    bytes[0x240..0x250].copy_from_slice(&[
        0xff, 0x25, 0xd2, 0, 0, 0, 0x66, 0x90, // jmp through 0x318
        0xff, 0x25, 0xd2, 0, 0, 0, 0x66, 0x90, // jmp through 0x320
    ]);
    bytes[0x250..0x260].fill(0);
    let mut partial = with_code_section(&bytes, ".plt.got", 0x240, 8);
    let names = |image: &[u8]| {
        let file = object::File::parse(image).unwrap();
        super::super::elf_plt::resolve_plt_imports(&file, image)
            .into_iter().map(|s| s.addr).collect::<Vec<_>>()
    };
    assert_eq!(names(&partial), [0x240, 0x248]);
    let mut anonymous = partial.clone();
    anonymous[0x210..0x218].copy_from_slice(&u64::from(object::elf::R_X86_64_IRELATIVE).to_le_bytes());
    anonymous[0x218..0x220].copy_from_slice(&0x260u64.to_le_bytes());
    assert_eq!(names(&anonymous), [0x248]);
    // The same section bytes at an unmapped VMA cannot claim either slot.
    let text = partial.len() - 64;
    let fake_offset = partial.len() as u64;
    partial[text + 16..text + 24].copy_from_slice(&0x4000u64.to_le_bytes());
    partial[text + 24..text + 32].copy_from_slice(&fake_offset.to_le_bytes());
    partial.extend_from_slice(&[0xff, 0x25]);
    partial.extend_from_slice(&(0x318i32 - 0x4006).to_le_bytes());
    partial.extend_from_slice(&[0x66, 0x90]);
    assert!(names(&partial).is_empty());
}


#[test]
fn sectionless_mpx_lazy_entries_lead_to_the_bnd_stubs() {
    let mut bytes = fixture("dynseg_plt_x86_64");
    bytes[0x240..0x270].fill(0x90);
    // PLT0 pushes GOT[1] (0x308) and jumps through GOT[2] (0x310).
    bytes[0x240..0x24d].copy_from_slice(&[
        0xff, 0x35, 0xc2, 0, 0, 0, 0xf2, 0xff, 0x25, 0xc3, 0, 0, 0,
    ]);
    // push 0; bnd jmp 0x240
    bytes[0x250..0x25b].copy_from_slice(&[0x68, 0, 0, 0, 0, 0xf2, 0xe9, 0xe5, 0xff, 0xff, 0xff]);
    bytes[0x260..0x270].copy_from_slice(&[
        0xf2, 0xff, 0x25, 0xb1, 0, 0, 0, 0x90, // bnd jmp through 0x318
        0xf2, 0xff, 0x25, 0xb1, 0, 0, 0, 0x90, // bnd jmp through 0x320
    ]);
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let stubs = super::super::elf_plt::resolve_plt_imports(&file, &bytes);
    let actual: Vec<_> = stubs.iter().map(|s| (s.addr, s.name.as_slice())).collect();
    assert_eq!(actual, [(0x260, b"puts".as_slice()), (0x268, b"memcpy".as_slice())]);
}

#[test]
fn lazy_entries_use_their_resolver_at_a_nonstandard_alignment() {
    let mut bytes = fixture("dynseg_plt_x86_64");
    bytes[0x240..0x268].fill(0x90);
    // PLT0 at 0x248, then a lazy entry at 0x258 with a back-jump to PLT0.
    bytes[0x248..0x254].copy_from_slice(&[
        0xff, 0x35, 0xba, 0, 0, 0, 0xff, 0x25, 0xbc, 0, 0, 0,
    ]);
    bytes[0x258..0x268].copy_from_slice(&[
        0xff, 0x25, 0xba, 0, 0, 0, 0x68, 0, 0, 0, 0, 0xe9, 0xe0, 0xff, 0xff, 0xff,
    ]);
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let stubs = super::super::elf_plt::resolve_plt_imports(&file, &bytes);
    assert_eq!(stubs.len(), 1);
    assert_eq!((stubs[0].addr, stubs[0].name.as_slice()), (0x258, b"puts".as_slice()));
}
