use super::*;

fn insn(addr: u64, len: u32) -> Insn {
    Insn {
        addr,
        len,
        call_count: 0,
        fall_through: Some(addr + u64::from(len)),
        flow: crate::listing::model::FlowType { has_fallthrough: true, ..Default::default() },
        flows: vec![],
        mnemonic: "".into(),
        operands: String::new(),
        pcode: None,
    }
}

fn points(resumption: &Resumption, addr: u64, len: u32) -> Result<Vec<u64>, &'static str> {
    let mut out = Vec::new();
    resumption.points(addr, &insn(addr, len), &mut out).map(|()| out)
}

#[test]
fn a_stab_visits_every_interval_holding_the_point() {
    let spans = Spans::new(vec![(0x10, 0x100, 'a'), (0x20, 0x30, 'b'), (0x40, 0x50, 'c'), (0x60, 0x60, 'd')]);
    let hits = |addr| {
        let mut out = Vec::new();
        spans.stab(addr, |&c| out.push(c));
        out.sort_unstable();
        out
    };
    assert_eq!(hits(0x25), vec!['a', 'b']);
    assert_eq!(hits(0x30), vec!['a']);
    assert_eq!(hits(0x45), vec!['a', 'c']);
    assert_eq!(hits(0x60), vec!['a'], "an empty interval holds nothing");
    assert!(hits(0x100).is_empty());
    assert!(hits(0x0f).is_empty());
}

fn caught() -> Resumption {
    // A function at 0x1000..0x1040 whose call at 0x1008..0x100d lands at 0x1020.
    let sites = vec![Site { start: 0x1008, end: 0x100d, at: 0x1020, cleanup: false }];
    Resumption::from_regions(
        vec![
            Region { start: 0x1000, end: 0x1040, cover: Cover::Sites(sites) },
            Region { start: 0x1040, end: 0x1080, cover: Cover::Never },
            Region { start: 0x1080, end: 0x10c0, cover: Cover::Unknown("no table") },
        ],
        vec![],
        None,
    )
}

#[test]
fn a_call_in_a_site_resumes_at_its_landing_pad() {
    assert_eq!(points(&caught(), 0x1008, 5), Ok(vec![0x1020]));
}

#[test]
fn the_return_address_less_one_is_looked_up_too() {
    // A call that starts before the site and ends inside it (`ip - 1` is in the site).
    assert_eq!(points(&caught(), 0x1004, 5), Ok(vec![0x1020]));
    assert_eq!(points(&caught(), 0x1000, 4), Ok(vec![]));
}

#[test]
fn a_range_without_sites_resumes_nothing_and_an_unknown_one_is_refused() {
    assert_eq!(points(&caught(), 0x1048, 5), Ok(vec![]));
    assert_eq!(points(&caught(), 0x1088, 5), Err("no table"));
}

#[test]
fn an_uncovered_address_takes_the_tables_answer() {
    assert_eq!(points(&caught(), 0x2000, 5), Ok(vec![]));
    let partial = Resumption::from_regions(vec![], vec![], Some("partial"));
    assert_eq!(points(&partial, 0x2000, 5), Err("partial"));
}

#[test]
fn extra_sites_add_points_where_no_table_covers() {
    let go = Resumption::from_regions(vec![], vec![Site { start: 0x3000, end: 0x3100, at: 0x30f0, cleanup: false }], None);
    assert_eq!(points(&go, 0x3010, 5), Ok(vec![0x30f0]));
    assert_eq!(points(&go, 0x3100, 5), Ok(vec![]));
}

#[test]
fn an_image_wide_refusal_wins() {
    let mut refused = caught();
    refused.everywhere = Some("sjlj");
    assert_eq!(points(&refused, 0x1048, 5), Err("sjlj"));
}

