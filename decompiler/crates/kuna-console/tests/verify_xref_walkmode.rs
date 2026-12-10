//! A reference walk decodes each instruction in the mode its edge carries.
//!
//! A `blx imm` commits its target's mode from the target up to the next point
//! where the mode was set. With the default options a stripped image has no
//! such point, so when the caller lies above its callee the commit reaches the
//! caller's own next instruction and any independent seed above it. The walk
//! masks automatic `TMode` writes and decodes each instruction in the mode its
//! edge carries, not a `blx`'s leaked mode.
//!
//! An unconditional direct call to a function the program marks no-return ends
//! fall-through: the bytes after it are a literal pool or another function,
//! not the caller. A predicated call to the same no-return function keeps its
//! fall-through.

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
    let path = fixture(name);
    let specs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../specs");
    let specs = vec![specs.canonicalize().unwrap().to_str().unwrap().to_string()];
    let mut prog = bootstrap_from_object(path.to_str().unwrap(), "", &specs)
        .expect("bootstrap fixture with built processor specs");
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
/// caller, because `TMode` writes are masked.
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
/// unconditional `bl abort` at `0x10` stops before its trailing pool word at
/// `0x14`. `abort` (`b .`) sits at `0x20` and `helper` (`bx lr`) at `0x30`.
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
        a32_bl(0xe, UNCOND, ABORT),
        0xe1a0_0000,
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
    assert!(calls(&idx, UNCOND, ABORT), "uncond calls abort unconditionally");
    assert!(
        !idx.is_decoded(UNCOND + 4),
        "unconditional bl abort must stop before the trailing pool word"
    );
}
