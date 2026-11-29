//! A headerless firmware image loads from a memory map: byte-backed flash
//! regions beside zero-filled RAM and peripheral blocks. Flash constants fold,
//! RAM stays memory whose contents are unknown, and every peripheral access is
//! kept.

use std::path::PathBuf;

use kuna_console::decompile_step::{decompile_one, DecompileSeed};
use kuna_console::engine::{
    language_database, ArmIsa, Bootstrap, ConsoleProgram, LoadEntry, LoadMap, LoadRegion,
};
use kuna_console::inspect::section_rows;
use kuna_decomp::decompile_drive::print_c;
use kuna_decomp::kuna_loadoptions::{environment_fallbacks, LoadOptions};
use kuna_decomp::kuna_memoryspecs::SpecRoot;
use kuna_decomp::userop::{BUILTIN_VOLATILE_READ, BUILTIN_VOLATILE_WRITE};
use kuna_num::opcodes::OpCode;
use kuna_sleigh::loadimage::section_flags;

const TARGET: &str = "ARM:LE:32:Cortex";
const FLASH: u64 = 0x0800_0000;
const FLASH2: u64 = 0x0801_0000;
const SRAM: u64 = 0x2000_0000;
const ROM: u64 = 0x3000_0000;
const PERIPH: u64 = 0x4000_0000;

fn specs() -> [SpecRoot; 1] {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    [root.join("specs").into()]
}

/// Thumb `bl` from `from` to `to`, as two halfwords.
fn bl(from: u64, to: u64) -> [u16; 2] {
    let offset = (to as i64 - (from as i64 + 4)) as u32;
    let s = (offset >> 24) & 1;
    let j1 = (!(offset >> 23) & 1) ^ s;
    let j2 = (!(offset >> 22) & 1) ^ s;
    let hi = 0xf000 | (s << 10) | ((offset >> 12) & 0x3ff);
    let lo = 0xd000 | (j1 << 13) | (j2 << 11) | ((offset >> 1) & 0x7ff);
    [hi as u16, lo as u16]
}

/// The flash image: Thumb functions, each followed by its literal pool.
fn flash() -> Vec<u8> {
    let mut words: Vec<u16> = Vec::new();
    let pool = |halves: &mut Vec<u16>, word: u32| {
        halves.push(word as u16);
        halves.push((word >> 16) as u16);
    };
    // 0x00 get_const: ldr r0,[pc,#0]; bx lr; .word 0xcafebabe
    words.extend([0x4800, 0x4770]);
    pool(&mut words, 0xcafe_babe);
    // 0x08 get_ram: ldr r1,[pc,#4]; ldr r0,[r1]; bx lr; nop; .word SRAM+0x10
    words.extend([0x4901, 0x6808, 0x4770, 0xbf00]);
    pool(&mut words, (SRAM + 0x10) as u32);
    // 0x14 get_rom: the same load from the zero-filled `r` region
    words.extend([0x4901, 0x6808, 0x4770, 0xbf00]);
    pool(&mut words, ROM as u32);
    // 0x20 uart_put: ldr r1,[pc,#8]; movs r0,#0x41; str r0,[r1,#4]; movs r0,#0x42; str r0,[r1,#4]; bx lr
    words.extend([0x4902, 0x2041, 0x6048, 0x2042, 0x6048, 0x4770]);
    pool(&mut words, PERIPH as u32);
    // 0x30 wait_ready: ldr r1,[pc,#8]; loop: ldr r0,[r1]; lsls r0,r0,#31; bpl loop; bx lr; nop
    words.extend([0x4902, 0x6808, 0x07c0, 0xd5fc, 0x4770, 0xbf00]);
    pool(&mut words, PERIPH as u32);
    // 0x40 wait_ram: the same loop over a RAM word
    words.extend([0x4902, 0x6808, 0x07c0, 0xd5fc, 0x4770, 0xbf00]);
    pool(&mut words, (SRAM + 0x20) as u32);
    // 0x50 main: push {r7,lr}; bl helper; pop {r7,pc}
    words.push(0xb580);
    words.extend(bl(FLASH + 0x52, FLASH + 0x60));
    words.push(0xbd80);
    words.resize(0x30, 0xbf00);
    // 0x60 helper: movs r0,#7; bx lr
    words.extend([0x2007, 0x4770]);
    words.iter().flat_map(|half| half.to_le_bytes()).collect()
}

