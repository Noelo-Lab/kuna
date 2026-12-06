use super::*;

#[test]
fn conflicting_tocs_are_not_arbitrarily_chosen() {
    let mut d=Descriptors(vec![
        Descriptor { address:0x2000,entry:0x1000,toc:Some(0x3000) },
        Descriptor { address:0x2018,entry:0x1000,toc:Some(0x3008) },
        Descriptor { address:0x2030,entry:0x1010,toc:Some(0x3010) },
    ]);
    assert_eq!(d.entry_tocs(),BTreeMap::from([(0x1010,0x3010)]));
    assert_eq!(d.code_address(0x2000),0x1000);
    assert_eq!(d.code_address(0x2008),0x2008);
    d.adjust_vma(0x10000);
    assert_eq!(d.code_address(0x12000),0x11000);
    assert_eq!(d.entry_tocs(),BTreeMap::from([(0x11010,0x13010)]));
}

/// An executable whose `.text`, `insns` copies of `blr`, is mapped at 0 and whose `.opd`, at
/// 0x1000, holds `words`; `entry` is its `e_entry`.
fn image(insns: usize, words: &[u64], entry: u64) -> Vec<u8> {
    let mut o = object::write::Object::new(BinaryFormat::Elf, Architecture::PowerPc64, object::Endianness::Big);
    let text = o.add_section(Vec::new(), b".text".to_vec(), object::SectionKind::Text);
    o.append_section_data(text, &[0x4e, 0x80, 0, 0x20].repeat(insns), 4);
    let opd = o.add_section(Vec::new(), b".opd".to_vec(), object::SectionKind::Data);
    let words: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
    o.append_section_data(opd, &words, 8);
    let mut bytes = o.write().unwrap();
    bytes[16..18].copy_from_slice(&object::elf::ET_EXEC.to_be_bytes());
    bytes[24..32].copy_from_slice(&entry.to_be_bytes());
    bytes[48..52].copy_from_slice(&1u32.to_be_bytes());
    let shoff = u64::from_be_bytes(bytes[40..48].try_into().unwrap()) as usize;
    bytes[shoff + 2 * 64 + 16..][..8].copy_from_slice(&0x1000u64.to_be_bytes());
    bytes
}

/// A descriptor whose environment word is zero: that word is no code word.
#[test]
fn a_zero_word_is_no_code_word() {
    let bytes = image(4, &[4, 0x2000, 0], 0);
    let file = object::File::parse(&*bytes).unwrap();
    assert_eq!(file.section_by_name(".text").unwrap().address(), 0);
    assert_eq!(Descriptors::code_words(&file), [4]);
}

/// The TOC word behind a descriptor lands in code here, but it is no code word.
#[test]
fn the_toc_word_behind_a_descriptor_is_no_code_word() {
    let bytes = image(16, &[4, 0x10, 0], 0);
    let file = object::File::parse(&*bytes).unwrap();
    assert_eq!(Descriptors::code_words(&file), [4]);
    assert_eq!(Descriptors::read_every(&file, &[]).code_address(0x1008), 0x1008);
}

/// The full scan validates a named descriptor as `read_at` does: the entry's code at 0 is
/// kept, and a record too short for a descriptor is not one. Only a word nothing names is
/// read by the scan's rules.
#[test]
fn the_scan_reads_a_named_descriptor_as_read_at_does() {
    let bytes = image(4, &[0, 0x2000, 0, 8], 0x1000);
    let file = object::File::parse(&*bytes).unwrap();
    let every = Descriptors::read_every(&file, &[]);
    assert_eq!((every.code_address(0x1000), every.code_address(0x1010), every.code_address(0x1018)), (0, 0x1010, 8));
    for d in [Descriptors::read_every(&file, &[0x1018]), Descriptors::read_at(&file, &[0x1018])] {
        assert_eq!((d.code_address(0x1000), d.code_address(0x1018)), (0, 0x1018));
    }
}

/// In a stripped library only a data pointer names the local `pointer` (0x298); the loader
/// still knows the TOC of its descriptor, as it does that of the export `caller` (0x268).
#[test]
fn the_loader_knows_the_toc_of_a_descriptor_no_symbol_names() {
    for name in ["elfv1_export_roots_be_stripped.so", "elfv1_export_roots_le_stripped.so"] {
        let bytes = std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let image = crate::loadimage_object::ObjectLoadImage::from_bytes_silent(name, &bytes).unwrap();
        let tocs = image.elfv1_descriptors().entry_tocs();
        assert_eq!((tocs.get(&0x268), tocs.get(&0x298)), (Some(&0x9f00), Some(&0x9f00)), "{name}: {tocs:x?}");
    }
}
