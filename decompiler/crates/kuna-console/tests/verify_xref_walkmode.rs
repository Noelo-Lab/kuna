//! A reference walk decodes each instruction in the mode its edge carries.
//!
//! A `blx imm` commits its target's mode from the target up to the next point
//! where the mode was set. With the default options a stripped image has no
//! such point, so when the caller lies above its callee the commit reaches the
//! caller's own next instruction. The walk masks automatic `TMode` writes and
//! decodes each instruction in the mode its edge carries, not a `blx`'s leaked
//! mode.
//!
//! A direct branch cannot change mode, so an edge into a span a mapping symbol
//! states decodes in that span's mode, whatever mode the edge carries. A seed
//! starts in the mode a call or its function symbol states, else in the mode
//! a `blx` wrote below it, as far as that write reaches in the database
//! decompilation reads: up to the next point where the loader or the database
//! sets a mode. One nothing states and no paint reaches is walked last.
//!
//! An unconditional direct call to a function the program marks no-return ends
//! fall-through: the bytes after it are a literal pool or another function,
//! not the caller. Once nothing else is left, the walk resumes past the pool
//! words it read and the unread words between them. A predicated call to the
//! same no-return function keeps its fall-through.

use std::path::PathBuf;

use kuna_analysis::listing::xrefs::{self, XrefIndex, XrefKind};
use kuna_base::address::Address;
use kuna_console::engine::{
    bootstrap_from_object, ArmIsa, Bootstrap, LoadEntry, LoadMap, LoadRegion,
};
use kuna_decomp::kuna_loadoptions::LoadOptions;
use kuna_decomp::kuna_memoryspecs::SpecRoot;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../kuna-analysis/tests/fixtures")
        .join(name)
        .canonicalize()
        .unwrap()
}

fn specs_root() -> [SpecRoot; 1] {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    [root.join("specs").into()]
}

/// The index over `name` with the default options, seeded as `kuna xrefs` seeds it.
fn index(name: &str) -> XrefIndex {
    index_with(name, &[])
}

/// [`index`] with the discovery options `kuna xrefs` turns on for a
/// non-x86-64 image, so the gap walk reaches code only a pointer names.
fn query_index(name: &str) -> XrefIndex {
    index_with(name, &[("funcstart_patterns", "on"), ("aif", "on")])
}

fn index_with(name: &str, options: &[(&str, &str)]) -> XrefIndex {
    let path = fixture(name);
    let specs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../specs");
    let specs = vec![specs.canonicalize().unwrap().to_str().unwrap().to_string()];
    let mut prog = bootstrap_from_object(path.to_str().unwrap(), "", &specs)
        .expect("bootstrap fixture with built processor specs");
    for &(option, value) in options {
        prog.arch_mut().set_kuna_option(option, value).unwrap();
    }
    prog.commit_pending_analysis().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let entries: Vec<u64> = prog
        .function_entries_canonical()
        .iter()
        .map(|e| e.addr.get_offset())
        .collect();
    let seeds = xrefs::discovery_seeds(&file, &entries, prog.arch().analysis_funcstart_patterns);
    xrefs::build(&file, prog.arch(), prog.arch().translate(), &seeds)
}

fn calls(idx: &XrefIndex, site: u64, target: u64) -> bool {
    idx.refs_from_instruction(site)
        .iter()
        .any(|r| r.to == target && r.kind == XrefKind::Call)
}