fn entry(offset: u64, name: &str) -> LoadEntry {
    LoadEntry::new(FLASH + offset + 1).named(name)
}

fn firmware_map() -> LoadMap {
    LoadMap::new()
        .region(LoadRegion::bytes(FLASH, flash()).executable(true))
        .region(LoadRegion::zero_filled(SRAM, 0x1000))
        .region(LoadRegion::zero_filled(ROM, 0x100).writable(false))
        .region(LoadRegion::zero_filled(PERIPH, 0x1000).volatile(true))
        .entry(entry(0x00, "get_const"))
        .entry(entry(0x08, "get_ram"))
        .entry(entry(0x14, "get_rom"))
        .entry(entry(0x20, "uart_put"))
        .entry(entry(0x30, "wait_ready"))
        .entry(entry(0x40, "wait_ram"))
        .entry(entry(0x50, "main"))
}

fn load(map: &LoadMap) -> Result<ConsoleProgram, String> {
    let options = LoadOptions::default();
    Bootstrap::new(&specs())
        .target(TARGET)
        .arm_isa(Some(ArmIsa::Thumb))
        .options(&options)
        .memory_map("firmware.bin", map)
        .map_err(|e| e.to_string())
}

fn decompile(prog: &mut ConsoleProgram, func: &str) -> String {
    let entry = prog
        .find_entry_by_name(func)
        .unwrap_or_else(|| panic!("{func} is a function"));
    let seed = DecompileSeed::plain(&[], &[]);
    let fd = decompile_one(prog.arch_mut(), &entry.name, entry.addr.clone(), 0, &seed, &[])
        .result
        .expect("decompile succeeds");
    print_c(prog.arch_mut(), &fd)
}

fn loaded() -> ConsoleProgram {
    let mut prog = load(&firmware_map()).expect("bootstrap the memory map");
    prog.commit_pending_analysis()
        .expect("analysis commit succeeds");
    prog
}

/// Each volatile access the decompiled function keeps, as `(instruction
/// address, written, device address)`.
fn volatile_accesses(prog: &mut ConsoleProgram, func: &str) -> Vec<(u64, bool, u64)> {
    let entry = prog
        .find_entry_by_name(func)
        .unwrap_or_else(|| panic!("{func} is a function"));
    let seed = DecompileSeed::plain(&[], &[]);
    let fd = decompile_one(prog.arch_mut(), &entry.name, entry.addr.clone(), 0, &seed, &[])
        .result
        .expect("decompile succeeds");
    let mut out = Vec::new();
    for id in fd.obank().iter_alive() {
        let op = fd.obank().get(id).unwrap();
        if op.code() != OpCode::CPUI_CALLOTHER || op.num_input() < 2 {
            continue;
        }
        let index = fd.vbank().get(op.get_in(0).unwrap()).unwrap();
        let written = match index.get_offset() as u32 {
            BUILTIN_VOLATILE_READ => false,
            BUILTIN_VOLATILE_WRITE => true,
            _ => continue,
        };
        let device = fd.vbank().get(op.get_in(1).unwrap()).unwrap().get_offset();
        out.push((op.get_addr().get_offset(), written, device));
    }
    out.sort_unstable();
    out
}

#[test]
fn reads_backed_bytes_and_zero_fill() {
    let prog = loaded();
    assert_eq!(
        prog.read_bytes(FLASH + 4, 4),
        Some(vec![0xbe, 0xba, 0xfe, 0xca])
    );
    for zero in [SRAM, ROM + 0xfc, PERIPH + 4] {
        assert_eq!(prog.read_bytes(zero, 4), Some(vec![0; 4]), "0x{zero:x}");
    }
    assert_eq!(prog.read_bytes(0x1000_0000, 4), None);
    let sections = prog.sections();
    assert_eq!(sections.len(), 4);
    let code: Vec<u64> = sections
        .iter()
        .filter(|(_, _, flags)| flags & section_flags::CODE != 0)
        .map(|&(address, _, _)| address)
        .collect();
    assert_eq!(code, vec![FLASH]);
}

