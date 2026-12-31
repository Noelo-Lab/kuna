//! `pointer_slots` scans initialized data sections and allocated ELF
//! `SHT_PREINIT_ARRAY`/`SHT_INIT_ARRAY`/`SHT_FINI_ARRAY` sections (or non-code
//! regions of a non-object `ImageView`) for `width`-byte-aligned words matching
//! a target set.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use kuna_analysis::kuna_imageview::{pointer_width, MappedView, ObjectView};
use kuna_console::engine::bootstrap_from_object;
use kuna_console::inspect::{data_uses, pointer_slots, string_uses};
use kuna_sleigh::kuna_mappedimage::{MappedBytes, MappedRegion};
use object::elf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../kuna-analysis/tests/fixtures")
        .join(name)
}

fn fixture(name: &str) -> Vec<u8> {
    let path = fixture_path(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

struct ElfSectionSpec<'a> {
    name: &'a str,
    sh_type: u32,
    sh_flags: u64,
    sh_addr: u64,
    data: &'a [u8],
}

/// Build a minimal synthetic ELF executable with the given section table.
fn build_elf(is_64: bool, little_endian: bool, sections: &[ElfSectionSpec<'_>]) -> Vec<u8> {
    let put_u16 = |buf: &mut Vec<u8>, v: u16| {
        buf.extend_from_slice(&if little_endian { v.to_le_bytes() } else { v.to_be_bytes() });
    };
    let put_u32 = |buf: &mut Vec<u8>, v: u32| {
        buf.extend_from_slice(&if little_endian { v.to_le_bytes() } else { v.to_be_bytes() });
    };
    let put_u64 = |buf: &mut Vec<u8>, v: u64| {
        buf.extend_from_slice(&if little_endian { v.to_le_bytes() } else { v.to_be_bytes() });
    };

    let mut shstrtab = vec![0u8];
    let mut name_offsets = Vec::with_capacity(sections.len() + 1);
    for sec in sections {
        name_offsets.push(shstrtab.len() as u32);
        shstrtab.extend_from_slice(sec.name.as_bytes());
        shstrtab.push(0);
    }
    let shstrtab_name = shstrtab.len() as u32;
    shstrtab.extend_from_slice(b".shstrtab\0");

    let ehdr_size = if is_64 { 64usize } else { 52usize };
    let shdr_size = if is_64 { 64usize } else { 40usize };
    let shnum = (sections.len() + 2) as u16;
    let shstrndx = (sections.len() + 1) as u16;

    let mut data_blob = Vec::new();
    let mut data_offsets = Vec::with_capacity(sections.len());
    for sec in sections {
        let off = ehdr_size + data_blob.len();
        data_offsets.push(off as u64);
        if sec.sh_type != elf::SHT_NOBITS {
            data_blob.extend_from_slice(sec.data);
        }
    }
    let shstrtab_off = (ehdr_size + data_blob.len()) as u64;
    data_blob.extend_from_slice(&shstrtab);
    while (ehdr_size + data_blob.len()) % 8 != 0 {
        data_blob.push(0);
    }
    let shoff = (ehdr_size + data_blob.len()) as u64;

    let mut out = Vec::new();
    out.extend_from_slice(&[
        0x7f,
        b'E',
        b'L',
        b'F',
        if is_64 { elf::ELFCLASS64 } else { elf::ELFCLASS32 },
        if little_endian { elf::ELFDATA2LSB } else { elf::ELFDATA2MSB },
        elf::EV_CURRENT,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ]);
    put_u16(&mut out, elf::ET_EXEC);
    put_u16(&mut out, if is_64 { elf::EM_X86_64 } else { elf::EM_PPC });
    put_u32(&mut out, elf::EV_CURRENT as u32);
    if is_64 {
        put_u64(&mut out, 0);
        put_u64(&mut out, 0);
        put_u64(&mut out, shoff);
    } else {
        put_u32(&mut out, 0);
        put_u32(&mut out, 0);
        put_u32(&mut out, shoff as u32);
    }
    put_u32(&mut out, 0);
    put_u16(&mut out, ehdr_size as u16);
    put_u16(&mut out, 0);
    put_u16(&mut out, 0);
    put_u16(&mut out, shdr_size as u16);
    put_u16(&mut out, shnum);
    put_u16(&mut out, shstrndx);
    assert_eq!(out.len(), ehdr_size);

    out.extend_from_slice(&data_blob);

    let push_shdr = |out: &mut Vec<u8>, name: u32, ty: u32, flags: u64, addr: u64, off: u64, size: u64| {
        put_u32(out, name);
        put_u32(out, ty);
        if is_64 {
            put_u64(out, flags);
            put_u64(out, addr);
            put_u64(out, off);
            put_u64(out, size);
            put_u32(out, 0);
            put_u32(out, 0);
            put_u64(out, 1);
            put_u64(out, 0);
        } else {
            put_u32(out, flags as u32);
            put_u32(out, addr as u32);
            put_u32(out, off as u32);
            put_u32(out, size as u32);
            put_u32(out, 0);
            put_u32(out, 0);
            put_u32(out, 1);
            put_u32(out, 0);
        }
    };

    push_shdr(&mut out, 0, elf::SHT_NULL, 0, 0, 0, 0);
    for (idx, sec) in sections.iter().enumerate() {
        push_shdr(
            &mut out,
            name_offsets[idx],
            sec.sh_type,
            sec.sh_flags,
            sec.sh_addr,
            data_offsets[idx],
            sec.data.len() as u64,
        );
    }
    push_shdr(
        &mut out,
        shstrtab_name,
        elf::SHT_STRTAB,
        0,
        0,
        shstrtab_off,
        shstrtab.len() as u64,
    );
    out
}

/// `assertranges_x86_64` (non-PIE): `.init_array` at 0x403e50 holds
/// `frame_dummy` and `.fini_array` at 0x403e58 holds `__do_global_dtors_aux`.
#[test]
fn init_and_fini_array_entries_are_pointer_slots() {
    let data = fixture("assertranges_x86_64");
    let file = object::File::parse(&*data).unwrap();
    let (frame_dummy, dtors) = (0x40_1120, 0x40_10f0);
    assert_eq!(
        pointer_slots(&ObjectView::new(&file), 8, &[frame_dummy, dtors].into()),
        BTreeMap::from([(frame_dummy, vec![0x40_3e50]), (dtors, vec![0x40_3e58])])
    );
}

/// Real ELF fixtures across widths and byte orders:
/// - 32-bit LE ARM (`xreffp_arm_le32`): `.init_array` -> `0x10518`, `.fini_array` -> `0x104d4`.
/// - 64-bit BE PowerPC64 (`elfv1_initfini_be`): `.init_array` (0x1d08) and `.fini_array`
///   (0x1d10) store un-rebased `.opd` function-descriptor addresses `0x1eb8` and `0x1ed0`
///   in the file bytes.
/// - 32-bit BE PowerPC PIE (`initarray_ppc_gcc`): `.init_array` (0x1f40) and `.fini_array`
///   (0x1f44) hold zero on disk while `R_PPC_RELATIVE` addends carry `0x190`/`0x1d4`,
///   confirming raw file bytes are scanned without applying load-time relocations.
#[test]
fn real_elf_pe_and_macho_fixtures_scan_raw_slots() {
    let arm_data = fixture("xreffp_arm_le32");
    let arm_file = object::File::parse(&*arm_data).unwrap();
    assert_eq!(
        pointer_slots(&ObjectView::new(&arm_file), 4, &BTreeSet::from([0x1_0518, 0x1_04d4])),
        BTreeMap::from([(0x1_04d4, vec![0x2_2f3c]), (0x1_0518, vec![0x2_2f38])])
    );

    let ppc64_data = fixture("elfv1_initfini_be");
    let ppc64_file = object::File::parse(&*ppc64_data).unwrap();
    assert_eq!(
        pointer_slots(&ObjectView::new(&ppc64_file), 8, &BTreeSet::from([0x1eb8, 0x1ed0])),
        BTreeMap::from([(0x1eb8, vec![0x1d08]), (0x1ed0, vec![0x1d10])])
    );

    let ppc32_pie = fixture("initarray_ppc_gcc");
    let ppc32_file = object::File::parse(&*ppc32_pie).unwrap();
    let ppc32_slots = pointer_slots(
        &ObjectView::new(&ppc32_file),
        4,
        &BTreeSet::from([0x0, 0x190, 0x1d4]),
    );
    assert!(!ppc32_slots.contains_key(&0x190));
    assert!(!ppc32_slots.contains_key(&0x1d4));
    assert!(ppc32_slots[&0].contains(&0x1f40));
    assert!(ppc32_slots[&0].contains(&0x1f44));

    // PE32 (`msvc_rtti_x86.exe`): `.rdata` at 0x40200c -> 0x401030, `.data` at 0x403000 -> 0x40200c.
    let pe_data = fixture("msvc_rtti_x86.exe");
    let pe_file = object::File::parse(&*pe_data).unwrap();
    let pe_slots = pointer_slots(
        &ObjectView::new(&pe_file),
        4,
        &BTreeSet::from([0x40_1030, 0x40_200c]),
    );
    assert_eq!(pe_slots.get(&0x40_1030), Some(&vec![0x40_200c]));
    assert_eq!(pe_slots.get(&0x40_200c), Some(&vec![0x40_3000]));

    // Mach-O arm64 (`macho_ptrslots_arm64`): `__DATA,__data` at 0x100004000 holds the raw
    // LC_DYLD_CHAINED_FIXUPS word 0x0010_0001_0000_0440 (not the rebased target 0x100000440).
    let macho_data = fixture("macho_ptrslots_arm64");
    let macho_file = object::File::parse(&*macho_data).unwrap();
    assert_eq!(
        pointer_slots(
            &ObjectView::new(&macho_file),
            8,
            &BTreeSet::from([0x1_0000_0440, 0x0010_0001_0000_0440]),
        ),
        BTreeMap::from([(0x0010_0001_0000_0440, vec![0x1_0000_4000])])
    );
}

/// ELF64 LE and ELF32 BE synthetic objects verify `SHT_PREINIT_ARRAY`,
/// `SHT_INIT_ARRAY` (including custom-named and read-only RELRO sections),
/// `SHT_FINI_ARRAY`, `.data`/`.rodata`, exclusion of unallocated/exec/TLS
/// arrays, `.text`, `.bss`, and empty sections, exact alignment skipping,
/// misaligned target rejection, zero-extension at `width = 4`, and sorted
/// output across out-of-order sections.
#[test]
fn elf_preinit_init_fini_filtering_and_alignment() {
    let alloc = u64::from(elf::SHF_ALLOC);
    let alloc_write = u64::from(elf::SHF_ALLOC | elf::SHF_WRITE);
    let alloc_exec = u64::from(elf::SHF_ALLOC | elf::SHF_EXECINSTR);
    let alloc_tls = u64::from(elf::SHF_ALLOC | elf::SHF_TLS);
    let alloc_comp = u64::from(elf::SHF_ALLOC | elf::SHF_COMPRESSED);

    // 64-bit little-endian ELF
    let t_pre = 0x40_1000u64;
    let t_init = 0x40_1020u64;
    let t_relro_init = 0x40_1030u64;
    let t_fini = 0x40_1040u64;
    let t_data = 0x40_1060u64;
    let t_misaligned = 0x40_1070u64;
    let t_unalloc = 0x40_1080u64;
    let t_exec_array = 0x40_1090u64;
    let t_tls_array = 0x40_1098u64;
    let t_comp_array = 0x40_109cu64;
    let t_text = 0x40_10a0u64;

    let mut unaligned_data = vec![0xaa, 0xbb, 0xcc, 0xdd, 0xee]; // 5 leading bytes from 0x6003 -> 0x6008
    unaligned_data.extend_from_slice(&t_data.to_le_bytes());
    unaligned_data.extend_from_slice(&[0x11, 0x22, 0x33]); // trailing partial word

    // Aligned section containing a real target word at a misaligned offset (+2).
    let mut misaligned_inside_aligned = vec![0xff, 0xff];
    misaligned_inside_aligned.extend_from_slice(&t_misaligned.to_le_bytes());
    misaligned_inside_aligned.extend_from_slice(&[0xff; 6]);

    let elf64 = build_elf(
        true,
        true,
        &[
            ElfSectionSpec {
                name: ".text",
                sh_type: elf::SHT_PROGBITS,
                sh_flags: alloc_exec,
                sh_addr: 0x40_1000,
                data: &t_text.to_le_bytes(),
            },
            // Placed out of address order relative to .preinit_array below.
            ElfSectionSpec {
                name: ".fini_array",
                sh_type: elf::SHT_FINI_ARRAY,
                sh_flags: alloc_write,
                sh_addr: 0x5020,
                data: &t_fini.to_le_bytes(),
            },
            ElfSectionSpec {
                name: ".init_array",
                sh_type: elf::SHT_INIT_ARRAY,
                sh_flags: alloc_write,
                sh_addr: 0x5010,
                data: &[t_init.to_le_bytes(), t_pre.to_le_bytes()].concat(),
            },
            // Custom-named read-only (RELRO) SHT_INIT_ARRAY: matched by sh_type, not name.
            ElfSectionSpec {
                name: ".custom_ctors",
                sh_type: elf::SHT_INIT_ARRAY,
                sh_flags: alloc,
                sh_addr: 0x5028,
                data: &t_relro_init.to_le_bytes(),
            },
            ElfSectionSpec {
                name: ".preinit_array",
                sh_type: elf::SHT_PREINIT_ARRAY,
                sh_flags: alloc_write,
                sh_addr: 0x5000,
                data: &t_pre.to_le_bytes(),
            },
            ElfSectionSpec {
                name: ".unalloc_init",
                sh_type: elf::SHT_INIT_ARRAY,
                sh_flags: 0,
                sh_addr: 0x5100,
                data: &t_unalloc.to_le_bytes(),
            },
            ElfSectionSpec {
                name: ".exec_init",
                sh_type: elf::SHT_INIT_ARRAY,
                sh_flags: alloc_exec,
                sh_addr: 0x5110,
                data: &t_exec_array.to_le_bytes(),
            },
            ElfSectionSpec {
                name: ".tls_init",
                sh_type: elf::SHT_INIT_ARRAY,
                sh_flags: alloc_tls,
                sh_addr: 0x5120,
                data: &t_tls_array.to_le_bytes(),
            },
            ElfSectionSpec {
                name: ".comp_init",
                sh_type: elf::SHT_INIT_ARRAY,
                sh_flags: alloc_comp,
                sh_addr: 0x5128,
                data: &t_comp_array.to_le_bytes(),
            },
            ElfSectionSpec {
                name: ".empty_init",
                sh_type: elf::SHT_INIT_ARRAY,
                sh_flags: alloc_write,
                sh_addr: 0x5130,
                data: &[],
            },
            ElfSectionSpec {
                name: ".empty_data",
                sh_type: elf::SHT_PROGBITS,
                sh_flags: alloc_write,
                sh_addr: 0x5140,
                data: &[],
            },
            ElfSectionSpec {
                name: ".data",
                sh_type: elf::SHT_PROGBITS,
                sh_flags: alloc_write,
                sh_addr: 0x6003,
                data: &unaligned_data,
            },
            ElfSectionSpec {
                name: ".data.misaligned",
                sh_type: elf::SHT_PROGBITS,
                sh_flags: alloc_write,
                sh_addr: 0x6100,
                data: &misaligned_inside_aligned,
            },
            ElfSectionSpec {
                name: ".rodata.short",
                sh_type: elf::SHT_PROGBITS,
                sh_flags: alloc,
                sh_addr: 0x7001,
                data: &[0u8; 4], // shorter than alignment skip (7 bytes)
            },
            ElfSectionSpec {
                name: ".rodata.exact_skip",
                sh_type: elf::SHT_PROGBITS,
                sh_flags: alloc,
                sh_addr: 0x7011,
                data: &[0u8; 7], // length == alignment skip (7 bytes)
            },
            ElfSectionSpec {
                name: ".bss",
                sh_type: elf::SHT_NOBITS,
                sh_flags: alloc_write,
                sh_addr: 0x8000,
                data: &[0u8; 16],
            },
        ],
    );
    let file64 = object::File::parse(&*elf64).unwrap();
    let targets64 = BTreeSet::from([
        0,
        t_pre,
        t_init,
        t_relro_init,
        t_fini,
        t_data,
        t_misaligned,
        t_unalloc,
        t_exec_array,
        t_tls_array,
        t_comp_array,
        t_text,
    ]);
    assert_eq!(
        pointer_slots(&ObjectView::new(&file64), 8, &targets64),
        BTreeMap::from([
            (t_pre, vec![0x5000, 0x5018]),
            (t_init, vec![0x5010]),
            (t_relro_init, vec![0x5028]),
            (t_fini, vec![0x5020]),
            (t_data, vec![0x6008]),
        ])
    );

    // 32-bit big-endian ELF
    let b_pre = 0x1000_0100u32;
    let b_init = 0x1000_0200u32;
    let b_fini = 0x1000_0300u32;
    let b_ro = 0x1000_0400u32;
    let b_unalloc = 0x1000_0500u32;
    let b_wrong_endian = b_init.swap_bytes();

    let mut unaligned_ro = vec![0x99, 0x88]; // 2 bytes from 0x3002 -> 0x3004
    unaligned_ro.extend_from_slice(&b_ro.to_be_bytes());
    unaligned_ro.extend_from_slice(&[0x77, 0x66]); // trailing 2 bytes

    let elf32_be = build_elf(
        false,
        false,
        &[
            ElfSectionSpec {
                name: ".fini_array",
                sh_type: elf::SHT_FINI_ARRAY,
                sh_flags: alloc_write,
                sh_addr: 0x2008,
                data: &[b_fini.to_be_bytes(), b_pre.to_be_bytes()].concat(),
            },
            ElfSectionSpec {
                name: ".init_array",
                sh_type: elf::SHT_INIT_ARRAY,
                sh_flags: alloc_write,
                sh_addr: 0x2004,
                data: &b_init.to_be_bytes(),
            },
            ElfSectionSpec {
                name: ".preinit_array",
                sh_type: elf::SHT_PREINIT_ARRAY,
                sh_flags: alloc_write,
                sh_addr: 0x2000,
                data: &b_pre.to_be_bytes(),
            },
            ElfSectionSpec {
                name: ".unalloc_fini",
                sh_type: elf::SHT_FINI_ARRAY,
                sh_flags: 0,
                sh_addr: 0x2100,
                data: &b_unalloc.to_be_bytes(),
            },
            ElfSectionSpec {
                name: ".rodata",
                sh_type: elf::SHT_PROGBITS,
                sh_flags: alloc,
                sh_addr: 0x3002,
                data: &unaligned_ro,
            },
            ElfSectionSpec {
                name: ".rodata.tiny",
                sh_type: elf::SHT_PROGBITS,
                sh_flags: alloc,
                sh_addr: 0x4000,
                data: &[0x10, 0x00, 0x01], // aligned, shorter than width (3 < 4)
            },
        ],
    );
    let file32 = object::File::parse(&*elf32_be).unwrap();
    // Include a target > u32::MAX whose low 32 bits equal `b_init` to verify zero-extension.
    let high_bits_target = (1u64 << 32) | u64::from(b_init);
    let targets32 = BTreeSet::from([
        0,
        u64::from(b_pre),
        u64::from(b_init),
        u64::from(b_fini),
        u64::from(b_ro),
        u64::from(b_unalloc),
        u64::from(b_wrong_endian),
        high_bits_target,
    ]);
    assert_eq!(
        pointer_slots(&ObjectView::new(&file32), 4, &targets32),
        BTreeMap::from([
            (u64::from(b_pre), vec![0x2000, 0x200c]),
            (u64::from(b_init), vec![0x2004]),
            (u64::from(b_fini), vec![0x2008]),
            (u64::from(b_ro), vec![0x3004]),
        ])
    );
}

/// Non-object `MappedView` scans non-code byte-backed regions (including
/// zero-based regions), skips executable and zero-filled regions, honors
/// little/big-endian byte order across 32-bit and 64-bit widths, rejects
/// misaligned target words, and matches stored values verbatim.
#[test]
fn mapped_view_regions_endianness_and_alignment() {
    let target_a = 0x0800_0101u32; // odd value (e.g. Thumb/MIPS16), matched verbatim
    let target_b = 0x0800_0200u32;
    let target_misaligned = 0x0800_0300u32;

    let mut unaligned = vec![0x55, 0x66, 0x77]; // 0x2001 -> aligned at 0x2004 (skip 3 bytes)
    unaligned.extend_from_slice(&target_a.to_le_bytes());
    unaligned.extend_from_slice(&[0x88, 0x99]); // trailing partial word

    let mut misaligned_buf = vec![0xff];
    misaligned_buf.extend_from_slice(&target_misaligned.to_le_bytes());
    misaligned_buf.extend_from_slice(&[0xff; 3]);

    let le_bytes = MappedBytes::new(vec![
        MappedRegion::bytes(0x0000, target_a.to_le_bytes()),
        MappedRegion::bytes(0x1000, target_b.to_le_bytes()).executable(true),
        MappedRegion::bytes(0x2001, unaligned),
        MappedRegion::bytes(0x2800, misaligned_buf),
        MappedRegion::bytes(0x3000, [0x01, 0x02]), // shorter than width
        MappedRegion::zero_filled(0x4000, 0x100),
    ])
    .unwrap();
    let le_view = MappedView::new(&le_bytes, object::Architecture::Arm, true);
    assert_eq!(
        pointer_slots(
            &le_view,
            4,
            &BTreeSet::from([
                0,
                u64::from(target_a),
                u64::from(target_a & !1),
                u64::from(target_b),
                u64::from(target_misaligned),
            ]),
        ),
        BTreeMap::from([(u64::from(target_a), vec![0x0000, 0x2004])])
    );

    // 32-bit big-endian MappedView
    let be32_target = 0x0400_1234u32;
    let be32_bytes = MappedBytes::new(vec![
        MappedRegion::bytes(0x1000, be32_target.to_be_bytes()),
        MappedRegion::bytes(0x2000, be32_target.to_le_bytes()),
    ])
    .unwrap();
    let be32_view = MappedView::new(&be32_bytes, object::Architecture::Mips, false);
    assert_eq!(
        pointer_slots(&be32_view, 4, &BTreeSet::from([u64::from(be32_target)])),
        BTreeMap::from([(u64::from(be32_target), vec![0x1000])])
    );

    // 64-bit big-endian MappedView
    let be64_target = 0x0000_1234_5678_9abcu64;
    let be64_bytes = MappedBytes::new(vec![
        MappedRegion::bytes(0x1000, be64_target.to_be_bytes()),
        MappedRegion::bytes(0x2000, be64_target.to_le_bytes()),
    ])
    .unwrap();
    let be64_view = MappedView::new(&be64_bytes, object::Architecture::PowerPc64, false);
    assert_eq!(
        pointer_slots(&be64_view, 8, &BTreeSet::from([be64_target])),
        BTreeMap::from([(be64_target, vec![0x1000])])
    );
}

/// Empty target sets and widths outside `1..=8` return an empty map on both
/// object and mapped views.
#[test]
fn empty_targets_and_invalid_widths_return_empty() {
    let data = fixture("assertranges_x86_64");
    let file = object::File::parse(&*data).unwrap();
    let obj_view = ObjectView::new(&file);
    let empty = BTreeSet::new();
    let non_empty = BTreeSet::from([0x40_1120]);

    assert!(pointer_slots(&obj_view, 8, &empty).is_empty());
    for bad in [0, 9, u32::MAX] {
        assert!(pointer_slots(&obj_view, bad, &non_empty).is_empty());
    }

    let mapped =
        MappedBytes::new(vec![MappedRegion::bytes(0x1000, 0x40_1120u64.to_le_bytes())]).unwrap();
    let mapped_view = MappedView::new(&mapped, object::Architecture::X86_64, true);
    assert!(pointer_slots(&mapped_view, 8, &empty).is_empty());
    for bad in [0, 9, u32::MAX] {
        assert!(pointer_slots(&mapped_view, bad, &non_empty).is_empty());
    }
}

/// Scanning `.init_array`/`.fini_array` in `pointer_slots` does not leak
/// constructor/destructor function pointers into `string_uses` or `data_uses`,
/// and `pointer_width` pairs directly with `pointer_slots` on a loaded program.
#[test]
fn string_uses_and_data_uses_are_unaffected_by_init_and_fini_arrays() {
    let root = repo_root();
    let spec_roots = vec![root.join("specs").to_str().unwrap().to_string()];
    let bin = fixture_path("xreffp_arm_le32");
    let data = std::fs::read(&bin).unwrap();
    let file = object::File::parse(&*data).unwrap();
    let mut prog = bootstrap_from_object(bin.to_str().expect("UTF-8 fixture path"), "", &spec_roots)
        .expect("bootstrap xreffp_arm_le32 with built processor specs");
    prog.commit_pending_analysis().expect("analysis commit");

    let view = ObjectView::new(&file);
    let width = pointer_width(&view, prog.arch());
    assert_eq!(width, 4);
    assert_eq!(
        pointer_slots(&view, width, &BTreeSet::from([0x1_0518, 0x1_04d4])),
        BTreeMap::from([(0x1_04d4, vec![0x2_2f3c]), (0x1_0518, vec![0x2_2f38])])
    );

    // "hello\0" at 0x10648 is a real .rodata string; 0x10518 and 0x104d4 are the
    // .text targets held in .init_array (0x22f38) and .fini_array (0x22f3c).
    let uses = string_uses(&prog, &file, &[(0x1_0648, 6), (0x1_0518, 4), (0x1_04d4, 4)]);
    assert!(!uses[0].is_empty(), "expected direct/indirect uses of \"hello\"");
    assert!(
        uses[0].iter().all(|u| !matches!(u.via, Some((0x2_2f38 | 0x2_2f3c, _)))),
        "init/fini slots must not appear as string uses of \"hello\": {:?}",
        uses[0]
    );
    assert!(
        uses[1].is_empty() && uses[2].is_empty(),
        "init/fini targets in .text must not gain string uses: {uses:?}"
    );

    let duses = data_uses(&prog, &file, 0x1_0648, 0x1_064e, &[0x1_0648]);
    assert!(!duses.is_empty(), "expected data_uses for \"hello\"");
    assert!(
        duses.iter().all(|(_, u)| !matches!(u.via, Some((0x2_2f38 | 0x2_2f3c, _)))),
        "init/fini slots must not appear in data_uses: {duses:?}"
    );
    assert!(
        data_uses(&prog, &file, 0x1_04d4, 0x1_04d8, &[0x1_04d4]).is_empty()
            && data_uses(&prog, &file, 0x1_0518, 0x1_051c, &[0x1_0518]).is_empty(),
        "init/fini targets in .text must not gain data_uses"
    );
}