/// `arm_export` (A32, 0x414) calls the Thumb `t_called` at 0x360 with `blx`,
/// then the A32 0x2e8 with `bl` and the Thumb 0x294 with `blx`. The
/// instruction after the first `blx` stays A32, and both later calls decode
/// and render as A32.
#[test]
fn a_caller_keeps_its_mode_after_a_blx_to_a_lower_callee() {
    let idx = index("arm_interwork_stubs_o0_le32");
    assert!(calls(&idx, 0x428, 0x360), "the blx to t_called");
    assert!(
        idx.is_decoded(0x42c) && !idx.is_decoded(0x42e) && idx.is_decoded(0x430),
        "0x42c decodes as A32"
    );
    assert!(calls(&idx, 0x438, 0x2e8), "arm_export's bl to 0x2e8");
    assert!(calls(&idx, 0x448, 0x294), "arm_export's blx to 0x294");
    let bl_insn = idx
        .refs_from_instruction(0x438)
        .into_iter()
        .find(|r| r.to == 0x2e8 && r.kind == XrefKind::Call)
        .unwrap();
    assert!(
        bl_insn.instruction.starts_with("bl "),
        "post-blx call renders as A32 bl: {:?}",
        bl_insn.instruction
    );
}

/// Reverse direction (`TMode = 1 -> 0`) with no change point at the caller's
/// entry: an unmarked Thumb caller at `BASE + 0x20` calls a lower A32 callee at
/// `BASE` with `blx`, then stays 2-byte Thumb for its following instructions.
#[test]
fn a_thumb_caller_keeps_thumb_mode_after_a_blx_to_a_lower_a32_callee() {
    const BASE: u64 = 0x0001_0000;
    const CALLEE: u64 = BASE;
    const CALLER: u64 = BASE + 0x20;

    let mut code = vec![0u8; 0x30];
    code[0..4].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    let blx_off = ((CALLEE as i64) - ((CALLER as i64 + 4) & !3)) as u32 & 0x01ff_ffff;
    let s = (blx_off >> 24) & 1;
    let i1 = (blx_off >> 23) & 1;
    let i2 = (blx_off >> 22) & 1;
    let j1 = (!(i1 ^ s)) & 1;
    let j2 = (!(i2 ^ s)) & 1;
    let hw1 = (0xf000 | (s << 10) | ((blx_off >> 12) & 0x3ff)) as u16;
    let hw2 = (0xc000 | (j1 << 13) | (j2 << 11) | (((blx_off >> 2) & 0x3ff) << 1)) as u16;
    let thumb: [u16; 5] = [hw1, hw2, 0x2001, 0x3002, 0x4770];
    for (i, hw) in thumb.iter().enumerate() {
        let at = 0x20 + i * 2;
        code[at..at + 2].copy_from_slice(&hw.to_le_bytes());
    }

    let map = LoadMap::new()
        .region(LoadRegion::bytes(BASE, code).executable(true))
        .entry(LoadEntry::new(CALLER));
    let options = LoadOptions::default();
    let mut prog = Bootstrap::new(&specs_root())
        .target("ARM:LE:32:v7")
        .arm_isa(Some(ArmIsa::Thumb))
        .options(&options)
        .memory_map("thumb_blx_lower.bin", &map)
        .unwrap();
    prog.commit_pending_analysis().unwrap();
    let view = prog.image_view().unwrap();
    let idx = xrefs::build_in(&view, prog.arch(), prog.arch().translate(), &[CALLER]);

    assert!(calls(&idx, CALLER, CALLEE), "Thumb blx to lower A32 callee");
    assert!(idx.is_decoded(CALLEE), "A32 callee decoded");
    assert!(
        idx.is_decoded(CALLER + 4) && idx.is_decoded(CALLER + 6) && idx.is_decoded(CALLER + 8),
        "post-blx instructions stay 2-byte Thumb"
    );
}

/// The A32 entry calls a Thumb helper with `blx` and then an A32 helper above
/// it with `bl`; the A32 helper is read in the mode the `bl` keeps.
#[test]
fn a_bl_target_above_a_blx_target_decodes_in_its_callers_mode() {
    let idx = index("arm_interwork_le32");
    assert!(calls(&idx, 0x0200_0008, 0x0200_0080), "the bl to the A32 helper");
    assert!(
        idx.is_decoded(0x0200_0080)
            && !idx.is_decoded(0x0200_0082)
            && idx.is_decoded(0x0200_0084)
            && !idx.is_decoded(0x0200_0086),
        "A32 helper decodes as 4-byte A32 instructions"
    );
}