#[test]
fn loads_multiple_independent_byte_regions() {
    // Second bank at FLASH2: `movs r0, #42; bx lr`
    let bank2: [u8; 4] = [0x2a, 0x20, 0x70, 0x47];
    let map = firmware_map()
        .region(LoadRegion::bytes(FLASH2, bank2).executable(true))
        .entry(LoadEntry::new(FLASH2 | 1).named("answer"));
    let mut prog = load(&map).expect("load multi-region map");
    prog.commit_pending_analysis().unwrap();
    assert!(decompile(&mut prog, "get_const").contains("return 0xcafebabe;"));
    assert!(decompile(&mut prog, "answer").contains("return 0x2a;"));
}

#[test]
fn a_literal_pool_load_from_flash_folds_to_its_constant() {
    let mut prog = loaded();
    let c = decompile(&mut prog, "get_const");
    assert!(c.contains("return 0xcafebabe;"), "{c}");
}

#[test]
fn a_ram_global_stays_a_global() {
    let mut prog = loaded();
    let c = decompile(&mut prog, "get_ram");
    assert!(c.contains("return dat_20000010;"), "{c}");
}

#[test]
fn a_load_from_a_zero_filled_read_only_region_is_not_folded() {
    let mut prog = loaded();
    let c = decompile(&mut prog, "get_rom");
    assert!(c.contains("return dat_30000000;"), "{c}");
}

#[test]
fn both_stores_to_the_peripheral_region_survive() {
    let mut prog = loaded();
    let c = decompile(&mut prog, "uart_put");
    assert!(c.contains("0x41") && c.contains("0x42"), "{c}");
    let writes: Vec<u64> = volatile_accesses(&mut prog, "uart_put")
        .into_iter()
        .filter(|&(_, written, _)| written)
        .map(|(_, _, device)| device)
        .collect();
    assert_eq!(writes, vec![PERIPH + 4, PERIPH + 4]);
}

#[test]
fn a_polling_loop_reads_the_peripheral_on_every_pass() {
    let mut prog = loaded();
    let c = decompile(&mut prog, "wait_ready");
    assert!(
        c.lines()
            .any(|line| line.contains("while") && line.contains("dat_40000000")),
        "the loop condition does not read the status register:\n{c}"
    );
    let looped = FLASH + 0x32..FLASH + 0x38;
    let reads = volatile_accesses(&mut prog, "wait_ready");
    assert!(
        reads
            .iter()
            .any(|&(at, written, device)| !written && device == PERIPH && looped.contains(&at)),
        "no volatile read of the status register inside the loop: {reads:x?}"
    );
    assert_eq!(volatile_accesses(&mut prog, "wait_ram"), vec![]);
}

#[test]
fn entries_keep_their_names_and_seed_discovery() {
    let mut prog = loaded();
    let main = prog.find_entry_by_name("main").expect("named entry");
    assert_eq!(main.addr.get_offset(), FLASH + 0x50);
    assert!(
        prog.find_entry_at(FLASH + 0x60).is_some(),
        "the callee of main is discovered"
    );
    let c = decompile(&mut prog, "main");
    assert!(c.contains("sub_8000060()"), "{c}");
}

#[test]
fn refuses_maps_that_cannot_load() {
    let len = flash().len() as u64;
    let mut overlap = firmware_map();
    overlap.regions[1].address = FLASH + len - 4;
    let empty = firmware_map().region(LoadRegion::bytes(FLASH2, []));
    let outside = firmware_map().entry(LoadEntry::new(SRAM + 1));
    for (map, expected) in [
        (overlap, "overlap"),
        (empty, "is empty"),
        (outside, "outside every executable region"),
    ] {
        let err = match load(&map) {
            Ok(_) => panic!("loaded a map that should say {expected:?}"),
            Err(err) => err,
        };
        assert!(err.contains(expected), "{err:?} does not say {expected:?}");
    }
}

