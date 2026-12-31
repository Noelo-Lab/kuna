//! A headerless firmware image loads from a memory map: byte-backed flash
//! regions beside zero-filled RAM and peripheral blocks. Flash constants fold,
//! RAM stays memory whose contents are unknown, and every peripheral access is
//! kept.

use std::path::PathBuf;

use kuna_analysis::analyzers::strings::kuna_stringinv::{self, Query, Termination};
use kuna_analysis::kuna_imageview::{ImageRegion, ImageView, ObjectView};
use kuna_analysis::listing::xrefs::{self, XrefKind};
use kuna_console::decompile_step::{decompile_one, DecompileSeed};
use kuna_console::engine::{
    language_database, ArmIsa, Bootstrap, ConsoleProgram, LoadEntry, LoadMap, LoadRegion,
};
use kuna_console::inspect::{data_uses_in, function_xrefs_in, section_rows, string_uses_in};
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

/// `flash()` followed by `get_msg`, which returns the address of a string
/// stored after its literal pool.
const GET_MSG: u64 = 0x64;
const MESSAGE: u64 = 0x6c;
const TEXT: &str = "hello from flash";

fn flash_with_message() -> Vec<u8> {
    let mut bytes = flash();
    assert_eq!(bytes.len() as u64, GET_MSG);
    // ldr r0,[pc,#0]; bx lr; .word FLASH+MESSAGE
    for half in [0x4800u16, 0x4770] {
        bytes.extend(half.to_le_bytes());
    }
    bytes.extend(((FLASH + MESSAGE) as u32).to_le_bytes());
    bytes.extend(TEXT.as_bytes());
    bytes.push(0);
    bytes
}

fn entry(offset: u64, name: &str) -> LoadEntry {
    LoadEntry::new(FLASH + offset + 1).named(name)
}

#[test]
fn zcmt_reads_the_jump_vector_csr_not_a_word_in_the_listing() {
    let map = LoadMap::new()
        .entry(LoadEntry::new(0))
        .region(LoadRegion::bytes(0, [2, 0xa0, 0x82, 0xa0]).executable(true));
    for target in ["RISCV:LE:32:Zcmp", "RISCV:LE:64:Zcmp"] {
        let prog = Bootstrap::new(&specs()).target(target).memory_map("jump", &map).unwrap();
        for (at, mnemonic) in [(0, "cm.jt"), (2, "cm.jalt")] {
            assert_eq!(prog.disassemble_at(at).unwrap().1, mnemonic);
            let mut refs = kuna_console::engine::FixedRefs::default();
            prog.add_fixed_refs_at(at, &mut refs);
            assert!(refs.reads.is_empty(), "{target} {mnemonic}: {:?}", refs.reads);
        }
    }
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

#[test]
fn avr_flash_and_data_at_the_same_byte_offset_are_independent() {
    use kuna_base::address::Address;

    // LDS r24,0x200; RET and LDS r24,0x202; RET, starting at flash word 0x100.
    let flash = [0x80, 0x91, 0, 2, 8, 0x95, 0x80, 0x91, 2, 2, 8, 0x95];
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0x100, flash).executable(true))
        .entry(LoadEntry::new(0x100).named("read_byte"))
        .entry(LoadEntry::new(0x103).named("read_device"))
        .data_region("mem", LoadRegion::bytes(0x200, [0x2a]))
        .data_region("mem", LoadRegion::zero_filled(0x202, 2).volatile(true));
    let mut prog = Bootstrap::new(&specs())
        .target("avr8:LE:16:atmega256")
        .memory_map("avr", &map)
        .unwrap();
    prog.commit_pending_analysis().unwrap();
    let mem = prog.arch().manage().get_space_by_name("mem").unwrap().clone();
    let data = Address::new(mem, 0x200);
    assert_eq!(prog.read_bytes(0x200, flash.len()).unwrap(), flash);
    assert_eq!(prog.read_bytes_at(&data, 1).unwrap(), [0x2a]);
    let view = prog.image_view().unwrap();
    let refs = function_xrefs_in(&prog, &view, 0x200);
    assert!(refs.callers.is_empty(), "{refs:?}");
    let [load] = refs.data_refs.as_slice() else { panic!("{refs:?}") };
    assert_eq!((load.space.as_deref(), load.address, load.kind), (Some("mem"), 0x200, "read"));
    // A zero-filled device is memory too, though the image states no value for it.
    let refs = function_xrefs_in(&prog, &view, 0x206);
    let [load] = refs.data_refs.as_slice() else { panic!("{refs:?}") };
    assert_eq!((load.space.as_deref(), load.address, load.kind), (Some("mem"), 0x202, "read"));
    assert!(prog.read_bytes_at(&data, 2).is_none());
    assert_eq!(prog.sections().len(), 1);
    prog.arch_mut().readonlypropagate = false;
    let c = decompile(&mut prog, "read_byte");
    assert!(!c.contains("0x2a"), "data treated as a flash literal: {c}");
    prog.arch_mut().readonlypropagate = true;
    let c = decompile(&mut prog, "read_byte");
    assert!(c.contains("0x2a"), "{c}");
    assert_eq!(volatile_accesses(&mut prog, "read_device"), [(0x206, false, 0x202)]);
}