/// An independent, uncalled A32 seed placed above a `blx` into Thumb (with no
/// change point at its entry) stays A32 even when walked after the `blx`
/// caller: `TMode` writes are masked, and the input's `--isa arm` states the
/// mode of code nothing else states.
#[test]
fn an_independent_a32_seed_above_a_blx_stays_a32() {
    const BASE: u64 = 0x0001_0000;
    const CALLEE: u64 = BASE;
    const CALLER: u64 = BASE + 0x20;
    const INDEPENDENT: u64 = BASE + 0x40;

    let mut code = vec![0u8; 0x50];
    code[0..2].copy_from_slice(&0x4770u16.to_le_bytes());
    let disp = (CALLEE as i64) - (CALLER as i64 + 8);
    let blx = 0xfa00_0000u32 | ((((disp >> 1) & 1) as u32) << 24) | (((disp >> 2) as u32) & 0x00ff_ffff);
    code[0x20..0x24].copy_from_slice(&blx.to_le_bytes());
    code[0x24..0x28].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    code[0x40..0x44].copy_from_slice(&0xe3a0_0001u32.to_le_bytes());
    code[0x44..0x48].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());

    let map = LoadMap::new()
        .region(LoadRegion::bytes(BASE, code).executable(true))
        .entry(LoadEntry::new(CALLER));
    let options = LoadOptions::default();
    let mut prog = Bootstrap::new(&specs_root())
        .target("ARM:LE:32:v7")
        .arm_isa(Some(ArmIsa::Arm))
        .options(&options)
        .memory_map("independent_a32_seed.bin", &map)
        .unwrap();
    prog.commit_pending_analysis().unwrap();
    let view = prog.image_view().unwrap();
    let idx = xrefs::build_in(
        &view,
        prog.arch(),
        prog.arch().translate(),
        &[CALLER, INDEPENDENT],
    );

    assert!(calls(&idx, CALLER, CALLEE), "A32 caller blx to lower Thumb callee");
    assert!(
        !calls(&idx, CALLER, INDEPENDENT),
        "independent seed is not reached by any call"
    );
    assert!(
        idx.is_decoded(INDEPENDENT)
            && !idx.is_decoded(INDEPENDENT + 2)
            && idx.is_decoded(INDEPENDENT + 4)
            && !idx.is_decoded(INDEPENDENT + 6),
        "independent A32 seed must not inherit Thumb from blx to lower callee"
    );
}

/// A direct branch cannot change mode, so an edge into a span a mapping symbol
/// states decodes in that span's mode. `t_caller` falls through `bl t_fail`
/// into a `$d` word that reads as a Thumb `b 0x02000048`, inside the `$a`
/// function `a_func`. The walk reaches it before `a_func`'s own seed and still
/// reads `a_func`'s `beq` at 0x02000048 and `b` at 0x02000054 as A32.
#[test]
fn a_branch_into_a_mapped_span_decodes_in_the_span_mode() {
    let idx = index("arm_walkmode_mapsyms_le32");
    let jumps = |site: u64, target: u64| {
        idx.refs_from_instruction(site)
            .iter()
            .any(|r| r.to == target && r.kind == XrefKind::Jump)
    };
    assert!(jumps(0x0200_0008, 0x0200_0048), "the pool word's Thumb b");
    assert!(jumps(0x0200_0048, 0x0200_0058), "a_func's A32 beq");
    assert!(jumps(0x0200_0054, 0x0200_0044), "a_func's A32 b back to its loop");
    assert!(!idx.is_decoded(0x0200_004e), "no Thumb decode inside a_func");
}

fn refs(idx: &XrefIndex, site: u64, target: u64, kind: XrefKind) -> bool {
    idx.refs_from_instruction(site)
        .iter()
        .any(|r| r.to == target && r.kind == kind)
}