#[test]
fn names_drop_import_prefixes_underscores_and_stdcall_suffixes() {
    assert_eq!(normalize("__imp___C_specific_handler"), "C_specific_handler");
    assert_eq!(normalize("__CxxFrameHandler3"), "CxxFrameHandler3");
    assert_eq!(normalize("__SEH_prolog4@8"), "SEH_prolog4");
    assert_eq!(normalize("_Unwind_SjLj_Register"), "Unwind_SjLj_Register");
    assert_eq!(normalize("name@"), "name@");
    assert_eq!(normalize("@4"), "@4");
}

/// One FDE over most of the address space beside many small ones: a point in
/// a small one finds both, and past the cap of nested ranges the tables are
/// refused as a whole instead of costing every query a walk over all of them.
#[test]
fn nested_ranges_are_found_and_a_deep_stack_is_refused() {
    let never = |start, end| Region { start, end, cover: Cover::Never };
    let mut regions: Vec<Region> = (0..4096u64).map(|i| never(0x1000 + 0x10 * i, 0x1008 + 0x10 * i)).collect();
    regions.push(never(0x1000, 1 << 62));
    let sites = vec![Site { start: 0x2000, end: 0x2008, at: 0x2010, cleanup: false }];
    regions.push(Region { start: 0x2000, end: 0x2008, cover: Cover::Sites(sites) });
    let resumption = Resumption::from_regions(regions, vec![], None);
    assert_eq!(points(&resumption, 0x2004, 1), Ok(vec![0x2010]));
    assert_eq!(points(&resumption, 0x1004, 1), Ok(vec![]));

    let stack = |depth: u64| {
        let regions = (0..depth).map(|i| never(0x1000 - i, 0x1010 + i)).collect();
        Resumption::from_regions(regions, vec![], None)
    };
    assert_eq!(points(&stack(u64::from(MAX_DEPTH)), 0x1008, 1), Ok(vec![]));
    assert_eq!(points(&stack(u64::from(MAX_DEPTH) + 1), 0x1008, 1), Err(TOO_DEEP));
}

/// Every FDE naming one LSDA reads it again: each record read counts against
/// the image's budget, call sites without a landing pad included, so the work
/// stops at [`mem::MAX_RECORDS`] records.
#[test]
fn entries_that_share_one_lsda_stop_at_the_record_budget() {
    // 2048 records of 4 bytes: the table's length fits a two-byte uleb128.
    let records = 2048usize;
    let table_len = 4 * records;
    let mut lsda = vec![0xff, 0xff, 0x01];
    lsda.extend([(table_len & 0x7f) as u8 | 0x80, ((table_len >> 7) & 0x7f) as u8]);
    for _ in 0..records {
        lsda.extend([0x00, 0x01, 0x00, 0x00]);
    }
    let mem = mem::Mem::from_spans(vec![(0x9000, &lsda[..])]);
    let rounds = mem::MAX_RECORDS / records;
    for _ in 0..rounds {
        assert_eq!(ehframe::lsda_cover(&mem, 0x9000, (0x1000, 0x40), 8, true), Cover::Never);
    }
    assert_eq!(ehframe::lsda_cover(&mem, 0x9000, (0x1000, 0x40), 8, true), Cover::Unknown(TOO_MANY));
    assert_eq!(ehframe::lsda_cover(&mem, 0x9000, (0x1000, 0x40), 8, true), Cover::Unknown(TOO_MANY));
}

/// A table the parse refuses at its last record was read whole: its records
/// count, or every entry naming it parses it again for free.
#[test]
fn an_lsda_refused_at_its_last_record_still_spends_the_budget() {
    let records = 2048usize;
    let table_len = 4 * records;
    let mut lsda = vec![0xff, 0xff, 0x01];
    lsda.extend([(table_len & 0x7f) as u8 | 0x80, ((table_len >> 7) & 0x7f) as u8]);
    for _ in 0..records - 1 {
        lsda.extend([0x00, 0x01, 0x00, 0x00]);
    }
    // The last call site runs to 0x7f, past the 0x40-byte function.
    lsda.extend([0x00, 0x7f, 0x00, 0x00]);
    let mem = mem::Mem::from_spans(vec![(0x9000, &lsda[..])]);
    for _ in 0..mem::MAX_RECORDS / records {
        let cover = ehframe::lsda_cover(&mem, 0x9000, (0x1000, 0x40), 8, true);
        assert!(matches!(cover, Cover::Unknown(reason) if reason != TOO_MANY), "{cover:?}");
    }
    assert_eq!(ehframe::lsda_cover(&mem, 0x9000, (0x1000, 0x40), 8, true), Cover::Unknown(TOO_MANY));
}