#[test]
fn avr_elf_data_access_does_not_name_flash() {
    // ELF32 ET_EXEC with a single RX segment at byte 0x200. No synthetic
    // relocatable layout: the flash entry and the LDS operand must coincide.
    let mut bytes = vec![0u8; 0x100];
    bytes[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
    for (offset, value) in [(16, 2u16), (18, object::elf::EM_AVR), (40, 52), (42, 32), (44, 1)] {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }
    for (offset, value) in [(20, 1u32), (24, 0x200), (28, 52), (52, 1), (56, 0x100),
        (60, 0x200), (64, 0x200), (68, 6), (72, 6), (76, 5), (80, 2)] {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&[0x80, 0x91, 0, 2, 8, 0x95]); // LDS r24,0x200; RET
    let file = object::File::parse(&*bytes).unwrap();
    let prog = Bootstrap::new(&specs()).target("avr8:LE:16:atmega256").object_bytes("read.elf", &bytes).unwrap();
    let arch = prog.arch();
    let index = xrefs::build_in(&ObjectView::new(&file), arch, arch.translate(), &[0x200]);
    assert!(index.is_decoded(0x200) && index.is_decoded(0x204));
    assert!(index.refs_to(0x200).is_empty(), "{:?}", index.refs_to(0x200));
}

#[test]
fn secondary_memory_cannot_hide_an_invalid_region_or_supply_code() {
    let region = LoadRegion::bytes(0x200, [1, 2]);
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0x100, [8, 0x95]).executable(true))
        .entry(LoadEntry::new(0x100));
    let roots = specs();
    let boot = Bootstrap::new(&roots).target("avr8:LE:16:atmega256");
    for space in ["missing", "code", "register"] {
        let bad = map.clone().data_region(space, region.clone());
        assert!(boot.memory_map("avr", &bad).err().unwrap().to_string().contains("not a separate memory"));
    }
    let overlap = map.clone().data_region("mem", region.clone()).data_region("mem", region.clone());
    assert!(boot.memory_map("avr", &overlap).err().unwrap().to_string().contains("overlap"));
    let exec = map.data_region("mem", region.executable(true));
    assert!(boot.memory_map("avr", &exec).err().unwrap().to_string().contains("executable region"));
}

