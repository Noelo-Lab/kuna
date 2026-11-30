use super::*;

#[test]
fn elf_alias_names_survive_both_symbol_tables_and_rebasing() {
    for linked in [false, true] {
        for veneer in [false, true] {
            for reverse in [false, true] {
                let bytes = alias_test_fixture::image(veneer, reverse, linked);
                let image = ObjectLoadImage::from_bytes("synthetic-aliases", &bytes).unwrap();
                let primary = image.func_symbols();
                let aliases = image.func_symbol_aliases();
                let tag = format!("linked={linked} veneer={veneer} reverse={reverse}");
                let definition = primary
                    .iter()
                    .find(|(_, name)| name == "__answer_from_arm")
                    .unwrap_or_else(|| panic!("{tag}: the first name keeps the address"))
                    .0;
                assert_eq!(
                    primary.iter().filter(|(addr, _)| *addr == definition).count(),
                    1,
                    "{tag}: one reported name per address"
                );
                for name in ["answer", "answer_alias"] {
                    assert_eq!(
                        aliases.iter().filter(|(a, n)| *a == definition && n == name).count(),
                        1,
                        "{tag}: {name}"
                    );
                }
                assert_eq!(
                    primary.len() + aliases.len(),
                    3 + usize::from(veneer) + usize::from(linked),
                    "{tag}: .dynsym repeats collapse onto the .symtab names"
                );
                if veneer {
                    let (thumb, _) =
                        primary.iter().find(|(_, name)| name == "__real_answer").unwrap();
                    assert_eq!(*thumb, definition + 17, "{tag}: the Thumb bit stays raw");
                }
                if linked {
                    let provenance = image.elf_function_provenance();
                    assert!(provenance.definitions.contains(&0x1000));
                    assert!(provenance.imports.contains(&0x2000));
                    assert!(primary.iter().any(|(addr, name)| *addr == 0x2000 && name == "answer"));
                    let mut shifted = image;
                    shifted.attach_to_space(Rc::clone(
                        super::tests::manager().get_default_code_space().unwrap(),
                    ));
                    shifted.adjust_vma(0x10000);
                    let moved: Vec<_> =
                        aliases.iter().map(|(addr, name)| (addr + 0x10000, name.clone())).collect();
                    assert_eq!(shifted.func_symbol_aliases(), moved, "{tag}: aliases follow the shift");
                }
            }
        }
    }
}

#[test]
fn exported_wrapper_and_import_addresses_follow_rebasing() {
    let bytes = include_bytes!("../../../../../tests/fixtures/import-result/wrappers.so");
    let mut image = ObjectLoadImage::from_bytes("wrappers.so", bytes).unwrap();
    let functions = image.func_symbols();
    let named = |name: &str| functions.iter().find(|(_, n)| n == name).unwrap().0;
    let ram = Rc::clone(super::tests::manager().get_default_code_space().unwrap());
    image.attach_to_space(Rc::clone(&ram));
    for delta in [0, 0x10000] {
        image.adjust_vma(delta);
        let addr = |name| Address::new(Rc::clone(&ram), named(name) + delta as u64);
        assert!(image.is_elf_exported_function(&addr("regular")));
        assert!(!image.is_elf_exported_function(&addr("discard_callback")));
        assert!(!image.is_elf_exported_function(&addr("strlen")));
        assert!(image.is_elf_import_entry(&addr("strlen")));
        assert!(!image.is_elf_import_entry(&addr("regular")));
    }
    assert!(!image.is_elf_exported_function(&Address::new(ram, named("regular"))));
}

#[test]
fn plt_and_slot_import_evidence_follows_the_relocation_symbol() {
    let bytes = include_bytes!("../../../../../tests/fixtures/import-result/boundaries.so");
    let mut image = ObjectLoadImage::from_bytes("boundaries.so", bytes).unwrap();
    let ram = Rc::clone(super::tests::manager().get_default_code_space().unwrap());
    image.attach_to_space(Rc::clone(&ram));
    for delta in [0, 0x10000] {
        image.adjust_vma(delta);
        let addr = |offset| Address::new(Rc::clone(&ram), offset + delta as u64);
        // unknown and local_target both have JUMP_SLOT relocations.
        assert!(image.is_elf_import_entry(&addr(0x1010)));
        assert!(image.is_elf_import_slot(&addr(0x4000)));
        assert!(!image.is_elf_import_entry(&addr(0x1030)));
        assert!(!image.is_elf_import_slot(&addr(0x4010)));
    }
}