/// The landing-pad fixture with its section table cleared and its
/// `PT_GNU_EH_FRAME` made `PT_NULL`, as `gcc -static` links and a section
/// strip leaves it: the FDEs are still mapped, but nothing names them.
fn section_stripped(mut bytes: Vec<u8>) -> Vec<u8> {
    let u16_at = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]) as usize;
    let phoff = u64::from_le_bytes(bytes[0x20..0x28].try_into().unwrap()) as usize;
    let (phentsize, phnum) = (u16_at(&bytes, 0x36), u16_at(&bytes, 0x38));
    bytes[0x28..0x30].fill(0);
    bytes[0x3c..0x40].fill(0);
    for i in 0..phnum {
        let at = phoff + i * phentsize;
        if bytes[at..at + 4] == 0x6474_e550u32.to_le_bytes() {
            bytes[at..at + 4].fill(0);
        }
    }
    bytes
}

#[test]
fn an_elf_whose_eh_frame_cannot_be_located_is_refused() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/noreturn_landingpad_x86_64");
    let original = std::fs::read(&path).unwrap();
    let read = |bytes: &[u8]| {
        let file = object::File::parse(bytes).unwrap();
        let mem = mem::Mem::new(&file);
        let mut regions = Vec::new();
        let (frame, uncovered) = eh_frame(&file, &mem, 8, true, &mut regions);
        (frame.is_some(), uncovered, Resumption::from_regions(regions, vec![], uncovered))
    };
    // `caught` calls `raise_code` at 0x4010b1, whose throw lands on the catch
    // block at 0x4010b6.
    let (found, uncovered, resumption) = read(&original);
    assert!(found);
    assert_eq!(uncovered, None);
    assert_eq!(points(&resumption, 0x4010b1, 5), Ok(vec![0x4010b6]));
    let (found, uncovered, resumption) = read(&section_stripped(original));
    assert!(!found);
    assert_eq!(uncovered, Some(ehframe::UNLOCATED));
    assert_eq!(points(&resumption, 0x4010b1, 5), Err(ehframe::UNLOCATED));
}

/// The landing-pad fixture with `.eh_frame`'s section address cleared, so
/// only `PT_GNU_EH_FRAME` names the table, and the `.eh_frame_hdr` it points at
/// made unreadable (version 2): the image names a table kuna cannot read, which
/// refuses, not "no FDE".
#[test]
fn an_eh_frame_header_that_does_not_read_is_refused() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/noreturn_landingpad_x86_64");
    let mut bytes = std::fs::read(&path).unwrap();
    let (frame_index, hdr_offset) = {
        let file = object::File::parse(&bytes[..]).unwrap();
        let hdr = file.section_by_name(".eh_frame_hdr").unwrap();
        (file.section_by_name(".eh_frame").unwrap().index().0, hdr.file_range().unwrap().0 as usize)
    };
    // ELF64: e_shoff at 0x28, 64-byte section headers, sh_addr at +0x10.
    let at = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap()) as usize + 64 * frame_index + 0x10;
    bytes[at..at + 8].fill(0);
    bytes[hdr_offset] = 2;
    let file = object::File::parse(&bytes[..]).unwrap();
    let mem = mem::Mem::new(&file);
    let mut regions = Vec::new();
    let (frame, uncovered) = eh_frame(&file, &mem, 8, true, &mut regions);
    assert!(frame.is_none());
    assert_eq!(uncovered, Some(ehframe::UNREADABLE));
    assert_eq!(points(&Resumption::from_regions(regions, vec![], uncovered), 0x4010b1, 5), Err(ehframe::UNREADABLE));
}