#[test]
fn an_explicit_load_never_reads_the_environment() {
    std::thread::spawn(|| {
        let before = environment_fallbacks();
        let mut prog = loaded();
        let c = decompile(&mut prog, "get_const");
        assert!(c.contains("0xcafebabe"), "{c}");
        assert_eq!(environment_fallbacks(), before);
    })
    .join()
    .unwrap();
}

#[test]
fn a_language_database_loads_the_same_program() {
    let db = language_database(&specs()).expect("scan specs");
    let options = LoadOptions::default();
    let mut prog = Bootstrap::new(&db)
        .target(TARGET)
        .arm_isa(Some(ArmIsa::Thumb))
        .options(&options)
        .memory_map("firmware.bin", &firmware_map())
        .expect("bootstrap over the database");
    prog.commit_pending_analysis().unwrap();
    let mut scanned = loaded();
    for func in ["get_const", "uart_put", "wait_ready"] {
        assert_eq!(decompile(&mut prog, func), decompile(&mut scanned, func));
    }
}

#[test]
fn sanitizes_entry_names_on_commit() {
    let map = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, flash()).executable(true))
        .entry(entry(0x00, "get_const\n//bad"));
    let mut prog = load(&map).expect("bootstrap");
    prog.commit_pending_analysis().expect("commit");
    let found = prog.find_entry_at(FLASH).expect("entry installed");
    assert!(!found.name.contains('\n'), "{:?}", found.name);
    assert!(!found.name.contains("//"), "{:?}", found.name);
    let c = decompile(&mut prog, &found.name);
    assert!(c.contains("return 0xcafebabe;"), "{c}");

    // Two distinct raw names that collapse to the same sanitized symbol fail at commit.
    let dup = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, flash()).executable(true))
        .entry(entry(0x00, "foo\nbar"))
        .entry(entry(0x08, "foo_x0abar"));
    let mut dup_prog = load(&dup).expect("bootstrap");
    let err = dup_prog.commit_pending_analysis().unwrap_err().to_string();
    assert!(err.contains("both sanitize to"), "{err}");

    // An explicit name matching another entry's default generated name
    // keeps its name while the unnamed entry is disambiguated.
    let code_space = prog.arch().manage().get_default_code_space().unwrap().clone();
    let default_second =
        prog.arch().name_function(&kuna_base::address::Address::new(code_space, FLASH + 0x08));
    let collision = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, flash()).executable(true))
        .entry(entry(0x00, &default_second))
        .entry(LoadEntry::new((FLASH + 0x08) | 1));
    let mut col_prog = load(&collision).expect("bootstrap");
    col_prog.commit_pending_analysis().expect("commit");
    assert_eq!(col_prog.find_entry_at(FLASH).unwrap().name, default_second);
    let second = col_prog.find_entry_at(FLASH + 0x08).unwrap();
    assert_eq!(second.name, format!("{default_second}_2"));
}

#[test]
fn a_writable_byte_backed_region_does_not_fold_and_section_rows_reflect_permissions() {
    const DATA: u64 = 0x2001_0000;
    // `get_data`: ldr r1,[pc,#4]; ldr r0,[r1]; bx lr; nop; .word DATA
    let mut code = Vec::new();
    for half in [0x4901u16, 0x6808, 0x4770, 0xbf00] {
        code.extend(half.to_le_bytes());
    }
    code.extend((DATA as u32).to_le_bytes());

    let map = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, code).executable(true))
        .region(LoadRegion::zero_filled(SRAM, 0x1000))
        .region(LoadRegion::bytes(DATA, 0x1234_5678u32.to_le_bytes()).writable(true))
        .region(LoadRegion::zero_filled(ROM, 0x100).writable(false))
        .region(LoadRegion::zero_filled(PERIPH, 0x1000).volatile(true))
        .entry(LoadEntry::new(FLASH | 1).named("get_data"));
    let mut prog = load(&map).expect("bootstrap");
    prog.commit_pending_analysis().expect("commit");

    let c = decompile(&mut prog, "get_data");
    assert!(
        c.contains("dat_20010000") && !c.contains("0x12345678"),
        "writable initialized data must not fold:\n{c}"
    );

    let rows: Vec<(u64, bool, bool)> = section_rows(&prog)
        .into_iter()
        .map(|row| (row.address, row.executable, row.writable))
        .collect();
    assert_eq!(
        rows,
        vec![
            (FLASH, true, false),
            (SRAM, false, true),
            (DATA, false, true),
            (ROM, false, false),
            (PERIPH, false, true),
        ]
    );
}