/// `_start` calls the Thumb `t0` at 0x1013c with `blx` and reaches the Thumb
/// `t_ptr` at 0x10172 only through a pointer table. No symbol or call states
/// `t_ptr`'s mode, so the walk takes it up last, in the Thumb of `t0` below
/// it, as the database gives it to decompilation.
#[test]
fn an_unstated_seed_takes_the_mode_of_a_call_target_below_it() {
    let idx = query_index("arm_pointer_thumb_exe_le32");
    assert!(calls(&idx, 0x0001_0186, 0x0001_0158), "t_ptr's Thumb bl");
    assert!(refs(&idx, 0x0001_0182, 0x0001_0198, XrefKind::Jump), "t_ptr's Thumb b");
    assert!(refs(&idx, 0x0001_019e, 0x0001_0184, XrefKind::Jump), "t_ptr's Thumb blt");
}

/// A stripped static Thumb-2 libc states no mode in the file. The database's
/// modes come from the inventory, which paints the Thumb code it decoded, and
/// A32 routines such as `memset` sit low in `.text`. Here the Thumb `t_caller`
/// at 0x10020 calls the A32 `a_set` at 0x10000 with `blx`. The Thumb `t_fn`
/// above it at 0x10030 is `movs r3,#1; b.n t_common`. The database paints
/// both Thumb functions, and that paint ends the reach of the A32 the `blx`
/// wrote, so the walk decompile-all's call graph runs over the inventory
/// starts `t_fn` in the database's Thumb and keeps its tail call to `t_common`
/// at 0x10040.
#[test]
fn a_seed_the_database_paints_ignores_an_a32_call_target_below_it() {
    const BASE: u64 = 0x0001_0000;
    const A_SET: u64 = BASE;
    const T_CALLER: u64 = BASE + 0x20;
    const T_FN: u64 = BASE + 0x30;
    const T_COMMON: u64 = BASE + 0x40;

    let mut code = vec![0u8; 0x48];
    code[0..4].copy_from_slice(&0xe3a0_0000u32.to_le_bytes());
    code[4..8].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    let blx_off = ((A_SET as i64) - ((T_CALLER as i64 + 2 + 4) & !3)) as u32 & 0x01ff_ffff;
    let s = (blx_off >> 24) & 1;
    let j1 = (!(((blx_off >> 23) & 1) ^ s)) & 1;
    let j2 = (!(((blx_off >> 22) & 1) ^ s)) & 1;
    let hw1 = (0xf000 | (s << 10) | ((blx_off >> 12) & 0x3ff)) as u16;
    let hw2 = (0xc000 | (j1 << 13) | (j2 << 11) | (((blx_off >> 2) & 0x3ff) << 1)) as u16;
    let thumb: [(u64, u16); 8] = [
        (T_CALLER, 0xb510), // push {r4,lr}
        (T_CALLER + 2, hw1),
        (T_CALLER + 4, hw2), // blx a_set
        (T_CALLER + 6, 0x2000), // movs r0,#0
        (T_CALLER + 8, 0xbd10), // pop {r4,pc}
        (T_FN, 0x2301), // movs r3,#1
        (T_FN + 2, 0xe005), // b.n t_common
        (T_COMMON, 0x18c0), // adds r0,r0,r3
    ];
    for (at, hw) in thumb {
        let at = (at - BASE) as usize;
        code[at..at + 2].copy_from_slice(&hw.to_le_bytes());
    }
    code[0x42..0x44].copy_from_slice(&0x4770u16.to_le_bytes()); // bx lr

    let map = LoadMap::new()
        .region(LoadRegion::bytes(BASE, code).executable(true))
        .entry(LoadEntry::new(T_CALLER))
        .entry(LoadEntry::new(T_FN));
    let options = LoadOptions::default();
    let mut prog = Bootstrap::new(&specs_root())
        .target("ARM:LE:32:v7")
        .arm_isa(Some(ArmIsa::Arm))
        .options(&options)
        .memory_map("stripped_t2.bin", &map)
        .unwrap();
    prog.commit_pending_analysis().unwrap();
    // A memory map needs an ISA; an ELF image states none.
    prog.arch_mut().input_arm_isa_override = false;
    let code_space = prog.arch().manage().get_default_code_space().unwrap().clone();
    prog.arch()
        .with_context_db_mut(|db| {
            db.set_variable_region(
                b"TMode",
                &Address::new(code_space.clone(), T_CALLER),
                &Address::new(code_space.clone(), BASE + 0x48),
                1,
            )
        })
        .unwrap();
    let view = prog.image_view().unwrap();
    let idx = xrefs::build_in(&view, prog.arch(), prog.arch().translate(), &[T_CALLER, T_FN]);

    assert!(calls(&idx, T_CALLER + 2, A_SET), "t_caller's blx to a_set");
    assert!(refs(&idx, T_FN + 2, T_COMMON, XrefKind::Jump), "t_fn's Thumb tail call");
    assert!(!idx.is_decoded(T_FN + 4), "no A32 decode of t_fn");
}

