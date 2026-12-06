//! Cortex-M vector tables listed in a memory map seed discovery alongside
//! explicit entries and give uniquely-pointed system exceptions their CMSIS
//! names.

use std::path::PathBuf;

use kuna_analysis::listing::xrefs;
use kuna_console::decompile_step::{decompile_one, DecompileSeed};
use kuna_console::engine::{
    ArmIsa, Bootstrap, ConsoleProgram, LoadEntry, LoadMap, LoadRegion, VectorTable,
};
use kuna_console::inspect::function_xrefs_in;
use kuna_decomp::decompile_drive::print_c;
use kuna_decomp::kuna_loadoptions::LoadOptions;
use kuna_decomp::kuna_memoryspecs::SpecRoot;
use kuna_decomp::kuna_symbolnamechars::NameChars;

const TARGET: &str = "ARM:LE:32:Cortex";
const FLASH: u64 = 0x0800_0000;
const SRAM: u64 = 0x2000_0000;
const RESET: u64 = FLASH + 0x50;
const NMI: u64 = FLASH + 0x5c;
const SHARED: u64 = FLASH + 0x60;
const SYSTICK: u64 = FLASH + 0x64;
const IRQ1: u64 = FLASH + 0x68;
const HELPER: u64 = FLASH + 0x6c;
const SLOTS: usize = 20;

fn specs() -> [SpecRoot; 1] {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    [root.join("specs").into()]
}

fn bl(from: u64, to: u64) -> [u16; 2] {
    let offset = (to as i64 - (from as i64 + 4)) as u32;
    let s = (offset >> 24) & 1;
    let j1 = (!(offset >> 23) & 1) ^ s;
    let j2 = (!(offset >> 22) & 1) ^ s;
    let hi = 0xf000 | (s << 10) | ((offset >> 12) & 0x3ff);
    let lo = 0xd000 | (j1 << 13) | (j2 << 11) | ((offset >> 1) & 0x7ff);
    [hi as u16, lo as u16]
}

fn append_thumb(bytes: &mut Vec<u8>, halves: &[u16]) {
    for &half in halves {
        bytes.extend(half.to_le_bytes());
    }
}

fn append_thumb_be(bytes: &mut Vec<u8>, halves: &[u16]) {
    for &half in halves {
        bytes.extend(half.to_be_bytes());
    }
}

/// A 20-slot table at `FLASH`, then five Thumb handlers: `Reset_Handler` calls
/// `HELPER`, `NMI` returns `0x11`, `SHARED` (slots 3 and 16) returns `0x22`,
/// `SYSTICK` (slot 15) returns `0x33`, `IRQ1` (slot 17) returns `0x44`, and
/// `HELPER` returns `0x55`.
fn firmware(nmi: u64, slot7_word: u32) -> Vec<u8> {
    let mut table = [0u32; SLOTS];
    table[0] = (SRAM + 0x1000) as u32;
    table[1] = (RESET | 1) as u32;
    table[2] = (nmi | 1) as u32;
    table[3] = (SHARED | 1) as u32;
    table[7] = slot7_word;
    table[15] = (SYSTICK | 1) as u32;
    table[16] = (SHARED | 1) as u32;
    table[17] = (IRQ1 | 1) as u32;
    let mut bytes: Vec<u8> = table.iter().flat_map(|w| w.to_le_bytes()).collect();
    assert_eq!(FLASH + bytes.len() as u64, RESET);
    let call = bl(RESET + 2, HELPER);
    append_thumb(&mut bytes, &[0xb580, call[0], call[1], 0xbd80, 0xbf00, 0xbf00]);
    assert_eq!(FLASH + bytes.len() as u64, NMI);
    append_thumb(&mut bytes, &[0x2011, 0x4770]);
    assert_eq!(FLASH + bytes.len() as u64, SHARED);
    append_thumb(&mut bytes, &[0x2022, 0x4770]);
    assert_eq!(FLASH + bytes.len() as u64, SYSTICK);
    append_thumb(&mut bytes, &[0x2033, 0x4770]);
    assert_eq!(FLASH + bytes.len() as u64, IRQ1);
    append_thumb(&mut bytes, &[0x2044, 0x4770]);
    assert_eq!(FLASH + bytes.len() as u64, HELPER);
    append_thumb(&mut bytes, &[0x2055, 0x4770]);
    bytes
}