/// The landing-pad fixture with its `.eh_frame` section header pointing past
/// the end of the file: `PT_GNU_EH_FRAME` still names the FDEs the unwinder
/// reads, so a section kuna cannot read is a refusal, not "no FDE".
#[test]
fn an_eh_frame_section_whose_bytes_cannot_be_read_is_refused() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/noreturn_landingpad_x86_64");
    let mut bytes = std::fs::read(&path).unwrap();
    let index = object::File::parse(&bytes[..]).unwrap().section_by_name(".eh_frame").unwrap().index().0;
    // ELF64: e_shoff at 0x28, 64-byte section headers, sh_offset at +0x18.
    let at = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap()) as usize + 64 * index + 0x18;
    bytes[at..at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    let file = object::File::parse(&bytes[..]).unwrap();
    let mem = mem::Mem::new(&file);
    let mut regions = Vec::new();
    let (frame, uncovered) = eh_frame(&file, &mem, 8, true, &mut regions);
    assert!(frame.is_none());
    assert_eq!(uncovered, Some(ehframe::UNREADABLE));
    // `caught`'s call at 0x4010b1 resumes at 0x4010b6 when the section is read.
    let resumption = Resumption::from_regions(regions, vec![], uncovered);
    assert_eq!(points(&resumption, 0x4010b1, 5), Err(ehframe::UNREADABLE));
}

/// Stripping a PE takes the string table that holds `.eh_frame`'s whole name and
/// leaves `.eh_fram` in the section header: the FDEs are the same.
#[test]
fn a_stripped_pe_keeps_its_eh_frame_under_a_cut_name() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dwarfpop_settle_pe_i386.exe");
    let mut bytes = std::fs::read(&path).unwrap();
    let read = |bytes: &[u8]| {
        let file = object::File::parse(bytes).unwrap();
        let mut regions = Vec::new();
        eh_frame(&file, &mem::Mem::new(&file), 4, true, &mut regions);
        regions
    };
    let whole = read(&bytes);
    assert!(!whole.is_empty());
    let index = object::File::parse(&bytes[..]).unwrap().section_by_name(".eh_frame").unwrap().index().0;
    // The section headers follow the PE signature, the COFF header and the optional header.
    let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    let optional = u16::from_le_bytes(bytes[pe + 20..pe + 22].try_into().unwrap()) as usize;
    let at = pe + 24 + optional + 40 * (index - 1);
    assert_eq!(bytes[at], b'/');
    bytes[at..at + 8].copy_from_slice(b".eh_fram");
    assert_eq!(read(&bytes), whole);
}

/// A Go image stripped of its build info, and one whose function table's section
/// has another name as well, are still read as Go.
#[test]
fn a_go_image_is_known_by_its_function_table() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/go116_stackabi_x86_64");
    let mut bytes = std::fs::read(&path).unwrap();
    for name in ["\0.go.buildinfo\0", "\0.gopclntab\0"] {
        let at = bytes.windows(name.len()).rposition(|window| window == name.as_bytes()).unwrap();
        bytes[at + 2] = b'x';
        let file = object::File::parse(&bytes[..]).unwrap();
        assert!(is_go(&file, &bytes), "{name}");
    }
    let file = object::File::parse(&bytes[..]).unwrap();
    assert_ne!(crate::sourcelang::detect_compiler(&file, &bytes), crate::sourcelang::Compiler::Go);
    assert!(crate::pclntab::recovery_points(&file).is_some());
    let other = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/noreturn_landingpad_x86_64");
    let other = std::fs::read(&other).unwrap();
    assert!(!is_go(&object::File::parse(&other[..]).unwrap(), &other));
}