/// The even export `arm_export` at 0x414 states A32 above the Thumb
/// `t_called` its `blx` reaches, while `t_ptr_only` at 0x398, which no symbol
/// or call states, takes `t_called`'s Thumb.
#[test]
fn an_even_function_symbol_states_a32_above_a_thumb_call_target() {
    let idx = query_index("arm_interwork_stubs_o0_le32");
    assert!(calls(&idx, 0x428, 0x360), "arm_export's blx to t_called");
    assert!(refs(&idx, 0x3a4, 0x3ac, XrefKind::Jump), "t_ptr_only's Thumb ble");
    assert!(refs(&idx, 0x3aa, 0x3b0, XrefKind::Jump), "t_ptr_only's Thumb b");
    assert!(idx.refs_from_instruction(0x3a0).is_empty(), "no A32 decode of t_ptr_only");
}

/// The Thumb `t_last`'s symbol paint at 0x10418 reaches the PLT stubs above
/// it in the database, but `t_first`'s `blx` to the stub at 0x10470 writes
/// A32 above that paint, so the walk decodes the next stub, the seed at
/// 0x10480, as A32 and reads its GOT slot.
#[test]
fn a_seed_takes_the_mode_a_blx_below_it_wrote() {
    let idx = index("arm_funcmode_stackprot_le32.so");
    assert!(calls(&idx, 0x103ac, 0x10480), "a_func's bl to the stub");
    assert!(refs(&idx, 0x10488, 0x30528, XrefKind::Read), "the stub's GOT slot");
    assert!(!idx.is_decoded(0x10482), "no Thumb decode of the stub");
}

/// Each function in this stack-protected image ends in a call to
/// `__stack_chk_fail`'s PLT stub at 0x10470, followed by its literal pool. The
/// walk stops at those calls, so it decodes no pool word as code.
#[test]
fn a_walk_stops_at_a_call_to_a_noreturn_function() {
    let idx = index("arm_funcmode_stackprot_le32.so");
    for (call, pool) in [
        (0x10304, 0x10308),
        (0x10368, 0x1036c),
        (0x103d4, 0x103d8),
        (0x1040c, 0x10410),
    ] {
        assert!(calls(&idx, call, 0x10470), "the call to __stack_chk_fail at {call:#x}");
        assert!(!idx.is_decoded(pool), "the pool word at {pool:#x}");
    }
}