fn map(bytes: Vec<u8>, table: VectorTable) -> LoadMap {
    LoadMap::new()
        .region(LoadRegion::bytes(FLASH, bytes).executable(true))
        .region(LoadRegion::zero_filled(SRAM, 0x1000))
        .vector_table(table)
}

fn load_with_options(
    target: &str,
    isa: Option<ArmIsa>,
    options: &LoadOptions,
    map: &LoadMap,
) -> Result<ConsoleProgram, String> {
    let mut prog = Bootstrap::new(&specs())
        .target(target)
        .arm_isa(isa)
        .options(options)
        .memory_map("firmware.bin", map)
        .map_err(|e| e.to_string())?;
    prog.commit_pending_analysis().map_err(|e| e.to_string())?;
    Ok(prog)
}

fn load_with(target: &str, isa: Option<ArmIsa>, map: &LoadMap) -> Result<ConsoleProgram, String> {
    load_with_options(target, isa, &LoadOptions::default(), map)
}

fn load(map: &LoadMap) -> Result<ConsoleProgram, String> {
    load_with(TARGET, Some(ArmIsa::Thumb), map)
}

fn name_at(prog: &ConsoleProgram, address: u64) -> Option<String> {
    prog.find_entry_at(address).map(|entry| entry.name)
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
fn a_vector_table_names_the_handlers_one_system_slot_points_at() {
    let table = VectorTable::cortex_m(FLASH);
    assert_eq!(table.address(), FLASH);
    assert_eq!(table.slots(), None);

    let mut prog = load(&map(firmware(NMI, 0), table)).expect("load");
    assert_eq!(name_at(&prog, RESET).as_deref(), Some("Reset_Handler"));
    assert_eq!(name_at(&prog, NMI).as_deref(), Some("NMI_Handler"));
    assert_eq!(name_at(&prog, SHARED).as_deref(), Some("sub_8000060"));
    assert_eq!(name_at(&prog, SYSTICK).as_deref(), Some("SysTick_Handler"));
    assert_eq!(name_at(&prog, IRQ1).as_deref(), Some("sub_8000068"));
    assert_eq!(name_at(&prog, HELPER).as_deref(), Some("sub_800006c"));
    assert!(prog.find_entry_by_name("HardFault_Handler").is_none());

    assert!(decompile(&mut prog, "NMI_Handler").contains("0x11"));
    assert!(decompile(&mut prog, "sub_8000060").contains("0x22"));
    assert!(decompile(&mut prog, "SysTick_Handler").contains("0x33"));
    assert!(decompile(&mut prog, "sub_8000068").contains("0x44"));
    assert!(decompile(&mut prog, "sub_800006c").contains("0x55"));
    assert!(decompile(&mut prog, "Reset_Handler").contains("sub_800006c"));

    let view = prog.image_view().expect("memory-map image view");
    let seeds = xrefs::discovery_seeds_in(&view, &[RESET, NMI, SHARED, SYSTICK, IRQ1], true);
    let index = xrefs::build_in(&view, prog.arch(), prog.arch().translate(), &seeds);
    assert!(index.is_decoded(RESET));
    let helper_xrefs = function_xrefs_in(&prog, &view, HELPER);
    assert!(
        helper_xrefs
            .callers
            .iter()
            .any(|row| row.address == RESET && row.name.as_deref() == Some("Reset_Handler")),
        "Reset_Handler calls helper: {:?}",
        helper_xrefs.callers
    );
}

#[test]
fn cortex_m_vector_table_infers_thumb_when_arm_isa_is_omitted() {
    let mut prog = load_with(TARGET, None, &map(firmware(NMI, 0), VectorTable::cortex_m(FLASH)))
        .expect("Cortex-M table implies Thumb when arm_isa is None");
    assert_eq!(name_at(&prog, RESET).as_deref(), Some("Reset_Handler"));
    assert!(decompile(&mut prog, "NMI_Handler").contains("0x11"));

    let no_table = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, firmware(NMI, 0)).executable(true))
        .entry(LoadEntry::new(RESET | 1));
    let err = load_with(TARGET, None, &no_table)
        .err()
        .expect("ARM32 map without vector tables still requires an ISA");
    assert!(err.contains("requires an ISA"), "{err}");
}