/// Once the tables have spent the record budget the whole image is refused: a
/// table read whole before the limit stands beside tables that were not read,
/// so its sites are not trusted either.
#[test]
fn a_spent_record_budget_refuses_the_whole_image() {
    // One call site [0x1004, 0x1009) of the function at 0x1000 lands at 0x1020.
    let lsda = [0xff, 0xff, 0x01, 0x04, 0x04, 0x05, 0x20, 0x01];
    let read = |mem: &mem::Mem| {
        let cover = ehframe::lsda_cover(mem, 0x9000, (0x1000, 0x40), 8, true);
        vec![Region { start: 0x1000, end: 0x1040, cover }]
    };
    let mem = mem::Mem::from_spans(vec![(0x9000, &lsda[..])]);
    let regions = read(&mem);
    assert_eq!(points(&Tables { regions, ..Tables::default() }.finish(&mem), 0x1004, 5), Ok(vec![0x1020]));
    // The same table, read before the records of later tables spend the budget.
    let mem = mem::Mem::from_spans(vec![(0x9000, &lsda[..])]);
    let regions = read(&mem);
    assert!(!mem.spend(mem::MAX_RECORDS));
    assert_eq!(points(&Tables { regions, ..Tables::default() }.finish(&mem), 0x1004, 5), Err(TOO_MANY));
}

/// A compact-unwind table its reader rejects is the table the unwinder reads,
/// so no address of the image is known, one an FDE without an LSDA covers
/// included: that FDE's "no landing pad" is not the answer. Four page headers
/// that name one entry array is such a table.
#[test]
fn a_rejected_unwind_table_refuses_an_address_an_fde_covers() {
    let mem = mem::Mem::default();
    let fde = || vec![Region { start: 0x1000, end: 0x1040, cover: Cover::Never }];
    assert_eq!(points(&Tables { regions: fde(), ..Tables::default() }.finish(&mem), 0x1008, 5), Ok(vec![]));
    let rejected = unwindinfo::entries(&unwindinfo::shared_entry_arrays(), 0).unwrap_err();
    let mut tables = Tables { regions: fde(), ..Tables::default() };
    tables.refuse(rejected);
    assert_eq!(points(&tables.finish(&mem), 0x1008, 5), Err(rejected));
}

/// The LSDA reader charges a record before it decodes it: with the budget spent,
/// a table whose first record is malformed answers `TOO_MANY`, not the
/// `UNDECODED` its decode would give.
#[test]
fn a_record_is_charged_before_it_is_decoded() {
    // A valid header (lpStart and types omitted, uleb128 call sites, 3 bytes of
    // table), then a record cut short: its last uleb128 never ends.
    let lsda = [0xff, 0xff, 0x01, 0x03, 0x00, 0x01, 0x80];
    assert_eq!(lsda::call_sites(&lsda, 0x9000, (0x1000, 0x40), 8, true), Err(lsda::UNDECODED));
    assert_eq!(lsda::call_sites_counted(&lsda, 0x9000, (0x1000, 0x40), 8, true, &mut || false), Err(TOO_MANY));
}

/// `build()`'s routing, on a real image: the first `.pdata` record of
/// `msvc_rtti_x64.exe` made to end where it begins does not parse, and that
/// rejection refuses an address an FDE region covers.
#[test]
fn a_rejected_pdata_refuses_an_address_an_fde_covers() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/msvc_rtti_x64.exe");
    let mut bytes = std::fs::read(&path).unwrap();
    let at = {
        let file = object::File::parse(&bytes[..]).unwrap();
        let object::File::Pe64(pe) = &file else { panic!("a PE32+ image") };
        let dir = pe.data_directories().get(object::pe::IMAGE_DIRECTORY_ENTRY_EXCEPTION).unwrap();
        dir.file_range(&pe.section_table()).unwrap().0 as usize
    };
    bytes.copy_within(at..at + 4, at + 4);
    let file = object::File::parse(&bytes[..]).unwrap();
    let mem = mem::Mem::new(&file);
    let fde = Region { start: 0x1_4000_1000, end: 0x1_4000_1040, cover: Cover::Never };
    let mut tables = Tables { regions: vec![fde], ..Tables::default() };
    assert!(!platform(&file, &bytes, &mem, &Names::empty(), None, (8, true), &mut tables));
    assert!(points(&tables.finish(&mem), 0x1_4000_1008, 5).is_err());
}