#[test]
fn top_of_32_bit_address_space_regions_load_as_volatile_and_readonly() {
    const PPB: u64 = 0xe000_0000;
    const PPB_SIZE: u64 = 0x2000_0000; // ends at 0xffff_ffff inclusive
    const TOP_RO: u64 = 0xffff_fffc;
    // `read_ppb`: ldr r1,[pc,#4]; ldr r0,[r1]; bx lr; nop; .word PPB
    let mut code = Vec::new();
    for half in [0x4901u16, 0x6808, 0x4770, 0xbf00] {
        code.extend(half.to_le_bytes());
    }
    code.extend((PPB as u32).to_le_bytes());

    let volatile_top = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, code.clone()).executable(true))
        .region(LoadRegion::zero_filled(PPB, PPB_SIZE).volatile(true))
        .entry(LoadEntry::new(FLASH | 1).named("read_ppb"));
    let mut prog = load(&volatile_top).expect("bootstrap volatile region at u32::MAX");
    prog.commit_pending_analysis().expect("commit");
    assert_eq!(volatile_accesses(&mut prog, "read_ppb"), vec![(FLASH + 2, false, PPB)]);

    // `read_top`: ldr r1,[pc,#4]; ldr r0,[r1]; bx lr; nop; .word TOP_RO
    let mut ro_code = Vec::new();
    for half in [0x4901u16, 0x6808, 0x4770, 0xbf00] {
        ro_code.extend(half.to_le_bytes());
    }
    ro_code.extend((TOP_RO as u32).to_le_bytes());
    let ro_top = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, ro_code).executable(true))
        .region(LoadRegion::bytes(TOP_RO, 0xdead_beefu32.to_le_bytes()))
        .entry(LoadEntry::new(FLASH | 1).named("read_top"));
    let mut prog = load(&ro_top).expect("bootstrap readonly region at u32::MAX");
    prog.commit_pending_analysis().expect("commit");
    assert_eq!(prog.read_bytes(TOP_RO, 4), Some(vec![0xef, 0xbe, 0xad, 0xde]));
    prog.arch_mut().readonlypropagate = true;
    let c = decompile(&mut prog, "read_top");
    assert!(c.contains("0xdeadbeef"), "readonly region at u32::MAX did not fold:\n{c}");
}

#[test]
fn large_executable_zero_filled_region_is_not_swept_by_raw_discovery() {
    const SDRAM: u64 = 0x2000_0000;
    const SDRAM_SIZE: u64 = 16 * 1024 * 1024;
    // `main`: bx lr
    let map = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, 0x4770u16.to_le_bytes()).executable(true))
        .region(LoadRegion::zero_filled(SDRAM, SDRAM_SIZE).writable(true).executable(true))
        .entry(LoadEntry::new(FLASH | 1).named("main"))
        .entry(LoadEntry::new(SDRAM | 1).named("ramfunc"));

    let mut prog = load(&map).expect("bootstrap map with 16 MiB RWX zero-filled SDRAM");
    prog.commit_pending_analysis().expect("commit");

    let entries: Vec<(String, u64)> = prog
        .function_entries_canonical()
        .into_iter()
        .map(|entry| (entry.name, entry.addr.get_offset()))
        .collect();
    assert_eq!(
        entries,
        vec![("main".to_string(), FLASH), ("ramfunc".to_string(), SDRAM)]
    );

    let sdram_flags = prog
        .sections()
        .into_iter()
        .find_map(|(addr, size, flags)| (addr == SDRAM && size == SDRAM_SIZE).then_some(flags))
        .expect("SDRAM section");
    assert_ne!(sdram_flags & section_flags::CODE, 0);
    assert_ne!(sdram_flags & section_flags::NOLOAD, 0);
    assert_eq!(sdram_flags & section_flags::READONLY, 0);
}