#[test]
fn a_handler_nmi_shares_with_an_interrupt_keeps_its_generated_name() {
    let prog = load(&map(firmware(SHARED, 0), VectorTable::cortex_m(FLASH))).expect("load");
    assert_eq!(name_at(&prog, RESET).as_deref(), Some("Reset_Handler"));
    assert_eq!(name_at(&prog, SHARED).as_deref(), Some("sub_8000060"));
    assert!(prog.find_entry_by_name("NMI_Handler").is_none());
}

#[test]
fn the_reset_handler_keeps_its_name_when_nmi_shares_it() {
    let prog = load(&map(firmware(RESET, 0), VectorTable::cortex_m(FLASH))).expect("load");
    assert_eq!(name_at(&prog, RESET).as_deref(), Some("Reset_Handler"));
    assert!(prog.find_entry_by_name("NMI_Handler").is_none());
}

#[test]
fn a_stated_slot_count_ends_the_table_and_skips_non_handler_words() {
    let table17 = VectorTable::cortex_m_with_slots(FLASH, 17);
    assert_eq!(table17.slots(), Some(17));
    let truncated = load(&map(firmware(NMI, 0), table17)).expect("load");
    assert_eq!(name_at(&truncated, SHARED).as_deref(), Some("sub_8000060"));
    assert!(
        truncated.find_entry_at(IRQ1).is_none(),
        "slot 17 lies past a 17-slot table"
    );

    let checksum = 0xefff_f000;
    let stopped =
        load(&map(firmware(NMI, checksum), VectorTable::cortex_m(FLASH))).expect("load");
    assert!(
        stopped.find_entry_at(SYSTICK).is_none(),
        "unstated scan stops at the non-handler word in slot 7"
    );

    let full = load(&map(
        firmware(NMI, checksum),
        VectorTable::cortex_m_with_slots(FLASH, SLOTS as u32),
    ))
    .expect("load");
    assert_eq!(name_at(&full, SYSTICK).as_deref(), Some("SysTick_Handler"));
    assert_eq!(name_at(&full, IRQ1).as_deref(), Some("sub_8000068"));
}

#[test]
fn declared_vector_table_bytes_are_not_swept_for_fake_thumb_calls() {
    let fake_target = RESET + 2;
    let bl_halves = bl(FLASH + 7 * 4, fake_target);
    let bl_word = u32::from(bl_halves[0]) | (u32::from(bl_halves[1]) << 16);
    let prog = load(&map(
        firmware(NMI, bl_word),
        VectorTable::cortex_m_with_slots(FLASH, SLOTS as u32),
    ))
    .expect("load");
    assert!(
        prog.find_entry_at(fake_target).is_none(),
        "raw discovery must not decode vector-table words into mid-function entries"
    );
    assert_eq!(name_at(&prog, RESET).as_deref(), Some("Reset_Handler"));
    assert_eq!(name_at(&prog, HELPER).as_deref(), Some("sub_800006c"));

    let intra_table = (FLASH + 0x10) as u32 | 1;
    let stated = load(&map(
        firmware(NMI, intra_table),
        VectorTable::cortex_m_with_slots(FLASH, SLOTS as u32),
    ))
    .expect("load with intra-table word in slot 7");
    assert!(stated.find_entry_at(FLASH + 0x10).is_none());
    assert!(stated.find_entry_by_name("SecureFault_Handler").is_none());
    assert_eq!(name_at(&stated, SYSTICK).as_deref(), Some("SysTick_Handler"));

    let unstated =
        load(&map(firmware(NMI, intra_table), VectorTable::cortex_m(FLASH))).expect("load");
    assert!(unstated.find_entry_at(FLASH + 0x10).is_none());
    assert!(unstated.find_entry_at(SYSTICK).is_none());
}