/// A predicated call (`blne abort` at `0x00`, followed by `bl helper; bx lr`)
/// keeps its fall-through so the caller's normal path continues, while an
/// unconditional `bl abort` at `0x14` stops before the pool word at `0x18`
/// that the `ldr` at `0x10` loads. `abort` (`b .`) sits at `0x20` and `helper`
/// (`bx lr`) at `0x30`.
#[test]
fn a_predicated_call_to_a_noreturn_function_keeps_its_fall_through() {
    const BASE: u64 = 0x0001_0000;
    const GUARDED: u64 = BASE;
    const UNCOND: u64 = BASE + 0x10;
    const ABORT: u64 = BASE + 0x20;
    const HELPER: u64 = BASE + 0x30;

    let a32_bl = |cond: u32, from: u64, to: u64| -> u32 {
        let disp = (((to as i64) - (from as i64 + 8)) >> 2) as u32;
        (cond << 28) | 0x0b00_0000 | (disp & 0x00ff_ffff)
    };
    let words: [u32; 16] = [
        a32_bl(0x1, GUARDED, ABORT),
        a32_bl(0xe, GUARDED + 4, HELPER),
        0xe12f_ff1e,
        0xe1a0_0000,
        0xe59f_0000, // ldr r0, [pc, #0]: the pool word at 0x18
        a32_bl(0xe, UNCOND + 4, ABORT),
        0xe1a0_0000,
        0xe1a0_0000,
        0xeaff_fffe,
        0xe1a0_0000,
        0xe1a0_0000,
        0xe1a0_0000,
        0xe12f_ff1e,
        0xe1a0_0000,
        0xe1a0_0000,
        0xe1a0_0000,
    ];
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let map = LoadMap::new()
        .region(LoadRegion::bytes(BASE, code).executable(true))
        .entry(LoadEntry::new(GUARDED).named("guarded"))
        .entry(LoadEntry::new(UNCOND).named("uncond"))
        .entry(LoadEntry::new(ABORT).named("abort"))
        .entry(LoadEntry::new(HELPER).named("helper"));

    let options = LoadOptions::default();
    let mut prog = Bootstrap::new(&specs_root())
        .target("ARM:LE:32:v7")
        .arm_isa(Some(ArmIsa::Arm))
        .options(&options)
        .memory_map("pred_noreturn.bin", &map)
        .unwrap();
    prog.commit_pending_analysis().unwrap();

    let code_space = prog.arch().manage().get_default_code_space().unwrap().clone();
    let abort_addr = Address::new(code_space, ABORT);
    let (abort_sid, _) = prog
        .arch()
        .symboltab
        .find_function_across_scopes(&abort_addr)
        .expect("abort function symbol");
    prog.arch_mut()
        .symboltab
        .set_function_no_return(abort_sid, true);
    assert!(
        prog.arch()
            .symboltab
            .function_is_no_return_across_scopes(&abort_addr),
        "abort must be marked no-return"
    );

    let view = prog.image_view().unwrap();
    let idx = xrefs::build_in(
        &view,
        prog.arch(),
        prog.arch().translate(),
        &[GUARDED, UNCOND, ABORT, HELPER],
    );
    assert!(calls(&idx, GUARDED, ABORT), "guarded calls abort conditionally");
    assert!(
        calls(&idx, GUARDED + 4, HELPER),
        "predicated blne abort must keep its fall-through to bl helper"
    );
    assert!(calls(&idx, UNCOND + 4, ABORT), "uncond calls abort unconditionally");
    assert!(
        !idx.is_decoded(UNCOND + 8),
        "unconditional bl abort must stop before the pool word its ldr loads"
    );
}

fn a32_bl(from: u64, to: u64) -> u32 {
    let disp = (((to as i64) - (from as i64 + 8)) >> 2) as u32;
    0xeb00_0000 | (disp & 0x00ff_ffff)
}

/// The index over A32 `words` at `base`, walked from `seeds`, with `abort`
/// marked no-return.
fn abort_walk(base: u64, words: &[u32], abort: u64, seeds: &[u64]) -> XrefIndex {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut map = LoadMap::new().region(LoadRegion::bytes(base, code).executable(true));
    for &seed in seeds {
        let name = if seed == abort { "abort".to_string() } else { format!("f_{seed:x}") };
        map = map.entry(LoadEntry::new(seed).named(&name));
    }
    let options = LoadOptions::default();
    let mut prog = Bootstrap::new(&specs_root())
        .target("ARM:LE:32:v7")
        .arm_isa(Some(ArmIsa::Arm))
        .options(&options)
        .memory_map("pool_noreturn.bin", &map)
        .unwrap();
    prog.commit_pending_analysis().unwrap();

    let code_space = prog.arch().manage().get_default_code_space().unwrap().clone();
    let abort_addr = Address::new(code_space, abort);
    let (abort_sid, _) = prog
        .arch()
        .symboltab
        .find_function_across_scopes(&abort_addr)
        .expect("abort function symbol");
    prog.arch_mut()
        .symboltab
        .set_function_no_return(abort_sid, true);

    let view = prog.image_view().unwrap();
    xrefs::build_in(&view, prog.arch(), prog.arch().translate(), seeds)
}