/// The firmware with `get_msg` and its string, `get_msg` an entry.
fn loaded_with_message() -> ConsoleProgram {
    let mut map = firmware_map();
    map.regions[0] = LoadRegion::bytes(FLASH, flash_with_message()).executable(true);
    let map = map.entry(entry(GET_MSG, "get_msg"));
    let mut prog = load(&map).expect("bootstrap the memory map");
    prog.commit_pending_analysis()
        .expect("analysis commit succeeds");
    prog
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
    let no_entry = LoadMap::new().region(LoadRegion::bytes(FLASH, flash()).executable(true));
    for (map, expected) in [
        (no_entry, "at least one entry"),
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
fn the_reference_walk_finds_a_direct_call_in_a_memory_map() {
    let prog = loaded_with_message();
    let view = prog.image_view().expect("a memory-map program has an image view");
    let entries: Vec<u64> = prog
        .function_entries_canonical()
        .iter()
        .map(|e| e.addr.get_offset())
        .collect();
    let seeds = xrefs::discovery_seeds_in(&view, &entries, prog.arch().analysis_funcstart_patterns);
    let index = xrefs::build_in(&view, prog.arch(), prog.arch().translate(), &seeds);
    let calls: Vec<(u64, XrefKind)> = index
        .refs_to(FLASH + 0x60)
        .iter()
        .map(|r| (r.from, r.kind))
        .collect();
    assert_eq!(calls, vec![(FLASH + 0x52, XrefKind::Call)]);
    assert_eq!(index.function_containing(FLASH + 0x52), Some(FLASH + 0x50));
    assert!(index.unread_tables_in(&view, prog.arch(), None).is_empty());
}

#[test]
fn raw_arm_proof_crosses_adjacent_executable_regions() {
    // A32 BLX to FLASH+0x10, BX LR; the Thumb leaf starts with the
    // four-byte MOVW r0,#7, followed by BX LR.
    let mut bytes = [0u8; 0x18];
    bytes[..8].copy_from_slice(&[0x02, 0x00, 0x00, 0xfa, 0x1e, 0xff, 0x2f, 0xe1]);
    bytes[0x10..0x16].copy_from_slice(&[0x40, 0xf2, 0x07, 0x00, 0x70, 0x47]);
    for (split, executable_tail) in [(None, true), (Some(0x12), true), (Some(0x12), false)] {
        let mut map = LoadMap::new()
            .entry(LoadEntry::new(FLASH).named("caller"))
            .entry(LoadEntry::new(FLASH + 0x10).named("leaf"));
        if let Some(at) = split {
            map = map.region(LoadRegion::bytes(FLASH, bytes[..at].to_vec()).executable(true))
                .region(LoadRegion::bytes(FLASH + at as u64, bytes[at..].to_vec()).executable(executable_tail));
        } else {
            map = map.region(LoadRegion::bytes(FLASH, bytes.to_vec()).executable(true));
        }
        let mut prog = Bootstrap::new(&specs())
            .target("ARM:LE:32:v7:default")
            .arm_isa(Some(ArmIsa::Arm))
            .memory_map("interwork.bin", &map)
            .unwrap();
        prog.commit_pending_analysis().unwrap();
        let addr = prog.find_entry_by_name("leaf").unwrap().addr;
        let mode = prog.arch().with_context_db(|db| db.get_variable_value(b"TMode", &addr)).unwrap();
        assert_eq!(mode, u32::from(executable_tail), "split={split:?}");
        if executable_tail {
            let c = decompile(&mut prog, "leaf");
            assert!(c.contains("return 7;"), "split={split:?}:\n{c}");
        }
    }
}

#[test]
fn conflicting_raw_arm_call_modes_preserve_the_hint_on_overlap() {
    // The A32 BL targets the whole MOV at FLASH+0x10; the BLX claims
    // its second halfword as a Thumb branch. Neither edge resolves the
    // overlap between the two instruction spans.
    let bytes = [0xe92d4000_u32, 0xeb000001, 0xfb000000, 0xe8bd8000, 0xe3a00007, 0xe12fff1e]
        .into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>();
    let map = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, bytes).executable(true))
        .entry(LoadEntry::new(FLASH).named("caller"))
        .entry(LoadEntry::new(FLASH + 0x10).named("leaf"));
    let mut prog = Bootstrap::new(&specs())
        .target("ARM:LE:32:v7:default")
        .arm_isa(Some(ArmIsa::Arm))
        .memory_map("overlap.bin", &map)
        .unwrap();
    prog.commit_pending_analysis().unwrap();
    let mut at = prog.find_entry_by_name("leaf").unwrap().addr;
    at = &at + 2;
    let mode = prog.arch().with_context_db(|db| db.get_variable_value(b"TMode", &at)).unwrap();
    assert_eq!(mode, 0, "the overlap did not prove Thumb mode");
    let c = decompile(&mut prog, "leaf");
    assert!(c.contains("return 7;"), "{c}");
}