#[test]
fn an_entry_name_beats_the_cmsis_name_even_after_sanitization() {
    let direct = map(firmware(NMI, 0), VectorTable::cortex_m(FLASH))
        .entry(LoadEntry::new(RESET | 1).named("start"))
        .entry(LoadEntry::new(IRQ1 | 1).named("NMI_Handler"));
    let prog = load(&direct).expect("load");
    assert_eq!(name_at(&prog, RESET).as_deref(), Some("start"));
    assert!(prog.find_entry_by_name("Reset_Handler").is_none());
    assert_eq!(name_at(&prog, IRQ1).as_deref(), Some("NMI_Handler"));
    assert_eq!(name_at(&prog, NMI).as_deref(), Some("sub_800005c"));

    let sanitized = map(firmware(NMI, 0), VectorTable::cortex_m(FLASH))
        .entry(LoadEntry::new(IRQ1 | 1).named("NMI Handler"));
    let mut opts = LoadOptions::default();
    opts.symbolnamechars = NameChars::Ident;
    let prog = load_with_options(TARGET, Some(ArmIsa::Thumb), &opts, &sanitized)
        .expect("explicit entry sanitizing to NMI_Handler must override slot 2 instead of failing");
    assert_eq!(name_at(&prog, IRQ1).as_deref(), Some("NMI_Handler"));
    assert_eq!(name_at(&prog, NMI).as_deref(), Some("sub_800005c"));
}

#[test]
fn dual_tables_share_same_slot_name_and_first_table_wins_conflicts() {
    const TABLE2: u64 = FLASH + 0x80;
    const BOOT_RESET: u64 = FLASH + 0xd0;
    const APP_RESET: u64 = FLASH + 0xd4;
    const SHARED_NMI: u64 = FLASH + 0xd8;
    const MIXED_FAULT: u64 = FLASH + 0xdc;

    let mut bytes = vec![0u8; 0xd0];
    let write = |buf: &mut [u8], off: usize, word: u32| {
        buf[off..off + 4].copy_from_slice(&word.to_le_bytes());
    };
    write(&mut bytes, 0x00, (SRAM + 0x1000) as u32);
    write(&mut bytes, 0x04, (BOOT_RESET | 1) as u32);
    write(&mut bytes, 0x08, (SHARED_NMI | 1) as u32);
    write(&mut bytes, 0x0c, (MIXED_FAULT | 1) as u32);

    write(&mut bytes, 0x80, (SRAM + 0x1000) as u32);
    write(&mut bytes, 0x84, (APP_RESET | 1) as u32);
    write(&mut bytes, 0x88, (SHARED_NMI | 1) as u32);
    write(&mut bytes, 0x80 + 15 * 4, (MIXED_FAULT | 1) as u32);

    for k in [1u16, 2, 3, 4] {
        append_thumb(&mut bytes, &[0x2000 | k, 0x4770]);
    }

    let map = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, bytes).executable(true))
        .region(LoadRegion::zero_filled(SRAM, 0x1000))
        .vector_table(VectorTable::cortex_m(FLASH))
        .vector_table(VectorTable::cortex_m(TABLE2));
    let prog = load(&map).expect("load dual tables");
    assert_eq!(name_at(&prog, BOOT_RESET).as_deref(), Some("Reset_Handler"));
    assert_eq!(name_at(&prog, APP_RESET).as_deref(), Some("sub_80000d4"));
    assert_eq!(name_at(&prog, SHARED_NMI).as_deref(), Some("NMI_Handler"));
    assert_eq!(name_at(&prog, MIXED_FAULT).as_deref(), Some("sub_80000dc"));
    assert!(prog.find_entry_by_name("HardFault_Handler").is_none());
    assert!(prog.find_entry_by_name("SysTick_Handler").is_none());
}