#[test]
fn sectionless_exports_and_import_slots_use_the_dynamic_hash_table() {
    use object::{elf, Object, ObjectSection, ObjectSymbol};
    let bytes = include_bytes!("../../../../../tests/fixtures/import-result/boundaries.so");
    let file = object::File::parse(&bytes[..]).unwrap();
    let (dynamic, size) = file.section_by_name(".dynamic").unwrap().file_range().unwrap();
    let target = file.dynamic_symbols().find(|s| s.name() == Ok("through_local")).unwrap().address();
    for disable in [elf::DT_HASH, elf::DT_GNU_HASH] {
        let mut stripped = bytes.to_vec();
        stripped[0x28..0x30].fill(0);
        stripped[0x3c..0x40].fill(0);
        for tag in stripped[dynamic as usize..(dynamic + size) as usize].chunks_exact_mut(16) {
            if tag[..8] == disable.to_le_bytes() {
                tag[..8].copy_from_slice(&elf::DT_DEBUG.to_le_bytes());
            }
        }
        let mut image = ObjectLoadImage::from_bytes("sectionless.so", &stripped).unwrap();
        let ram = Rc::clone(super::tests::manager().get_default_code_space().unwrap());
        image.attach_to_space(Rc::clone(&ram));
        let addr = |off| Address::new(Rc::clone(&ram), off);
        assert!(image.is_elf_exported_function(&addr(target)));
        assert!(!image.is_elf_exported_function(&addr(0x1010)));
        assert!(image.is_elf_import_entry(&addr(0x1010)));
        assert!(!image.is_elf_import_entry(&addr(0x1030)));
        assert!(image.is_elf_import_slot(&addr(0x4000)));
        assert!(!image.is_elf_import_slot(&addr(0x4010)));
    }
}

#[test]
fn segment_scan_keeps_a_defined_got_jump_out_of_the_import_stubs() {
    let mut bytes = include_bytes!("../../../../../tests/fixtures/import-result/wrappers.so").to_vec();
    let file = object::File::parse(&bytes[..]).unwrap();
    let wrapper = file.dynamic_symbols().find(|s| s.name() == Ok("locate_char")).unwrap().address();
    bytes[0x28..0x30].fill(0);
    bytes[0x3c..0x40].fill(0);
    let mut image = ObjectLoadImage::from_bytes("sectionless.so", &bytes).unwrap();
    let ram = Rc::clone(super::tests::manager().get_default_code_space().unwrap());
    image.attach_to_space(Rc::clone(&ram));
    let entry = Address::new(ram, wrapper);
    assert!(image.is_elf_exported_function(&entry));
    assert!(!image.is_elf_import_entry(&entry));
}

#[test]
fn mips_got_words_must_identify_their_own_resolver_stub() {
    let mut bytes = include_bytes!("../../../../../tests/fixtures/import-result/mips-wrappers.so").to_vec();
    let ram = Rc::clone(super::tests::manager().get_default_code_space().unwrap());
    for entry in [0x12fc_u32, 0x1248, 0x131c] {
        // The undefined unknown's slot initially holds its real lazy stub.
        bytes[0x2044..0x2048].copy_from_slice(&entry.to_be_bytes());
        let mut image = ObjectLoadImage::from_bytes("mips.so", &bytes).unwrap();
        image.attach_to_space(Rc::clone(&ram));
        assert_eq!(image.is_elf_import_entry(&Address::new(Rc::clone(&ram), entry.into())), entry == 0x12fc);
    }
}

/// (GH #1357) A Mach-O or PE name the address dedup drops is an alias, as on
/// ELF: the second `nlist` label at an entry, local or external, and a MinGW
/// COFF pair. The export stream's C spelling of a Mach-O name is not a second
/// name.
#[test]
fn macho_and_pe_alias_names_survive() {
    let load = |name: &str| {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        ObjectLoadImage::from_bytes(&path, &bytes).unwrap()
    };
    let macho = load("macho_alias_names_arm64");
    let mut primary = macho.func_symbols();
    primary.sort_unstable();
    let named = |rows: &[(u64, &str)]| -> Vec<(u64, String)> {
        rows.iter().map(|&(addr, name)| (addr, name.to_string())).collect()
    };
    assert_eq!(
        primary,
        named(&[
            (0x240, "_audit_export_a"),
            (0x248, "_audit_local_a"),
            (0x250, "_audit_caller"),
            (0x254, "_audit_first"),
            (0x25c, "_audit_shared"),
            (0x264, "_audit_second"),
        ])
    );
    let mut aliases = macho.func_symbol_aliases();
    aliases.sort_unstable();
    assert_eq!(
        aliases,
        named(&[
            (0x240, "_audit_export_b"),
            (0x248, "_audit_local_b"),
            (0x254, "_audit_both"),
            (0x254, "_audit_shared"),
            (0x264, "_audit_both"),
        ])
    );

    let pe = load("pe_imports.exe");
    let aliases = pe.func_symbol_aliases();
    for want in [
        (0x140001890, "fpreset"),
        (0x140007850, "_get_invalid_parameter_handler"),
        (0x140007860, "_set_invalid_parameter_handler"),
    ] {
        assert!(aliases.contains(&(want.0, want.1.to_string())), "{want:?}: {aliases:?}");
    }
}