#[test]
fn the_inventory_finds_a_string_in_flash_and_the_load_that_uses_it() {
    let prog = loaded_with_message();
    let view = prog.image_view().expect("a memory-map program has an image view");
    let query = Query {
        min_len: 5,
        ascii: true,
        utf8: false,
        utf16: false,
        section: None,
        termination: Termination::Nul,
    };
    let inventory = kuna_stringinv::inventory_in(&view, &query);
    assert!(inventory.regions.is_empty());
    let found = inventory
        .strings
        .iter()
        .find(|s| s.text == TEXT)
        .expect("the string in flash is found");
    assert_eq!((found.addr, found.section.as_deref()), (FLASH + MESSAGE, None));
    let uses = string_uses_in(&prog, &view, &[(found.addr, u64::from(found.byte_len))]);
    let sites: Vec<(u64, Option<&str>)> = uses[0]
        .iter()
        .map(|u| (u.row.site, u.row.name.as_deref()))
        .collect();
    assert_eq!(sites, vec![(FLASH + GET_MSG, Some("get_msg"))]);

    let xrefs = function_xrefs_in(&prog, &view, FLASH + 0x60);
    assert_eq!(xrefs.callers.len(), 1);
    assert_eq!(xrefs.callers[0].name.as_deref(), Some("main"));
    assert_eq!(xrefs.callers[0].site, FLASH + 0x52);

    let data_uses = data_uses_in(
        &prog,
        &view,
        FLASH + MESSAGE,
        FLASH + MESSAGE + TEXT.len() as u64 + 1,
        &[FLASH + MESSAGE],
    );
    assert!(
        data_uses
            .iter()
            .any(|(to, u)| *to == FLASH + MESSAGE && u.row.site == FLASH + GET_MSG),
        "expected get_msg to reference the flash message: {data_uses:?}"
    );
}

#[test]
fn a_memory_map_view_states_the_target_and_regions() {
    let prog = loaded();
    let view = prog.image_view().expect("a memory-map program has an image view");
    assert_eq!(view.architecture(), object::Architecture::Arm);
    assert!(view.is_little_endian());
    let spans: Vec<(u64, bool, bool)> = view
        .regions()
        .iter()
        .map(|r| (r.address, r.code, r.write))
        .collect();
    assert_eq!(
        spans,
        vec![
            (FLASH, true, false),
            (SRAM, false, true),
            (ROM, false, false),
            (PERIPH, false, true),
        ]
    );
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
fn sixteen_bit_memory_map_runs_image_view_walks_without_panicking() {
    // MSP430 `ret` (0x4130) at 0xc000, string at 0xd000, 16-bit pointer to it at 0xd010.
    let mut rodata = b"hello msp430\0\0\0\0".to_vec();
    rodata.extend(0xd000u16.to_le_bytes());
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0xc000, [0x30, 0x41]).executable(true))
        .region(LoadRegion::bytes(0xd000, rodata))
        .entry(LoadEntry::new(0xc000).named("start"));
    let options = LoadOptions::default();
    let mut prog = Bootstrap::new(&specs())
        .target("TI_MSP430:LE:16:default")
        .options(&options)
        .memory_map("msp430.bin", &map)
        .expect("bootstrap 16-bit memory map");
    prog.commit_pending_analysis().expect("commit");
    let view = prog.image_view().expect("image view");
    assert_eq!(view.architecture(), object::Architecture::Msp430);
    let seeds = xrefs::discovery_seeds_in(&view, &[0xc000], true);
    let index = xrefs::build_in(&view, prog.arch(), prog.arch().translate(), &seeds);
    assert!(index.is_decoded(0xc000));
    assert!(index.unread_tables_in(&view, prog.arch(), None).is_empty());
    let query = Query {
        min_len: 5,
        ascii: true,
        utf8: false,
        utf16: false,
        section: None,
        termination: Termination::Nul,
    };
    let inventory = kuna_stringinv::inventory_in(&view, &query);
    let found = inventory
        .strings
        .iter()
        .find(|s| s.text == "hello msp430")
        .expect("16-bit map string found");
    let uses = string_uses_in(&prog, &view, &[(found.addr, u64::from(found.byte_len))]);
    assert_eq!(uses.len(), 1);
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