#[test]
fn zero_based_flash_table_harvests_handlers_and_rejects_header_pointers() {
    const ZERO_RESET: u64 = 0x40;
    const ZERO_NMI: u64 = 0x44;
    const ZERO_SYSTICK: u64 = 0x48;

    let mut table = [0u32; 16];
    table[0] = (SRAM + 0x1000) as u32;
    table[1] = (ZERO_RESET | 1) as u32;
    table[2] = (ZERO_NMI | 1) as u32;
    table[7] = 1;
    table[15] = (ZERO_SYSTICK | 1) as u32;
    let mut bytes: Vec<u8> = table.iter().flat_map(|w| w.to_le_bytes()).collect();
    assert_eq!(bytes.len() as u64, ZERO_RESET);
    append_thumb(&mut bytes, &[0x2007, 0x4770]);
    append_thumb(&mut bytes, &[0x2008, 0x4770]);
    append_thumb(&mut bytes, &[0x2009, 0x4770]);

    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, bytes.clone()).executable(true))
        .region(LoadRegion::zero_filled(SRAM, 0x1000))
        .vector_table(VectorTable::cortex_m_with_slots(0, 16));
    let mut prog = load(&map).expect("load zero-based flash");
    assert_eq!(name_at(&prog, ZERO_RESET).as_deref(), Some("Reset_Handler"));
    assert_eq!(name_at(&prog, ZERO_NMI).as_deref(), Some("NMI_Handler"));
    assert_eq!(
        name_at(&prog, ZERO_SYSTICK).as_deref(),
        Some("SysTick_Handler")
    );
    assert!(
        prog.find_entry_at(0).is_none(),
        "0x0000_0001 in slot 7 must not become a handler at word 0"
    );
    let c = decompile(&mut prog, "Reset_Handler");
    assert!(c.contains("return 7;") || c.contains("0x7"), "{c}");

    let mut bad_reset = bytes;
    bad_reset[4..8].copy_from_slice(&1u32.to_le_bytes());
    let bad_map = LoadMap::new()
        .region(LoadRegion::bytes(0, bad_reset).executable(true))
        .vector_table(VectorTable::cortex_m(0));
    let err = load(&bad_map)
        .err()
        .expect("slot 1 pointing at word 0 must be refused");
    assert!(err.contains("slot 1"), "{err}");
}

#[test]
fn non_executable_table_ramfunc_and_boundary_slot_counts_load() {
    const CODE: u64 = FLASH + 0x1000;
    let table: Vec<u8> = [
        (SRAM + 0x1000) as u32,
        (CODE | 1) as u32,
        (SRAM | 1) as u32,
    ]
    .iter()
    .flat_map(|w| w.to_le_bytes())
    .collect();
    let mut code = Vec::new();
    append_thumb(&mut code, &[0x200a, 0x4770]);

    let split = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, table))
        .region(LoadRegion::bytes(CODE, code).executable(true))
        .region(LoadRegion::zero_filled(SRAM, 0x1000).executable(true))
        .vector_table(VectorTable::cortex_m(FLASH));
    let prog = load(&split).expect("load split table and ramfunc");
    assert_eq!(name_at(&prog, CODE).as_deref(), Some("Reset_Handler"));
    assert_eq!(name_at(&prog, SRAM).as_deref(), Some("NMI_Handler"));

    let mut max_bytes = vec![0u8; 512 * 4];
    max_bytes[0..4].copy_from_slice(&((SRAM + 0x1000) as u32).to_le_bytes());
    let code_at = FLASH + 512 * 4;
    max_bytes[4..8].copy_from_slice(&((code_at | 1) as u32).to_le_bytes());
    max_bytes[511 * 4..512 * 4].copy_from_slice(&(((code_at + 4) | 1) as u32).to_le_bytes());
    append_thumb(&mut max_bytes, &[0x2001, 0x4770, 0x2002, 0x4770]);

    let min_prog = load(&map(
        max_bytes.clone(),
        VectorTable::cortex_m_with_slots(FLASH, 2),
    ))
    .expect("2-slot table");
    assert_eq!(name_at(&min_prog, code_at).as_deref(), Some("Reset_Handler"));
    assert!(min_prog.find_entry_at(code_at + 4).is_none());

    let max_prog = load(&map(
        max_bytes,
        VectorTable::cortex_m_with_slots(FLASH, 512),
    ))
    .expect("512-slot table");
    assert_eq!(name_at(&max_prog, code_at).as_deref(), Some("Reset_Handler"));
    assert!(max_prog.find_entry_at(code_at + 4).is_some());
}