/// The walk stops at `bl abort` at `0x04` but, once nothing else is left,
/// resumes past the pool word at `0x08` that the `ldr` at `0x00` loads: the
/// uncalled code at `0x0c` (`bl helper; bx lr`) is still indexed, and the pool
/// word is never decoded. `abort` (`b .`) sits at `0x20` and `helper` at `0x30`.
#[test]
fn a_walk_resumes_past_the_pool_after_a_noreturn_call() {
    const BASE: u64 = 0x0001_0000;
    const UNCOND: u64 = BASE;
    const ABORT: u64 = BASE + 0x20;
    const HELPER: u64 = BASE + 0x30;

    let mut words = [0xe1a0_0000u32; 16];
    words[0] = 0xe59f_0000; // ldr r0, [pc, #0]: the pool word at 0x08
    words[1] = a32_bl(UNCOND + 4, ABORT);
    words[2] = 0x0a00_0010; // pool word; reads as beq 0x50
    words[3] = a32_bl(UNCOND + 0xc, HELPER);
    words[4] = 0xe12f_ff1e;
    words[8] = 0xeaff_fffe;
    words[12] = 0xe12f_ff1e;
    let idx = abort_walk(BASE, &words, ABORT, &[UNCOND, ABORT, HELPER]);
    assert!(calls(&idx, UNCOND + 4, ABORT), "uncond calls abort");
    assert!(!idx.is_decoded(UNCOND + 8), "the pool word after bl abort is not decoded");
    assert!(calls(&idx, UNCOND + 0xc, HELPER), "the uncalled code past the pool is indexed");
}

/// A `vldr` literal files no Read row, so the pool after `bl abort` at `0x0c`
/// has an unread word at `0x14` between the words the `ldr`s at `0x00` and
/// `0x08` load. The walk resumes past the whole pool, at `0x1c`, and never
/// decodes the word at `0x14`, which reads as `beq 0x5c`.
#[test]
fn a_resume_steps_over_a_pool_word_only_a_vldr_loads() {
    const BASE: u64 = 0x0001_0000;
    const UNCOND: u64 = BASE;
    const ABORT: u64 = BASE + 0x30;
    const HELPER: u64 = BASE + 0x40;

    let mut words = [0xe1a0_0000u32; 24];
    words[0] = 0xe59f_0008; // ldr r0, [pc, #8]: the pool word at 0x10
    words[1] = 0xed9f_0a02; // vldr s0, [pc, #8]: the pool word at 0x14
    words[2] = 0xe59f_1008; // ldr r1, [pc, #8]: the pool word at 0x18
    words[3] = a32_bl(UNCOND + 0xc, ABORT);
    words[4] = 0x0000_1234;
    words[5] = 0x0a00_0010; // reads as beq 0x5c
    words[6] = 0x0000_5678;
    words[7] = a32_bl(UNCOND + 0x1c, HELPER);
    words[8] = 0xe12f_ff1e;
    words[12] = 0xeaff_fffe;
    words[16] = 0xe12f_ff1e;
    let idx = abort_walk(BASE, &words, ABORT, &[UNCOND, ABORT, HELPER]);
    assert!(calls(&idx, UNCOND + 0xc, ABORT), "uncond calls abort");
    assert!(!idx.is_decoded(UNCOND + 0x14), "the vldr's pool word is not decoded");
    assert!(calls(&idx, UNCOND + 0x1c, HELPER), "the uncalled code past the pool is indexed");
}