const DISPATCH: u64 = 0x1000;
/// Where row 2 of `dispatch` jumps, too far for a table to keep it unchecked.
const DISTANT: u64 = 0x2_101c;

/// `switch (w0)` over four rows and a fallback that returns 99. Rows 0, 1 and
/// 3 return 10, 11 and 13; row 2 jumps to `DISTANT`. `table` holds the rows,
/// or is elsewhere if `adr`, the instruction that finds it, says so.
fn dispatch(adr: u32, region: Option<LoadRegion>) -> String {
    let mut code: Vec<u8> = [
        0x7100_0c1fu32, 0x5400_01c8, adr, 0x1000_008a, // cmp w0,#3; b.hi; adr x9,table; adr x10,first
        0x7860_592b, 0x8b0b_094a, 0xd61f_0140, // ldrh w11,[x9,w0,uxtw #1]; add x10,x10,x11,lsl #2; br x10
        0x5280_0140, 0xd65f_03c0, 0x5280_0160, 0xd65f_03c0, // first: return 10; return 11
        0x5280_0180, 0xd65f_03c0, 0x5280_01a0, 0xd65f_03c0, // return 12, unused; return 13
        0x5280_0c60, 0xd65f_03c0,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    code.extend([0u16, 2, 0x8000, 6].into_iter().flat_map(u16::to_le_bytes));
    decompile(&mut a64_program(code, region), "dispatch")
}

fn a64_program(code: Vec<u8>, region: Option<LoadRegion>) -> ConsoleProgram {
    let mut map = LoadMap::new()
        .region(LoadRegion::bytes(DISPATCH, code).executable(true))
        .entry(LoadEntry::new(DISPATCH).named("dispatch"));
    if let Some(region) = region {
        map = map.region(region);
    }
    let mut prog = Bootstrap::new(&specs())
        .target("AARCH64:LE:64:v8A:default")
        .memory_map("dispatch", &map)
        .unwrap();
    prog.commit_pending_analysis().unwrap();
    prog
}

#[test]
fn a_distant_switch_row_needs_memory_but_not_file_bytes() {
    const NEAR_TABLE: u32 = 0x1000_01e9;
    let ret: Vec<u8> = [0x5280_0280u32, 0xd65f_03c0].into_iter().flat_map(u32::to_le_bytes).collect();
    // mov w0,#20; ret at the very end of its region.
    let c = dispatch(NEAR_TABLE, Some(LoadRegion::bytes(DISTANT, ret.clone()).executable(true)));
    assert!(["10", "0xb", "0x14", "0xd"].iter().all(|v| c.contains(&format!("return {v};"))), "{c}");
    // RAM that receives code at run time, and an instruction cut short: the
    // rows stay, and only the path into row 2 is without a known body.
    for region in [
        LoadRegion::zero_filled(DISTANT & !0xfff, 0x1000).executable(true),
        LoadRegion::bytes(DISTANT, ret[..2].to_vec()).executable(true),
    ] {
        let c = dispatch(NEAR_TABLE, Some(region));
        assert!(["10", "0xb", "0xd"].iter().all(|v| c.contains(&format!("return {v};"))), "{c}");
        assert!(!c.contains("return 0x14;"), "{c}");
    }
    // Nothing is mapped at the target, or only memory next to it.
    for region in [None, Some(LoadRegion::zero_filled(DISTANT + 4, 0x100).executable(true))] {
        let c = dispatch(NEAR_TABLE, region);
        assert!(c.contains("return 0xb;") && !c.contains("return 0xd;"), "{c}");
    }
}

#[test]
fn a_constant_jump_destination_needs_memory_but_not_file_bytes() {
    use kuna_decomp::kuna_constselectjump::ConstSelectMode;
    // cmp w0,#0; adr x9,first; adr x10,0x3000; csel x9,x9,x10,eq; br x9
    // first: mov w0,#10; ret
    let code: Vec<u8> = [
        0x7100_001fu32, 0x1000_0089, 0x1000_ffca, 0x9a8a_0129, 0xd61f_0120, 0x5280_0140, 0xd65f_03c0,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    for ram in [true, false] {
        let region = ram.then(|| LoadRegion::zero_filled(0x3000, 0x100).executable(true));
        let mut prog = a64_program(code.clone(), region);
        prog.arch_mut().const_select_jump = ConstSelectMode::On;
        let c = decompile(&mut prog, "dispatch");
        assert_eq!(c.contains("return 10;"), ram, "{c}");
    }
}

#[test]
fn zero_filled_memory_does_not_supply_switch_rows() {
    // adr x9, 0x3000
    let c = dispatch(0x1000_ffc9, Some(LoadRegion::zero_filled(0x3000, 0x100)));
    assert!(!c.contains("switch") && !c.contains("return 10;"), "{c}");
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

#[test]
fn real_elf_through_non_object_image_view_matches_object_walks() {
    struct NoObjectView<'a, 'd>(ObjectView<'a, 'd>);
    impl ImageView for NoObjectView<'_, '_> {
        fn architecture(&self) -> object::Architecture {
            self.0.architecture()
        }
        fn is_little_endian(&self) -> bool {
            self.0.is_little_endian()
        }
        fn regions(&self) -> Vec<ImageRegion<'_>> {
            self.0.regions()
        }
    }

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../kuna-analysis/tests/fixtures/poolref_arm_le32");
    let raw = std::fs::read(&path).expect("read fixture");
    let file = object::File::parse(&*raw).expect("parse ELF");
    let options = LoadOptions::default();
    let mut prog = Bootstrap::new(&specs())
        .options(&options)
        .image(path.to_str().unwrap())
        .expect("bootstrap fixture");
    prog.commit_pending_analysis().expect("commit");

    let no_obj = NoObjectView(ObjectView::new(&file));
    let query = Query {
        min_len: 4,
        ascii: true,
        utf8: false,
        utf16: false,
        section: None,
        termination: Termination::Nul,
    };
    let obj_strings: Vec<(u64, String)> = kuna_stringinv::inventory(&file, &query)
        .strings
        .into_iter()
        .map(|s| (s.addr, s.text))
        .collect();
    let view_strings: Vec<(u64, String)> = kuna_stringinv::inventory_in(&no_obj, &query)
        .strings
        .into_iter()
        .map(|s| (s.addr, s.text))
        .collect();
    assert_eq!(view_strings, obj_strings);

    let entries: Vec<u64> = prog
        .function_entries_canonical()
        .iter()
        .map(|e| e.addr.get_offset())
        .collect();
    let obj_index = xrefs::build(&file, prog.arch(), prog.arch().translate(), &entries);
    let view_index = xrefs::build_in(&no_obj, prog.arch(), prog.arch().translate(), &entries);
    assert_eq!(view_index.instruction_count(), obj_index.instruction_count());
    assert_eq!(
        view_index.decoded_instructions().collect::<Vec<_>>(),
        obj_index.decoded_instructions().collect::<Vec<_>>()
    );
    assert_eq!(
        view_index.indirect_call_sites().collect::<Vec<_>>(),
        obj_index.indirect_call_sites().collect::<Vec<_>>()
    );
    for &entry in &entries {
        let obj_refs: Vec<(u64, u64, XrefKind)> = obj_index
            .refs_from_function(entry)
            .into_iter()
            .map(|r| (r.from, r.to, r.kind))
            .collect();
        let view_refs: Vec<(u64, u64, XrefKind)> = view_index
            .refs_from_function(entry)
            .into_iter()
            .map(|r| (r.from, r.to, r.kind))
            .collect();
        assert_eq!(view_refs, obj_refs, "entry 0x{entry:x}");
    }
}

#[test]
fn raw_views_resolve_code_banks_and_data_in_their_own_units() {
    use kuna_base::address::Address;
    use kuna_decomp::varnode::varnode_flags;
    for (target, code, data) in [
        ("avr8:LE:16:default:gcc", "code", "mem"),
        ("PIC-16:LE:16:PIC-16", "CODE", "DATA"),
    ] {
        let primary = LoadRegion::bytes(0x100, [0x12, 0x34]).executable(true);
        let regions = vec![
            (code.to_owned(), LoadRegion::bytes(0x300, [0xab, 0xcd]).executable(true)),
            (data.to_owned(), LoadRegion::bytes(0x200, [0xaa, 0xbb]).writable(true)),
            (data.to_owned(), LoadRegion::bytes(0x100, [0xcc, 0xdd])),
        ];
        let prog = Bootstrap::new(&specs()).target(target)
            .raw_regions("banks", primary, regions, None).unwrap();
        let addr = |name, offset| {
            Address::new(prog.arch().manage().get_space_by_name(name).unwrap().clone(), offset)
        };
        assert_eq!(prog.read_bytes(0x200, 2).unwrap(), [0x12, 0x34]);
        assert_eq!(prog.read_bytes(0x600, 2).unwrap(), [0xab, 0xcd]);
        assert_eq!(prog.read_bytes_at(&addr(data, 0x200), 2).unwrap(), [0xaa, 0xbb]);
        assert_eq!(prog.read_bytes_at(&addr(data, 0x100), 2).unwrap(), [0xcc, 0xdd]);
        assert!(prog.read_bytes(0x100, 2).is_none());
        assert!(prog.read_bytes_at(&addr(data, 0x400), 2).is_none());
        assert_eq!(prog.sections().len(), 2);
        let flags = |name, offset| prog.arch().symboltab.get_property(&addr(name, offset));
        assert_ne!(flags(code, 0x200) & varnode_flags::readonly, 0);
        assert_eq!(flags(data, 0x200) & varnode_flags::readonly, 0);
        assert_ne!(flags(data, 0x100) & varnode_flags::readonly, 0);
    }
}

/// A range is divided at the edges of the regions, in the map of its own space:
/// CODE at the same offsets lends no byte, and neither does decoder padding. The
/// zeros of a zero-filled region are readable but come from no file.
#[test]
fn byte_runs_keep_the_part_a_memory_holds() {
    use kuna_base::address::Address;
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0x100, [0x5a; 0x20]).executable(true))
        .region(LoadRegion::bytes(0x110, [0x5b; 2]))
        .entry(LoadEntry::new(0x100))
        .data_region("mem", LoadRegion::bytes(0x202, [1, 2]).writable(true))
        .data_region("mem", LoadRegion::bytes(0x204, [3]))
        .data_region("mem", LoadRegion::zero_filled(0x208, 4));
    let prog = Bootstrap::new(&specs()).target("avr8:LE:16:default:gcc").memory_map("avr", &map).unwrap();
    let runs = |space: &str, at, size, backed| -> Vec<(usize, usize, Option<Vec<u8>>)> {
        let space = prog.arch().manage().get_space_by_name(space).unwrap().clone();
        prog.byte_runs(&Address::new(space, at), size, backed).into_iter().map(|r| (r.start, r.size, r.bytes)).collect()
    };
    let held = vec![(0, 2, None), (2, 3, Some(vec![1, 2, 3])), (5, 3, None)];
    assert_eq!(runs("mem", 0x200, 8, true), held);
    assert_eq!(runs("mem", 0x200, 8, false), held);
    assert_eq!(runs("mem", 0x202, 3, true), [(0, 3, Some(vec![1, 2, 3]))]);
    assert_eq!(runs("mem", 0x208, 4, true), [(0, 4, None)]);
    assert_eq!(runs("mem", 0x208, 4, false), [(0, 4, Some(vec![0; 4]))]);
    assert_eq!(runs("mem", 0xfffe, 2, true), [(0, 2, None)]);
    assert_eq!(runs("code", 0x21e, 8, false), [(0, 4, Some(vec![0x5a, 0x5a, 0x5b, 0x5b])), (4, 4, None)]);
}