#[test]
fn big_endian_and_be8_cortex_m_tables_harvest_and_decompile() {
    const BE_RESET: u64 = FLASH + 0x20;
    const BE_NMI: u64 = FLASH + 0x24;

    let mut table = [0u32; 8];
    table[0] = (SRAM + 0x1000) as u32;
    table[1] = (BE_RESET | 1) as u32;
    table[2] = (BE_NMI | 1) as u32;

    let mut be32: Vec<u8> = table.iter().flat_map(|w| w.to_be_bytes()).collect();
    append_thumb_be(&mut be32, &[0x2013, 0x4770, 0x2014, 0x4770]);
    let mut prog_be = load_with("ARM:BE:32:Cortex", None, &map(be32, VectorTable::cortex_m(FLASH)))
        .expect("ARM:BE:32:Cortex load");
    assert_eq!(name_at(&prog_be, BE_RESET).as_deref(), Some("Reset_Handler"));
    assert_eq!(name_at(&prog_be, BE_NMI).as_deref(), Some("NMI_Handler"));
    assert!(decompile(&mut prog_be, "Reset_Handler").contains("0x13"));

    let mut be8: Vec<u8> = table.iter().flat_map(|w| w.to_be_bytes()).collect();
    append_thumb(&mut be8, &[0x2015, 0x4770, 0x2016, 0x4770]);
    let mut prog_lebe = load_with(
        "ARM:LEBE:32:v7LEInstruction",
        None,
        &map(be8, VectorTable::cortex_m(FLASH)),
    )
    .expect("ARM:LEBE:32:v7LEInstruction load");
    assert_eq!(
        name_at(&prog_lebe, BE_RESET).as_deref(),
        Some("Reset_Handler")
    );
    assert_eq!(name_at(&prog_lebe, BE_NMI).as_deref(), Some("NMI_Handler"));
    assert!(decompile(&mut prog_lebe, "Reset_Handler").contains("0x15"));
}

#[test]
fn refuses_invalid_tables_through_bootstrap() {
    let bytes = firmware(NMI, 0);
    let tail = FLASH + (bytes.len() as u64) - 4;
    for (table, expected) in [
        (VectorTable::cortex_m(SRAM), "outside every byte-backed region"),
        (
            VectorTable::cortex_m(0x0900_0000),
            "outside every byte-backed region",
        ),
        (VectorTable::cortex_m(FLASH + 2), "not aligned to 4"),
        (VectorTable::cortex_m_with_slots(FLASH, 1), "1 slot, not 2 to 512"),
        (
            VectorTable::cortex_m_with_slots(FLASH, 513),
            "513 slots, not 2 to 512",
        ),
        (
            VectorTable::cortex_m_with_slots(FLASH + 0x60, 8),
            "run past the end",
        ),
        (VectorTable::cortex_m(FLASH + 0x10), "slot 1"),
        (VectorTable::cortex_m(tail), "before slot 1"),
    ] {
        let err = match load(&map(bytes.clone(), table)) {
            Ok(_) => panic!("loaded a table that should say {expected:?}"),
            Err(err) => err,
        };
        assert!(err.contains(expected), "{err:?} does not say {expected:?}");
    }

    let dup = map(bytes.clone(), VectorTable::cortex_m(FLASH))
        .vector_table(VectorTable::cortex_m(FLASH));
    let err = load(&dup).err().expect("duplicate vector table must fail");
    assert!(err.contains("two vector tables start at"), "{err}");

    let arm_mode_err = load_with(
        TARGET,
        Some(ArmIsa::Arm),
        &map(bytes.clone(), VectorTable::cortex_m(FLASH)),
    )
    .err()
    .expect("ARM-mode Cortex-M table must fail");
    assert!(arm_mode_err.contains("Thumb mode"), "{arm_mode_err}");

    let x86_err = load_with(
        "x86:LE:64:default",
        None,
        &map(bytes, VectorTable::cortex_m(FLASH)),
    )
    .err()
    .expect("non-ARM Cortex-M table must fail");
    assert!(x86_err.contains("32-bit ARM"), "{x86_err}");
}
