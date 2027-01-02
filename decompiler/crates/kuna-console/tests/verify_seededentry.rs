//! A function entry seeded before the analysis commit starts discovery, in the
//! processor context it states, on an ELF and on a headerless image;
//! `remove_function` takes a function back out.
//!
//! Fixture: `seededentry_le32`, a stripped ARM32 ELF whose `_start` returns at
//! once, followed by a Thumb caller and callee and an A32 caller and callee that
//! nothing names or reaches.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use crate::common;

use kuna_base::address::Address;
use kuna_analysis::kuna_namesource::NameSource;
use kuna_console::engine::{
    ArmIsa, Bootstrap, ConsoleProgram, EntrySeed, EntrySelector, LoadEntry, LoadMap, LoadRegion,
};
use kuna_console::project::{decompile_entry, DecompileOptions};
use kuna_decomp::kuna_loadoptions::LoadOptions;
use kuna_decomp::kuna_memoryspecs::SpecRoot;
use kuna_sleigh::loadimage::section_flags;

const START: u64 = 0x10100;
const THUMB_CALLER: u64 = 0x10110;
const THUMB_CALLEE: u64 = 0x10120;
const ARM_CALLER: u64 = 0x10130;
const ARM_CALLEE: u64 = 0x10140;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn specs() -> [SpecRoot; 1] {
    [repo_root().join("specs").into()]
}

fn fixture() -> PathBuf {
    repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures/seededentry_le32")
}

fn commit(mut prog: ConsoleProgram) -> ConsoleProgram {
    prog.arch_mut().set_kuna_option("fast_funcdisc", "on").unwrap();
    prog.commit_pending_analysis().unwrap();
    prog
}

fn arm_seed(prog: &ConsoleProgram, vma: u64, isa: Option<ArmIsa>) -> EntrySeed {
    let seed = EntrySeed::new(code(prog, vma));
    match isa {
        Some(ArmIsa::Arm) => seed.context("TMode", 0),
        Some(ArmIsa::Thumb) => seed.context("TMode", 1),
        None => seed,
    }
}

/// The fixture, with `seeds` seeded before the commit.
fn elf(seeds: &[(u64, Option<ArmIsa>)]) -> ConsoleProgram {
    let mut prog = Bootstrap::new(&specs())
        .options(&LoadOptions::default())
        .object(fixture().to_str().unwrap())
        .unwrap();
    for &(vma, isa) in seeds {
        let seed = arm_seed(&prog, vma, isa);
        prog.seed_function(seed).unwrap();
    }
    commit(prog)
}

/// `image` at 0 as one executable region in `isa`, with the load map's
/// `entries`, and `seeds` seeded before the commit.
fn raw(
    image: &[u8],
    isa: ArmIsa,
    entries: &[u64],
    seeds: &[(u64, Option<ArmIsa>)],
) -> ConsoleProgram {
    let bytes: Arc<[u8]> = image.into();
    let mut map = LoadMap::new().region(LoadRegion::bytes(0, bytes).executable(true));
    for &entry in entries {
        map = map.entry(LoadEntry::new(entry));
    }
    let mut prog = Bootstrap::new(&specs())
        .target("ARM:LE:32:v8")
        .arm_isa(Some(isa))
        .options(&LoadOptions::default())
        .memory_map("image.bin", &map)
        .unwrap();
    for &(vma, isa) in seeds {
        let seed = arm_seed(&prog, vma, isa);
        prog.seed_function(seed).unwrap();
    }
    commit(prog)
}

fn code(prog: &ConsoleProgram, vma: u64) -> Address {
    Address::new(Rc::clone(prog.arch().manage().get_default_code_space().unwrap()), vma)
}

fn functions(prog: &ConsoleProgram) -> Vec<(u64, u64)> {
    prog.function_entries_executable().into_iter().map(|e| (e.addr.get_offset(), e.size)).collect()
}

fn listed(prog: &ConsoleProgram, vma: u64) -> bool {
    functions(prog).iter().any(|&(at, _)| at == vma)
}

fn extent(prog: &ConsoleProgram, vma: u64) -> u64 {
    functions(prog).into_iter().find(|&(at, _)| at == vma).unwrap().1
}

fn context_at(prog: &ConsoleProgram, var: &str, vma: u64) -> u32 {
    let at = code(prog, vma);
    prog.arch().with_context_db_mut(|db| db.get_variable_value(var.as_bytes(), &at)).unwrap()
}

fn thumb_at(prog: &ConsoleProgram, vma: u64) -> bool {
    context_at(prog, "TMode", vma) == 1
}

fn decompile(prog: &mut ConsoleProgram, vma: u64) -> String {
    try_decompile(prog, vma).unwrap_or_else(|error| panic!("{vma:#x}: {error}"))
}

fn try_decompile(prog: &mut ConsoleProgram, vma: u64) -> Result<String, String> {
    let entry = prog
        .function_entries_canonical()
        .into_iter()
        .find(|e| e.addr.get_offset() == vma)
        .unwrap_or_else(|| panic!("no function at {vma:#x}"));
    let result = decompile_entry(prog, entry, &DecompileOptions::default());
    result.code.ok_or_else(|| result.error.unwrap_or_default())
}

fn decodes(c: &str) -> bool {
    !c.contains("halt_") && !c.contains("Bad instruction")
}

#[test]
fn an_elf_walk_starts_from_a_seeded_entry() {
    let plain = elf(&[]);
    for vma in [THUMB_CALLER, THUMB_CALLEE, ARM_CALLER, ARM_CALLEE] {
        assert!(!listed(&plain, vma), "{vma:#x} is reached by nothing");
    }
    let mut seeded = elf(&[(ARM_CALLER, None)]);
    assert!(listed(&seeded, ARM_CALLER));
    assert!(listed(&seeded, ARM_CALLEE), "the walk follows the seed's call");
    assert_eq!(extent(&seeded, ARM_CALLER), ARM_CALLEE - ARM_CALLER);
    assert!(decompile(&mut seeded, ARM_CALLER).contains("sub_10140();"));
    assert!(decompile(&mut seeded, ARM_CALLEE).contains("return 0x2a;"));
}

#[test]
fn a_thumb_seed_decodes_as_thumb_with_its_callee() {
    let mut prog = elf(&[(THUMB_CALLER, Some(ArmIsa::Thumb))]);
    assert!(listed(&prog, THUMB_CALLEE), "the walk follows the Thumb bl");
    for vma in [THUMB_CALLER, THUMB_CALLER + 2, THUMB_CALLER + 6, THUMB_CALLEE, THUMB_CALLEE + 2] {
        assert!(thumb_at(&prog, vma), "{vma:#x}");
    }
    assert!(!thumb_at(&prog, START));
    assert!(!thumb_at(&prog, ARM_CALLER));
    let caller = decompile(&mut prog, THUMB_CALLER);
    assert!(caller.contains("sub_10120();") && decodes(&caller), "{caller}");
    assert!(decompile(&mut prog, THUMB_CALLEE).contains("return 7;"));
    assert!(decodes(&decompile(&mut prog, START)));
}

#[test]
fn a_thumb_seed_works_with_full_listing_and_armwalkmode() {
    let mut prog = Bootstrap::new(&specs())
        .options(&LoadOptions::default())
        .object(fixture().to_str().unwrap())
        .unwrap();
    let at = code(&prog, THUMB_CALLER);
    prog.seed_function(EntrySeed::new(at).context("TMode", 1)).unwrap();
    prog.arch_mut().set_kuna_option("listing", "on").unwrap();
    prog.arch_mut().set_kuna_option("funcstart_patterns", "on").unwrap();
    prog.commit_pending_analysis().unwrap();
    assert!(listed(&prog, THUMB_CALLER) && listed(&prog, THUMB_CALLEE));
    assert!(thumb_at(&prog, THUMB_CALLER));
    assert!(thumb_at(&prog, THUMB_CALLEE));
    let caller = decompile(&mut prog, THUMB_CALLER);
    assert!(caller.contains("sub_10120();") && decodes(&caller), "{caller}");
    assert!(decompile(&mut prog, THUMB_CALLEE).contains("return 7;"));
}

/// A32 at 0 (`bx lr`); Thumb at 0x100 (`push {lr}; bl 0x110; pop {pc}`) and
/// 0x110 (`bx lr`); A32 at 0x120 (`mov r0,#1; bx lr`).
fn arm_image_with_thumb() -> Vec<u8> {
    let mut image = vec![0u8; 0x130];
    image[0..4].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    for (i, h) in [0xb500u16, 0xf000, 0xf805, 0xbd00].iter().enumerate() {
        image[0x100 + 2 * i..0x102 + 2 * i].copy_from_slice(&h.to_le_bytes());
    }
    image[0x110..0x112].copy_from_slice(&0x4770u16.to_le_bytes());
    image[0x120..0x124].copy_from_slice(&0xe3a0_0001u32.to_le_bytes());
    image[0x124..0x128].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    image
}

/// Thumb at 0 (`bx lr`); A32 at 0x100 (`push {lr}; bl 0x110; pop {pc}`) and
/// 0x110 (`bx lr`); Thumb at 0x120 (`movs r0,#1; bx lr`).
fn thumb_image_with_arm() -> Vec<u8> {
    let mut image = vec![0u8; 0x130];
    image[0..2].copy_from_slice(&0x4770u16.to_le_bytes());
    for (i, w) in [0xe52d_e004u32, 0xeb00_0001, 0xe49d_f004].iter().enumerate() {
        image[0x100 + 4 * i..0x104 + 4 * i].copy_from_slice(&w.to_le_bytes());
    }
    image[0x110..0x114].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    image[0x120..0x122].copy_from_slice(&0x2001u16.to_le_bytes());
    image[0x122..0x124].copy_from_slice(&0x4770u16.to_le_bytes());
    image
}

#[test]
fn a_headerless_seed_keeps_its_mode_past_the_images_own() {
    let cases = [
        (ArmIsa::Arm, ArmIsa::Thumb, arm_image_with_thumb(), vec![0, 0x120]),
        (ArmIsa::Thumb, ArmIsa::Arm, thumb_image_with_arm(), vec![0, 0x120]),
    ];
    for (isa, mode, image, entries) in cases {
        let plain = raw(&image, isa, &entries, &[]);
        assert!(!listed(&plain, 0x110), "{isa:?}");
        let mut prog = raw(&image, isa, &entries, &[(0x100, Some(mode))]);
        assert!(listed(&prog, 0x100) && listed(&prog, 0x110), "{isa:?}: {:?}", functions(&prog));
        let thumb = mode == ArmIsa::Thumb;
        assert_eq!(thumb_at(&prog, 0x100), thumb, "{isa:?}");
        assert_eq!(thumb_at(&prog, 0x110), thumb, "{isa:?}");
        assert_eq!(thumb_at(&prog, 0x120), !thumb, "{isa:?}");
        let caller = decompile(&mut prog, 0x100);
        assert!(caller.contains("sub_110();") && decodes(&caller), "{isa:?}: {caller}");
        assert!(decompile(&mut prog, 0x110).contains("return;"), "{isa:?}");
        assert!(decompile(&mut prog, 0x120).contains("return 1;"), "{isa:?}");
    }
}

#[test]
fn a_headerless_seed_runs_raw_discovery_even_with_no_remaining_map_entries() {
    let image = arm_image_with_thumb();
    let bytes: Arc<[u8]> = image.into();
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, bytes).executable(true))
        .entry(LoadEntry::new(0));
    let mut prog = Bootstrap::new(&specs())
        .target("ARM:LE:32:v8")
        .arm_isa(Some(ArmIsa::Arm))
        .options(&LoadOptions::default())
        .memory_map("image.bin", &map)
        .unwrap();
    assert!(prog.remove_function(0).unwrap());
    let at = code(&prog, 0x100);
    prog.seed_function(EntrySeed::new(at).context("TMode", 1)).unwrap();
    let mut prog = commit(prog);
    assert!(!listed(&prog, 0), "removed map entry stays absent");
    assert!(listed(&prog, 0x100) && listed(&prog, 0x110), "{:?}", functions(&prog));
    assert!(thumb_at(&prog, 0x100));
    assert!(thumb_at(&prog, 0x110));
    assert!(!thumb_at(&prog, 0x120), "image's Arm hint is preserved even with no map entries");
    let caller = decompile(&mut prog, 0x100);
    assert!(caller.contains("sub_110();") && decodes(&caller), "{caller}");
}

#[test]
fn removing_a_seeded_function_restores_the_inventory_and_the_mode() {
    let plain = elf(&[]);
    let mut prog = elf(&[]);
    let at = code(&prog, THUMB_CALLER);
    prog.seed_function(EntrySeed::new(at).context("TMode", 1)).unwrap();
    assert!(thumb_at(&prog, THUMB_CALLER));
    assert_eq!(extent(&prog, START), THUMB_CALLER - START);
    assert!(prog.remove_function(THUMB_CALLER).unwrap());
    assert_eq!(functions(&prog), functions(&plain));
    assert!(!thumb_at(&prog, THUMB_CALLER));
    assert!(!prog.is_declared_entry(THUMB_CALLER));
    assert!(!prog.remove_function(THUMB_CALLER).unwrap());
}

#[test]
fn removing_a_discovered_function_lets_the_one_before_it_run_on() {
    let mut prog = elf(&[(ARM_CALLER, None)]);
    assert!(prog.remove_function(ARM_CALLEE).unwrap());
    assert!(!listed(&prog, ARM_CALLEE));
    assert!(prog.function_entries_canonical().iter().all(|e| e.addr.get_offset() != ARM_CALLEE));
    assert!(extent(&prog, ARM_CALLER) > ARM_CALLEE - ARM_CALLER);
}

/// [`arm_image_with_thumb`] with the Thumb caller's `bl` made a `blx` to an A32
/// callee (`bx lr`) at 0x110.
fn arm_image_with_thumb_blx() -> Vec<u8> {
    let mut image = arm_image_with_thumb();
    image[0x102..0x106].copy_from_slice(&[0x00, 0xf0, 0x06, 0xe8]);
    image[0x110..0x114].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    image
}

/// [`thumb_image_with_arm`] with the A32 caller's `bl` made a `blx` to a Thumb
/// callee (`bx lr`) at 0x110.
fn thumb_image_with_arm_blx() -> Vec<u8> {
    let mut image = thumb_image_with_arm();
    image[0x104..0x108].copy_from_slice(&0xfa00_0001u32.to_le_bytes());
    image[0x110..0x114].copy_from_slice(&[0x70, 0x47, 0, 0]);
    image
}

#[test]
fn a_seeds_mode_stops_at_a_blx() {
    let cases = [
        (ArmIsa::Arm, ArmIsa::Thumb, arm_image_with_thumb_blx()),
        (ArmIsa::Thumb, ArmIsa::Arm, thumb_image_with_arm_blx()),
    ];
    for (isa, mode, image) in cases {
        let mut prog = raw(&image, isa, &[0, 0x120], &[(0x100, Some(mode))]);
        let thumb = mode == ArmIsa::Thumb;
        assert_eq!(thumb_at(&prog, 0x100), thumb, "{isa:?}");
        assert_eq!(thumb_at(&prog, 0x110), !thumb, "{isa:?}: the blx callee keeps the image's mode");
        let caller = decompile(&mut prog, 0x100);
        assert!(caller.contains("sub_110();") && decodes(&caller), "{isa:?}: {caller}");
        assert!(decompile(&mut prog, 0x110).contains("return;"), "{isa:?}");
    }
}

#[test]
fn removing_a_seed_after_the_commit_restores_the_images_mode() {
    for (isa, mode, image) in [
        (ArmIsa::Arm, ArmIsa::Thumb, arm_image_with_thumb()),
        (ArmIsa::Thumb, ArmIsa::Arm, thumb_image_with_arm()),
    ] {
        let mut prog = raw(&image, isa, &[0, 0x120], &[(0x100, Some(mode))]);
        assert!(prog.remove_function(0x100).unwrap());
        for at in [0x100, 0x110, 0x120] {
            assert_eq!(thumb_at(&prog, at), isa == ArmIsa::Thumb, "{isa:?} {at:#x}");
        }
    }
}

/// Two Thumb callers (at 0x100 and 0x118) both calling the same Thumb callee at
/// 0x110 via `bl`, inside an A32 image.
fn arm_image_with_two_thumb_callers() -> Vec<u8> {
    let mut image = arm_image_with_thumb();
    image.resize(0x130, 0);
    // 0x118: push {lr}; bl 0x110; pop {pc}
    // Thumb-2 BL from 0x11a to 0x110: offset = 0x110 - 0x11e = -14 = 0x1fffff2
    // s=1, imm10=0x3ff, j1=1, j2=1, imm11=0x7f9 -> hi=0xf7ff, lo=0xfff9
    for (i, h) in [0xb500u16, 0xf7ff, 0xfff9, 0xbd00].iter().enumerate() {
        image[0x118 + 2 * i..0x11a + 2 * i].copy_from_slice(&h.to_le_bytes());
    }
    image
}

#[test]
fn removing_overlapping_seeds_in_fifo_order_restores_the_shared_callee_mode() {
    let image = arm_image_with_two_thumb_callers();
    let mut prog = raw(
        &image,
        ArmIsa::Arm,
        &[0],
        &[(0x100, Some(ArmIsa::Thumb)), (0x118, Some(ArmIsa::Thumb))],
    );
    assert!(thumb_at(&prog, 0x100));
    assert!(thumb_at(&prog, 0x110));
    assert!(thumb_at(&prog, 0x118));

    // Removing the first seed leaves the second seed and shared callee Thumb.
    assert!(prog.remove_function(0x100).unwrap());
    assert!(!thumb_at(&prog, 0x100));
    assert!(thumb_at(&prog, 0x110));
    assert!(thumb_at(&prog, 0x118));

    // Removing the second seed restores the shared callee back to Arm too.
    assert!(prog.remove_function(0x118).unwrap());
    for at in [0x100, 0x110, 0x118] {
        assert!(!thumb_at(&prog, at), "{at:#x} should revert to Arm");
    }
}

#[test]
fn seeded_discovery_respects_exact_boundaries_and_remove_works_after_apply() {
    // Non-strict: ARM_CALLER (0x10130) is seeded and calls ARM_CALLEE (0x10140).
    // Placing [0x10130, 0x10148) as one exact boundary suppresses ARM_CALLEE
    // while keeping ARM_CALLER as one whole function.
    let mut prog = Bootstrap::new(&specs())
        .options(&LoadOptions::default())
        .object(fixture().to_str().unwrap())
        .unwrap();
    prog.set_exact_boundaries(&[(ARM_CALLER, ARM_CALLEE + 8)], false);
    let at = code(&prog, ARM_CALLER);
    prog.seed_function(at.clone()).unwrap();
    let mut prog = commit(prog);
    prog.declare_function(at, None, (ARM_CALLEE + 8 - ARM_CALLER) as i32, NameSource::Declared).unwrap();
    let report = prog.apply_exact_boundaries();
    assert_eq!(report.ranges, 1);
    assert_eq!(report.inside, 1, "discovered ARM_CALLEE inside boundary range is dropped");
    assert!(listed(&prog, ARM_CALLER));
    assert!(!listed(&prog, ARM_CALLEE));
    assert_eq!(extent(&prog, ARM_CALLER), ARM_CALLEE + 8 - ARM_CALLER);

    assert!(prog.remove_function(ARM_CALLER).unwrap());
    assert!(!listed(&prog, ARM_CALLER));

    // Strict: boundary covers only START; ARM_CALLER is explicitly seeded
    // (declared) so it stays, while its discovered callee ARM_CALLEE is dropped
    // and reported as unlisted.
    let mut strict = Bootstrap::new(&specs())
        .options(&LoadOptions::default())
        .object(fixture().to_str().unwrap())
        .unwrap();
    strict.set_exact_boundaries(&[(START, START + 4)], true);
    let at = code(&strict, ARM_CALLER);
    strict.seed_function(at).unwrap();
    let mut strict = commit(strict);
    let start_addr = code(&strict, START);
    strict.declare_function(start_addr, None, 4, NameSource::Declared).unwrap();
    let report = strict.apply_exact_boundaries();
    assert!(report.strict);
    assert!(listed(&strict, START));
    assert!(listed(&strict, ARM_CALLER), "caller-seeded entry stays declared under strict mode");
    assert!(!listed(&strict, ARM_CALLEE), "unlisted discovered callee is dropped under strict mode");
    assert!(
        report.unlisted.iter().any(|&(vma, _)| vma == ARM_CALLEE),
        "unlisted report names dropped callee: {:?}",
        report.unlisted
    );
}

#[test]
fn remove_function_before_commit_drops_a_pending_synthetic_entry() {
    let image = arm_image_with_thumb();
    let bytes: Arc<[u8]> = image.into();
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, bytes).executable(true))
        .entry(LoadEntry::new(0))
        .entry(LoadEntry::new(0x120).named("helper"));
    let mut prog = Bootstrap::new(&specs())
        .target("ARM:LE:32:v8")
        .arm_isa(Some(ArmIsa::Arm))
        .options(&LoadOptions::default())
        .memory_map("image.bin", &map)
        .unwrap();
    assert!(prog.remove_function(0x120).unwrap());
    assert!(!prog.remove_function(0x120).unwrap());
    let prog = commit(prog);
    assert!(listed(&prog, 0));
    assert!(!listed(&prog, 0x120));
}

#[test]
fn seed_and_remove_work_on_non_arm_architectures() {
    // x86-64: 0x0: call 0x10; ret | 0x10: mov eax, 7; ret | 0x18: ret
    let mut image = vec![0x90u8; 0x20];
    image[0..6].copy_from_slice(&[0xe8, 0x0b, 0x00, 0x00, 0x00, 0xc3]);
    image[0x10..0x16].copy_from_slice(&[0xb8, 0x07, 0x00, 0x00, 0x00, 0xc3]);
    image[0x18] = 0xc3;
    let bytes: Arc<[u8]> = image.into();
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, bytes).executable(true))
        .entry(LoadEntry::new(0x18));
    let mut prog = Bootstrap::new(&specs())
        .target("x86:LE:64:default")
        .options(&LoadOptions::default())
        .memory_map("image.bin", &map)
        .unwrap();
    let at = code(&prog, 0);
    // Plain Address seeds discovery with zero ISA-specific arguments.
    prog.seed_function(at).unwrap();
    let mut prog = commit(prog);
    assert!(listed(&prog, 0) && listed(&prog, 0x10), "{:?}", functions(&prog));
    assert!(decompile(&mut prog, 0x10).contains("return 7;"));
    assert!(prog.remove_function(0x10).unwrap());
    assert!(!listed(&prog, 0x10));
}

#[test]
fn mips16_seed_with_isa_mode_context_decodes_and_restores_on_remove() {
    // Big-endian MIPS32 image:
    //   0x00: MIPS32 `jr $ra; nop` (0x03e00008, 0x00000000)
    //   0x20: MIPS16 `m16_square(n) = n * n + 3` (`ec98 ea12 e820 4a03`)
    let mut image = vec![0u8; 0x40];
    image[0x00..0x04].copy_from_slice(&0x03e0_0008u32.to_be_bytes());
    image[0x20..0x28].copy_from_slice(&[0xec, 0x98, 0xea, 0x12, 0xe8, 0x20, 0x4a, 0x03]);
    let bytes: Arc<[u8]> = image.into();
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, bytes).executable(true))
        .entry(LoadEntry::new(0x00));
    let mut prog = Bootstrap::new(&specs())
        .target("MIPS:BE:32:default")
        .options(&LoadOptions::default())
        .memory_map("mips.bin", &map)
        .unwrap();
    let at = code(&prog, 0x20);
    prog.seed_function(EntrySeed::new(at).context("ISA_MODE", 1)).unwrap();
    let mut prog = commit(prog);

    assert_eq!(context_at(&prog, "ISA_MODE", 0x00), 0, "MIPS32 entry stays ISA_MODE=0");
    assert_eq!(context_at(&prog, "ISA_MODE", 0x20), 1, "seeded MIPS16 entry gets ISA_MODE=1");
    let c = decompile(&mut prog, 0x20);
    assert!(c.contains("+ 3") && decodes(&c), "expected MIPS16 n*n+3, got:\n{c}");

    assert!(prog.remove_function(0x20).unwrap());
    assert!(!listed(&prog, 0x20));
    assert_eq!(context_at(&prog, "ISA_MODE", 0x20), 0, "removing seed restores ISA_MODE=0");
}

/// A seed's context must not cost the rest of the image the modes its own
/// `jalx` commits.
#[test]
fn a_mips_seed_keeps_the_modes_the_images_calls_commit() {
    for (seed, vma) in [(None, 0x30), (Some(0), 0x30), (Some(0), 0)] {
        let mut prog = mips_image_with_mips16();
        if let Some(mode) = seed {
            let at = code(&prog, vma);
            prog.seed_function(EntrySeed::new(at).context("ISA_MODE", mode)).unwrap();
        }
        let mut prog = commit(prog);
        assert!(listed(&prog, 0x20), "{seed:?} {vma:#x}: {:?}", functions(&prog));
        assert_eq!(context_at(&prog, "ISA_MODE", 0x20), 1, "{seed:?} {vma:#x}");
        let c = decompile(&mut prog, 0x20);
        assert!(c.contains("+ 3") && decodes(&c), "{seed:?} {vma:#x}: {c}");
        if seed.is_some() {
            assert_eq!(context_at(&prog, "ISA_MODE", vma), 0, "{vma:#x}");
            assert!(prog.remove_function(vma).unwrap());
            assert_eq!(context_at(&prog, "ISA_MODE", 0x20), 1, "{vma:#x} removed");
        }
    }
}

/// A seeded walk changes the mode of the code it decodes and of nothing else,
/// where a `blx` commit fills every byte up to the next change point.
#[test]
fn a_seed_keeps_the_mode_of_code_it_does_not_reach() {
    let put = |bytes: &mut [u8], vma: u64, words: &[u32]| {
        for (i, w) in words.iter().enumerate() {
            let at = (vma - START) as usize + 0x100 + 4 * i;
            bytes[at..at + 4].copy_from_slice(&w.to_le_bytes());
        }
    };
    // The seed `stmdb sp!,{r11,lr}; blx 0x10110; ldmia sp!,{r11,pc}` calls the
    // Thumb `bx lr` below an A32 `mov r0,#7; bx lr` nothing reaches.
    let mut calls = std::fs::read(fixture()).unwrap();
    put(&mut calls, THUMB_CALLER, &[0x0000_4770, 0, 0, 0]);
    put(&mut calls, THUMB_CALLEE, &[0xe3a0_0007, 0xe12f_ff1e]);
    put(&mut calls, ARM_CALLER, &[0xe92d_4800, 0xfaff_fff5, 0xe8bd_8800]);
    // `_start` calls the Thumb code, whose mode reaches the Thumb `bx lr` at
    // 0x10140 past the seed at 0x10120.
    let mut called = std::fs::read(fixture()).unwrap();
    put(&mut called, START, &[0xfa00_0002, 0xe12f_ff1e]);
    put(&mut called, ARM_CALLER, &[0x0000_4770, 0, 0, 0]);
    put(&mut called, ARM_CALLEE, &[0x0000_4770, 0]);
    let cases = [
        (calls, ARM_CALLER, 0, ARM_CALLER..ARM_CALLER + 0xc, THUMB_CALLER..THUMB_CALLER + 2),
        (called, THUMB_CALLEE, 1, THUMB_CALLEE..THUMB_CALLEE + 4, 0..0),
    ];
    for (bytes, vma, mode, own, callee) in cases {
        let tmp = TempFile::write("kuna_seededentry_reach", &bytes);
        let load = || {
            Bootstrap::new(&specs()).options(&LoadOptions::default()).object(tmp.as_str()).unwrap()
        };
        let plain = commit(load());
        let mut prog = load();
        let at = code(&prog, vma);
        prog.seed_function(EntrySeed::new(at).context("TMode", mode)).unwrap();
        let prog = commit(prog);
        for at in (START..0x10148).step_by(2) {
            let want = if own.contains(&at) {
                mode == 1
            } else if callee.contains(&at) {
                mode == 0
            } else {
                thumb_at(&plain, at)
            };
            assert_eq!(thumb_at(&prog, at), want, "seed {vma:#x}: {at:#x}");
        }
    }
}

/// Every function the image lists, with the mode it is read in.
fn listed_modes(prog: &ConsoleProgram, var: &str) -> Vec<(u64, u32)> {
    functions(prog).into_iter().map(|(at, _)| (at, context_at(prog, var, at))).collect()
}

/// Seed every listed function of what `load` builds, in the mode it is read in
/// and in the other one, before and after the commit: every other function keeps
/// its start, its mode and its code, and the right mode changes nothing at all.
/// A caller's C follows the callee it reads, so a seed read in the other mode is
/// not compared in the functions that name it.
fn seeds_leave_the_other_functions_alone(
    what: &str,
    var: &str,
    preset: Option<&str>,
    load: &dyn Fn() -> ConsoleProgram,
) {
    let load = || {
        let mut prog = load();
        if let Some(preset) = preset {
            prog.arch_mut().apply_mode(preset).unwrap();
        }
        prog
    };
    let context = |prog: &ConsoleProgram| -> Vec<u32> {
        prog.sections()
            .into_iter()
            .filter(|&(_, _, flags)| flags & section_flags::CODE != 0)
            .flat_map(|(at, size, _)| (at..at + size).step_by(2))
            .map(|at| context_at(prog, var, at))
            .collect()
    };
    let plain = commit(load());
    let image = listed_modes(&plain, var);
    assert!(image.len() > 1, "{what}: {image:x?}");
    let codes: Vec<_> = {
        let mut prog = commit(load());
        image.iter().map(|&(at, _)| (at, try_decompile(&mut prog, at))).collect()
    };
    for &(seed, own) in &image {
        for (mode, before) in [(own, true), (own, false), (1 - own, true), (1 - own, false)] {
            let case = format!("{what}: seed {seed:#x} {var}={mode} before={before}");
            let mut prog = load();
            if !before {
                prog = commit(prog);
            }
            let at = code(&prog, seed);
            prog.seed_function(EntrySeed::new(at).context(var, mode)).unwrap();
            let mut prog = commit(prog);
            let now = listed_modes(&prog, var);
            for entry in image.iter().filter(|&&(at, _)| at != seed) {
                assert!(now.contains(entry), "{case}: {entry:x?} of {now:x?}");
            }
            if mode == own {
                assert_eq!(now, image, "{case}");
                assert_eq!(context(&prog), context(&plain), "{case}");
            } else {
                let name = &plain
                    .function_entries_canonical()
                    .into_iter()
                    .find(|e| e.addr.get_offset() == seed)
                    .unwrap()
                    .name;
                for (at, want) in &codes {
                    if *at != seed && !want.as_ref().is_ok_and(|c| c.contains(name)) {
                        assert_eq!(&try_decompile(&mut prog, *at), want, "{case}: {at:#x}");
                    }
                }
            }
        }
    }
}

fn seeds_leave_a_fixture_alone(name: &str, preset: Option<&str>) {
    let path = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(name);
    seeds_leave_the_other_functions_alone(name, "TMode", preset, &|| {
        Bootstrap::new(&specs())
            .options(&LoadOptions::default())
            .object(path.to_str().unwrap())
            .unwrap()
    });
}

/// The walk's `blx` fills reach past the callee, over code that is right without
/// the seed.
#[test]
fn a_seed_leaves_every_other_function_of_an_elf_alone() {
    for name in ["arm_funcmode_sizes_le32", "arm_walkmode_mapsyms_le32", "arm_interwork_le32"] {
        seeds_leave_a_fixture_alone(name, None);
    }
}

/// `aggressive` adds the entries and modes the pattern and gap scans find.
#[test]
fn a_seed_leaves_every_other_function_of_an_elf_alone_under_aggressive() {
    for name in ["arm_exception_end_le32", "arm_frame_retain_le32"] {
        seeds_leave_a_fixture_alone(name, Some("aggressive"));
    }
}

#[test]
fn a_seed_leaves_every_other_function_of_a_raw_image_alone() {
    for (isa, image) in [
        (ArmIsa::Arm, arm_image_with_thumb_blx()),
        (ArmIsa::Thumb, thumb_image_with_arm_blx()),
    ] {
        seeds_leave_the_other_functions_alone("raw ARM", "TMode", None, &|| {
            let map = LoadMap::new()
                .region(LoadRegion::bytes(0, image.clone()).executable(true))
                .entry(LoadEntry::new(0))
                .entry(LoadEntry::new(0x120));
            Bootstrap::new(&specs())
                .target("ARM:LE:32:v8")
                .arm_isa(Some(isa))
                .options(&LoadOptions::default())
                .memory_map("image.bin", &map)
                .unwrap()
        });
    }
    seeds_leave_the_other_functions_alone("raw MIPS", "ISA_MODE", None, &mips_image_with_mips16);
}

/// MIPS32 `jalx 0x20; nop; jr $ra; nop` at 0, MIPS16 `n * n + 3` at 0x20 and
/// MIPS32 `jr $ra; nop` at 0x30, before the commit.
fn mips_image_with_mips16() -> ConsoleProgram {
    let mut image = vec![0u8; 0x40];
    image[0x00..0x04].copy_from_slice(&0x7400_0008u32.to_be_bytes());
    image[0x08..0x0c].copy_from_slice(&0x03e0_0008u32.to_be_bytes());
    image[0x20..0x28].copy_from_slice(&[0xec, 0x98, 0xea, 0x12, 0xe8, 0x20, 0x4a, 0x03]);
    image[0x30..0x34].copy_from_slice(&0x03e0_0008u32.to_be_bytes());
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, image).executable(true))
        .entry(LoadEntry::new(0));
    Bootstrap::new(&specs())
        .target("MIPS:BE:32:default")
        .options(&LoadOptions::default())
        .memory_map("mips.bin", &map)
        .unwrap()
}

#[test]
fn a_seed_whose_walk_decodes_nothing_changes_no_other_code() {
    // 0x1000 lies outside the image and 0x32 off the MIPS32 alignment.
    for vma in [0x1000, 0x32] {
        let mut prog = mips_image_with_mips16();
        let at = code(&prog, vma);
        prog.seed_function(EntrySeed::new(at).context("ISA_MODE", 0)).unwrap();
        let mut prog = commit(prog);
        assert!(listed(&prog, vma) && listed(&prog, 0x20), "{:?}", functions(&prog));
        assert_eq!(context_at(&prog, "ISA_MODE", 0x20), 1, "{vma:#x}");
        assert!(decompile(&mut prog, 0x20).contains("+ 3"), "{vma:#x}");
    }
}

/// With nothing seeded, a raw image's discovery keeps an entry a strict boundary
/// leaves out until the sweep, so the flow of the function before it still stops
/// there.
#[test]
fn strict_boundaries_without_a_seed_keep_the_discovered_symbols() {
    // A32 `bl 0x10; bx lr` at 0 and `mov r0,#5; bx lr` at 0x10.
    let mut image = vec![0u8; 0x20];
    for (at, word) in [(0, 0xeb00_0002u32), (4, 0xe12f_ff1e), (0x10, 0xe3a0_0005), (0x14, 0xe12f_ff1e)] {
        image[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, image).executable(true))
        .entry(LoadEntry::new(0));
    let mut prog = Bootstrap::new(&specs())
        .target("ARM:LE:32:v8")
        .arm_isa(Some(ArmIsa::Arm))
        .options(&LoadOptions::default())
        .memory_map("image.bin", &map)
        .unwrap();
    prog.set_exact_boundaries(&[(0, 8)], true);
    let mut prog = commit(prog);
    let start = code(&prog, 0);
    prog.declare_function(start, None, 8, NameSource::Declared).unwrap();
    prog.apply_exact_boundaries();
    let callee = code(&prog, 0x10);
    assert!(!listed(&prog, 0x10));
    assert!(prog.arch().symboltab.find_function_across_scopes(&callee).is_some());
}

/// The bytes after a call to a function that never returns are not the seed's.
#[test]
fn a_seeds_mode_stops_at_a_call_that_never_returns() {
    // Thumb `push {lr}; bl 0x120; nop` at 0x100, A32 `mov r0,#1; bx lr` at 0x108
    // and Thumb `b .` at 0x120; with `returns`, the callee is `bx lr`.
    for returns in [false, true] {
        let mut image = vec![0u8; 0x130];
        image[0..4].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
        image[0x100..0x108].copy_from_slice(&[0x00, 0xb5, 0x00, 0xf0, 0x0d, 0xf8, 0x00, 0xbf]);
        image[0x108..0x10c].copy_from_slice(&0xe3a0_0001u32.to_le_bytes());
        image[0x10c..0x110].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
        let callee: u16 = if returns { 0x4770 } else { 0xe7fe };
        image[0x120..0x122].copy_from_slice(&callee.to_le_bytes());
        let mut prog = raw(&image, ArmIsa::Arm, &[0], &[]);
        let at = code(&prog, 0x100);
        prog.seed_function(EntrySeed::new(at).context("TMode", 1)).unwrap();
        assert!(thumb_at(&prog, 0x102) && thumb_at(&prog, 0x120), "returns={returns}");
        assert_eq!(thumb_at(&prog, 0x106), returns);
        assert_eq!(thumb_at(&prog, 0x108), returns);
    }
}

/// `image` with the A32 `bx lr` at 0 as its only function, and `seeds` in their
/// order, the first `before` of them before the commit.
fn seeded_in_order(image: &[u8], seeds: &[(u64, ArmIsa)], before: usize) -> ConsoleProgram {
    let stated: Vec<_> = seeds.iter().map(|&(vma, isa)| (vma, Some(isa))).collect();
    let mut prog = raw(image, ArmIsa::Arm, &[0], &stated[..before]);
    for &(vma, isa) in &stated[before..] {
        let seed = arm_seed(&prog, vma, isa);
        prog.seed_function(seed).unwrap();
    }
    prog
}

fn modes(prog: &ConsoleProgram) -> Vec<bool> {
    (0..0x130).step_by(2).map(|at| thumb_at(prog, at)).collect()
}

/// The function at a seed keeps the mode stated for it, and the order of the
/// seeds changes nothing, whichever side of the commit they come in.
#[test]
fn a_seed_keeps_its_mode_from_the_other_seeds_in_any_order() {
    // Thumb `push {lr}; bl 0x120; pop {pc}` at 0x100 runs into the A32
    // `mov r0,#1; bx lr` at 0x120.
    let mut into = arm_image_with_thumb();
    into[0x104..0x106].copy_from_slice(&0xf80du16.to_le_bytes());
    // The Thumb caller at 0x100 and the A32 `push {lr}; bl 0x110; pop {pc}` at
    // 0x120 both call 0x110, which no seed names.
    let mut shared = arm_image_with_thumb();
    shared.resize(0x130, 0);
    for (i, w) in [0xe52d_e004u32, 0xebff_fff9, 0xe49d_f004].iter().enumerate() {
        shared[0x120 + 4 * i..0x124 + 4 * i].copy_from_slice(&w.to_le_bytes());
    }
    let (thumb, arm) = ((0x100, ArmIsa::Thumb), (0x120, ArmIsa::Arm));
    for (what, image) in [("into", into), ("shared", shared)] {
        let want = modes(&seeded_in_order(&image, &[thumb, arm], 2));
        for (order, before) in [
            ([thumb, arm], 1),
            ([thumb, arm], 0),
            ([arm, thumb], 2),
            ([arm, thumb], 1),
            ([arm, thumb], 0),
        ] {
            let case = format!("{what}: {order:x?} before={before}");
            let mut prog = seeded_in_order(&image, &order, before);
            assert_eq!(modes(&prog), want, "{case}");
            assert!(thumb_at(&prog, 0x100) && !thumb_at(&prog, 0x120), "{case}");
            if what == "into" {
                let c = decompile(&mut prog, 0x120);
                assert!(c.contains("return 1;"), "{case}: {c}");
            }
            // What is left after a removal is what the other seed gives alone.
            for (gone, left) in [(thumb, arm), (arm, thumb)] {
                let mut prog = seeded_in_order(&image, &order, before);
                assert!(prog.remove_function(gone.0).unwrap(), "{case}");
                let alone = seeded_in_order(&image, &[left], 0);
                assert_eq!(modes(&prog), modes(&alone), "{case}: without {:#x}", gone.0);
            }
        }
        // Stating another mode for one address changes that function alone.
        for before in 0..=3 {
            let order = [(0x120, ArmIsa::Thumb), thumb, arm];
            let prog = seeded_in_order(&image, &order, before);
            assert_eq!(modes(&prog), want, "{what}: restated, before={before}");
        }
    }
}

/// After a removal the listing and the modes are those the seeds that are left
/// give on their own, the removed function aside.
#[test]
fn removing_a_seed_gives_back_what_the_others_find() {
    // The A32 seed at 0x10c runs through the Thumb function at 0x110, which the
    // Thumb caller at 0x100 calls.
    let image = arm_image_with_thumb();
    let (caller, wrong) = ((0x100, ArmIsa::Thumb), (0x10c, ArmIsa::Arm));
    let alone = seeded_in_order(&image, &[caller], 1);
    assert!(listed(&alone, 0x110) && thumb_at(&alone, 0x110));
    for (order, before) in [([caller, wrong], 2), ([wrong, caller], 2), ([caller, wrong], 1)] {
        let mut prog = seeded_in_order(&image, &order, before);
        let case = format!("{order:x?} before={before}");
        assert!(!thumb_at(&prog, 0x110), "{case}");
        assert!(prog.remove_function(wrong.0).unwrap(), "{case}");
        assert_eq!(functions(&prog), functions(&alone), "{case}");
        assert_eq!(modes(&prog), modes(&alone), "{case}");
    }
    // A seed that comes after the commit lists no callee, then or later.
    for order in [[caller, wrong], [wrong, caller]] {
        let mut prog = seeded_in_order(&image, &order, 0);
        prog.remove_function(wrong.0).unwrap();
        assert!(listed(&prog, 0x100) && !listed(&prog, 0x110), "{order:x?}");
        assert_eq!(modes(&prog), modes(&alone), "{order:x?}");
    }
    // What was removed by its own address stays away.
    let called = (0x110, ArmIsa::Thumb);
    let mut prog = seeded_in_order(&image, &[caller, called], 2);
    prog.remove_function(called.0).unwrap();
    assert!(listed(&prog, 0x100) && !listed(&prog, 0x110));
}

/// The fixture with A32 code only. `_start` calls `mov r0,#5; bx lr` at 0x10140.
/// Nothing reaches `mov r0,#3; bx lr` at 0x10108, `mov r0,#7; bx lr` at 0x10120 and
/// the function at 0x10110, listed after the commit, whose `blx 0x10120` writes
/// Thumb from there up to the next change when it is decompiled.
fn elf_a_decompile_repaints() -> ConsoleProgram {
    let mut image = std::fs::read(fixture()).unwrap();
    for (vma, words) in [
        (START, &[0xeb00_000eu32, 0xe12f_ff1e, 0xe3a0_0003, 0xe12f_ff1e][..]),
        (THUMB_CALLER, &[0xe92d_4800, 0xfa00_0001, 0xe8bd_8800, 0]),
        (THUMB_CALLEE, &[0xe3a0_0007, 0xe12f_ff1e, 0, 0]),
        (ARM_CALLER, &[0, 0, 0, 0]),
        (ARM_CALLEE, &[0xe3a0_0005, 0xe12f_ff1e]),
    ] {
        for (i, word) in words.iter().enumerate() {
            let at = (vma - START) as usize + 0x100 + 4 * i;
            image[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
    let tmp = TempFile::write("kuna_seededentry_repaint", &image);
    let load = Bootstrap::new(&specs()).options(&LoadOptions::default()).object(tmp.as_str());
    let mut prog = commit(load.unwrap());
    assert_eq!(functions(&prog).iter().map(|f| f.0).collect::<Vec<_>>(), [START, ARM_CALLEE]);
    let caller = code(&prog, THUMB_CALLER);
    prog.declare_function(caller, None, 0xc, NameSource::Declared).unwrap();
    prog
}

fn seed_arm(prog: &mut ConsoleProgram, vma: u64) {
    let seed = arm_seed(prog, vma, Some(ArmIsa::Arm));
    prog.seed_function(seed).unwrap();
}

/// A seed states its context over what the image holds now: a decompile since the
/// seed before it may have written another one there.
#[test]
fn a_seed_after_a_decompile_takes_effect() {
    for other in [None, Some(0x10108)] {
        let mut prog = elf_a_decompile_repaints();
        if let Some(other) = other {
            seed_arm(&mut prog, other);
        }
        assert!(!thumb_at(&prog, ARM_CALLEE), "{other:x?}");
        decompile(&mut prog, THUMB_CALLER);
        assert!(thumb_at(&prog, ARM_CALLEE), "{other:x?}: the decompile's write");
        seed_arm(&mut prog, ARM_CALLEE);
        assert!(!thumb_at(&prog, ARM_CALLEE), "{other:x?}");
        let c = decompile(&mut prog, ARM_CALLEE);
        assert!(decodes(&c) && c.contains("return 5;"), "{other:x?}: {c}");
    }
}

/// Stating a seed again after a decompile wrote over its function restores it,
/// whether the image had it in that context (0x10140) or the seed painted it
/// (0x10120).
#[test]
fn a_seed_stated_again_after_a_decompile_takes_effect() {
    for (vma, returns) in [(ARM_CALLEE, "return 5;"), (THUMB_CALLEE, "return 7;")] {
        let mut prog = elf_a_decompile_repaints();
        seed_arm(&mut prog, vma);
        decompile(&mut prog, THUMB_CALLER);
        assert!(thumb_at(&prog, vma), "{vma:#x}: the decompile's write");
        seed_arm(&mut prog, vma);
        assert!(!thumb_at(&prog, vma), "{vma:#x}");
        let c = decompile(&mut prog, vma);
        assert!(decodes(&c) && c.contains(returns), "{vma:#x}: {c}");
    }
}

/// A callee that runs into the function of another seed may return, so the rest
/// of its caller stays part of the seeded function.
#[test]
fn a_seed_in_the_way_of_a_callee_does_not_cut_its_caller_short() {
    // The Thumb caller at 0x100 calls 0x110. Its `b 0x118` leads to a Thumb
    // `bx lr` seeded as A32, or its `nop; mov.w r0,#0; bx lr` has the A32 seed at
    // 0x114, in the middle of the `mov.w`.
    for (callee, wrong) in [
        (vec![(0x110, 0xe002u16), (0x118, 0x4770)], 0x118),
        (vec![(0x110, 0xbf00), (0x112, 0xf04f), (0x114, 0), (0x116, 0x4770)], 0x114),
    ] {
        let mut image = arm_image_with_thumb();
        for (at, h) in callee {
            image[at..at + 2].copy_from_slice(&h.to_le_bytes());
        }
        for before in 0..=2 {
            let seeds = [(0x100, ArmIsa::Thumb), (wrong, ArmIsa::Arm)];
            let prog = seeded_in_order(&image, &seeds, before);
            let case = format!("{wrong:#x} before={before}");
            assert!(thumb_at(&prog, 0x106) && thumb_at(&prog, 0x110), "{case}");
            assert!(!thumb_at(&prog, wrong), "{case}");
        }
    }
}

/// A seed inside the function of another one, in the same mode, leaves the rest
/// of that function to it.
#[test]
fn a_seed_inside_a_seeded_function_leaves_the_rest_of_it_alone() {
    // A32 `bl 0x20; bx lr` at 0, and at 0x20 the Thumb `cbz r0, 0x26; movs r0,#1;
    // bx lr; movs r0,#2; bx lr`, which the image reads as A32.
    let mut image = vec![0u8; 0x130];
    image[0..4].copy_from_slice(&0xeb00_0006u32.to_le_bytes());
    image[4..8].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    for (i, h) in [0xb108u16, 0x2001, 0x4770, 0x2002, 0x4770].iter().enumerate() {
        image[0x20 + 2 * i..0x22 + 2 * i].copy_from_slice(&h.to_le_bytes());
    }
    let (outer, inner) = ((0x20, ArmIsa::Thumb), (0x22, ArmIsa::Thumb));
    assert!(!thumb_at(&seeded_in_order(&image, &[], 0), 0x26));
    let alone = seeded_in_order(&image, &[outer], 1);
    for order in [[outer, inner], [inner, outer]] {
        for before in 0..=2 {
            let case = format!("{order:x?} before={before}");
            let mut prog = seeded_in_order(&image, &order, before);
            assert_eq!(modes(&prog), modes(&alone), "{case}");
            assert!(thumb_at(&prog, 0x26), "{case}");
            let c = decompile(&mut prog, 0x20);
            assert!(decodes(&c) && c.contains("return 2;"), "{case}: {c}");
        }
    }
}

/// A seed without a context reads as the image does, whichever comes first.
#[test]
fn a_seed_without_a_context_keeps_the_images_mode_from_the_other_seeds() {
    let mut image = arm_image_with_thumb();
    image[0x104..0x106].copy_from_slice(&0xf80du16.to_le_bytes());
    for plain_first in [true, false] {
        for before in [true, false] {
            let mut seeds = vec![(0x120, None), (0x100, Some(ArmIsa::Thumb))];
            if !plain_first {
                seeds.reverse();
            }
            let (first, last) = seeds.split_at(if before { 2 } else { 0 });
            let mut prog = raw(&image, ArmIsa::Arm, &[0], first);
            for &(vma, isa) in last {
                let seed = arm_seed(&prog, vma, isa);
                prog.seed_function(seed).unwrap();
            }
            let case = format!("plain first={plain_first} before={before}");
            assert!(thumb_at(&prog, 0x100) && !thumb_at(&prog, 0x120), "{case}");
            let c = decompile(&mut prog, 0x120);
            assert!(c.contains("return 1;"), "{case}: {c}");
        }
    }
}

/// The cases of a listed function's switch are its code, on an image no object
/// walk reads as well.
#[test]
fn a_seed_leaves_the_switch_of_a_raw_image_alone() {
    // Thumb `cmp r0,#3; bhi 0x1c; tbb [pc,r0]` with four cases from 0xc on, and
    // `b 0x14` at 0x40 when read as A32.
    let mut image = vec![0u8; 0x50];
    let halves = [
        0x2803u16, 0xd80b, 0xe8df, 0xf000, 0x0402, 0x0806, 0x200b, 0x4770, 0x2016, 0x4770, 0x202c,
        0x4770, 0x2001, 0x4770, 0x2063, 0x4770,
    ];
    for (i, half) in halves.iter().enumerate() {
        image[2 * i..2 * i + 2].copy_from_slice(&half.to_le_bytes());
    }
    image[0x40..0x44].copy_from_slice(&0xeaff_fff3u32.to_le_bytes());
    // Reading at most two entries leaves the table open, so its cases can be
    // anywhere up to the next function.
    for max in [None, Some("2")] {
        let load = |seeds: &[u64], before: bool| {
            let map = LoadMap::new()
                .region(LoadRegion::bytes(0, image.clone()).executable(true))
                .entry(LoadEntry::new(0));
            let mut prog = Bootstrap::new(&specs())
                .target("ARM:LE:32:v8")
                .arm_isa(Some(ArmIsa::Thumb))
                .options(&LoadOptions::default())
                .memory_map("image.bin", &map)
                .unwrap();
            if let Some(max) = max {
                prog.arch_mut().set_kuna_option("jumptablemax", max).unwrap();
            }
            if !before {
                prog = commit(prog);
            }
            for &vma in seeds {
                let seed = arm_seed(&prog, vma, Some(ArmIsa::Arm));
                prog.seed_function(seed).unwrap();
            }
            commit(prog)
        };
        let want = try_decompile(&mut load(&[], true), 0);
        if max.is_none() {
            let c = want.as_ref().unwrap();
            assert!(c.contains("switch") && c.contains("return 0x16;"), "{c}");
        }
        for before in [true, false] {
            let mut prog = load(&[0x40], before);
            assert!(!thumb_at(&prog, 0x40), "{max:?} before={before}");
            for at in (0..0x20).step_by(2) {
                assert!(thumb_at(&prog, at), "{max:?} before={before}: {at:#x}");
            }
            assert_eq!(try_decompile(&mut prog, 0), want, "{max:?} before={before}");
        }
    }
}

/// The object walk also decodes from starts no function is listed at, so its code
/// is a function's only where that function has a computed jump.
#[test]
fn the_object_walk_covers_the_cases_of_a_switch_and_no_other_code() {
    use kuna_analysis::listing::kuna_seedflow::{CodeCover, SeedImage, Switches};
    // A32 `bx lr`, or `mov pc,r0`, at 0 and `bx lr` at 0x30; `mov r0,#1; bx lr`
    // at 0x10 and at 0x40.
    for (first, switches) in [(0xe12f_ff1eu32, false), (0xe1a0_f000, true)] {
        let mut image = vec![0u8; 0x50];
        for (at, word) in [(0, first), (0x10, 0xe3a0_0001), (0x40, 0xe3a0_0001)] {
            image[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        for at in [0x14, 0x30, 0x44] {
            image[at..at + 4].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
        }
        let prog = raw(&image, ArmIsa::Arm, &[0], &[]);
        let space = Rc::clone(prog.arch().manage().get_default_code_space().unwrap());
        let image = SeedImage { arch: prog.arch(), code_space: &space, ranges: &[(0, 0x50)], noreturn: &[] };
        let walked = [(0, 4), (0x10, 0x18), (0x30, 0x34), (0x40, 0x48)];
        let cover = CodeCover::build(&image, &[0, 0x30], &["TMode"], &walked, &Switches::default()).unwrap();
        assert!(cover.contains(0));
        assert_eq!(cover.contains(0x14), switches);
        assert!(!cover.contains(0x40), "0x30 has no computed jump");
    }
}

/// A callee the image reads in the wrong mode is no evidence that a call never
/// returns.
#[test]
fn a_seeds_mode_passes_a_call_to_a_function_the_image_misreads() {
    // A32 `bx lr` at 0; Thumb `bx lr` at 0x20, which the image reads as the A32
    // `mov r4,#0x1c00000` falling into the A32 `b .` at 0x24; Thumb
    // `push {lr}; bl 0x20; pop {pc}` at 0x40.
    let mut image = vec![0u8; 0x50];
    image[0x00..0x04].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    image[0x20..0x24].copy_from_slice(&0xe3a0_4770u32.to_le_bytes());
    image[0x24..0x28].copy_from_slice(&0xeaff_fffeu32.to_le_bytes());
    image[0x40..0x48].copy_from_slice(&[0x00, 0xb5, 0xff, 0xf7, 0xed, 0xff, 0x00, 0xbd]);
    let mut prog = raw(&image, ArmIsa::Arm, &[0, 0x20], &[]);
    let at = code(&prog, 0x40);
    prog.seed_function(EntrySeed::new(at).context("TMode", 1)).unwrap();
    assert!(thumb_at(&prog, 0x42) && thumb_at(&prog, 0x46));
    assert!(!thumb_at(&prog, 0x20));
}

/// A seed never costs a headerless image an entry it has without the seed.
#[test]
fn a_headerless_seed_keeps_the_entries_found_without_it() {
    // A32 `bx lr` at 0, Thumb `bx lr` at 0x40, A32 `blx 0x40; bx lr` at 0x60,
    // Thumb `push {lr}; bl 0x80; pop {pc}` at 0x70 and Thumb `bx lr` at 0x80.
    // The `blx` is what makes the call sweep read 0x70 as Thumb.
    let mut image = vec![0u8; 0x90];
    image[0x00..0x04].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    image[0x40..0x42].copy_from_slice(&0x4770u16.to_le_bytes());
    image[0x60..0x64].copy_from_slice(&0xfaff_fff6u32.to_le_bytes());
    image[0x64..0x68].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    image[0x70..0x78].copy_from_slice(&[0x00, 0xb5, 0x00, 0xf0, 0x05, 0xf8, 0x00, 0xbd]);
    image[0x80..0x82].copy_from_slice(&0x4770u16.to_le_bytes());
    let plain = raw(&image, ArmIsa::Arm, &[0], &[]);
    assert!(listed(&plain, 0x40) && listed(&plain, 0x80), "{:?}", functions(&plain));
    let seeded = raw(&image, ArmIsa::Arm, &[0], &[(0x60, Some(ArmIsa::Arm))]);
    for (vma, _) in functions(&plain) {
        assert!(listed(&seeded, vma), "{vma:#x}: {:?}", functions(&seeded));
    }
    assert!(listed(&seeded, 0x60) && !thumb_at(&seeded, 0x60));
}

#[test]
fn seed_function_validates_context_variable_and_width_without_mutating_state() {
    // Unknown context variable on x86-64 (such as ARM's "TMode") is rejected
    // without declaring or seeding the address.
    let bytes: Arc<[u8]> = vec![0xc3u8; 0x10].into();
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, bytes).executable(true))
        .entry(LoadEntry::new(0));
    let mut x86 = Bootstrap::new(&specs())
        .target("x86:LE:64:default")
        .options(&LoadOptions::default())
        .memory_map("x86.bin", &map)
        .unwrap();
    let at = code(&x86, 4);
    assert!(x86.seed_function(EntrySeed::new(at).context("TMode", 1)).is_err());
    assert!(!x86.is_declared_entry(4));

    // Typo variable name and out-of-range bitfield value on ARM32 are rejected
    // without mutating declarations or context.
    let mut arm = Bootstrap::new(&specs())
        .options(&LoadOptions::default())
        .object(fixture().to_str().unwrap())
        .unwrap();
    let at = code(&arm, THUMB_CALLER);
    assert!(arm.seed_function(EntrySeed::new(at.clone()).context("Tmode", 1)).is_err());
    assert!(arm.seed_function(EntrySeed::new(at).context("TMode", 2)).is_err());
    assert!(!arm.is_declared_entry(THUMB_CALLER));
}

#[test]
fn reseeding_transitions_modes_and_preserves_declared_name_and_extent() {
    let mut prog = elf(&[]);
    let at = code(&prog, THUMB_CALLER);
    prog.declare_function(at.clone(), Some("custom_thumb"), 0x10, NameSource::Declared).unwrap();
    assert_eq!(prog.declared_extent(THUMB_CALLER), 0x10);

    // Seed Thumb (using odd address bit 0), then Arm, then plain Address: name and extent survive.
    let odd = code(&prog, THUMB_CALLER | 1);
    assert_eq!(
        prog.seed_function(EntrySeed::new(odd).context("TMode", 1)).unwrap(),
        "custom_thumb"
    );
    assert!(thumb_at(&prog, THUMB_CALLER));
    assert_eq!(prog.declared_extent(THUMB_CALLER), 0x10);

    assert_eq!(
        prog.seed_function(EntrySeed::new(at.clone()).context("TMode", 0)).unwrap(),
        "custom_thumb"
    );
    assert!(!thumb_at(&prog, THUMB_CALLER));
    assert_eq!(prog.declared_extent(THUMB_CALLER), 0x10);

    assert_eq!(prog.seed_function(at).unwrap(), "custom_thumb");
    assert!(!thumb_at(&prog, THUMB_CALLER));
    assert_eq!(prog.declared_extent(THUMB_CALLER), 0x10);

    // Removing with odd Thumb address clears declaration, name, extent, and symbol.
    assert!(prog.remove_function(THUMB_CALLER | 1).unwrap());
    assert!(!listed(&prog, THUMB_CALLER));
    assert!(!prog.is_declared_entry(THUMB_CALLER));
    assert_eq!(prog.declared_extent(THUMB_CALLER), 0);
    assert!(prog.resolve_entry(&EntrySelector::parse("custom_thumb")).is_err());
}

#[test]
fn remove_function_clears_odd_thumb_loader_symbol_in_symboltab() {
    let fixture = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures/arm_funcmode_le32");
    let prog = Bootstrap::new(&specs())
        .options(&LoadOptions::default())
        .object(fixture.to_str().unwrap())
        .unwrap();
    let mut prog = commit(prog);
    // `thumb_helper` is an STT_FUNC symbol at 0x2000041 (odd Thumb bit).
    const THUMB_HELPER: u64 = 0x2000040;
    assert!(listed(&prog, THUMB_HELPER));
    assert!(prog.remove_function(THUMB_HELPER | 1).unwrap());
    assert!(!listed(&prog, THUMB_HELPER));
    let even_addr = code(&prog, THUMB_HELPER);
    let odd_addr = code(&prog, THUMB_HELPER | 1);
    assert!(prog.arch().symboltab.find_function_across_scopes(&even_addr).is_none());
    assert!(prog.arch().symboltab.find_function_across_scopes(&odd_addr).is_none());
    assert!(!prog.remove_function(THUMB_HELPER).unwrap());
}

#[test]
fn remove_function_clears_lazy_entry_starts_under_lazyfuncs() {
    let mut prog = Bootstrap::new(&specs())
        .options(&LoadOptions::default())
        .object(fixture().to_str().unwrap())
        .unwrap();
    let at = code(&prog, ARM_CALLER);
    prog.seed_function(at).unwrap();
    prog.arch_mut().set_kuna_option("fast_funcdisc", "on").unwrap();
    prog.arch_mut().set_kuna_option("lazyfuncs", "on").unwrap();
    prog.commit_pending_analysis().unwrap();
    assert!(listed(&prog, ARM_CALLEE));
    assert!(prog.arch().is_lazy_entry(ARM_CALLEE), "callee should be parked as a lazy entry");

    assert!(prog.remove_function(ARM_CALLEE).unwrap());
    assert!(!listed(&prog, ARM_CALLEE));
    assert!(!prog.arch().is_lazy_entry(ARM_CALLEE), "lazy_entry_starts must drop removed entry");
    assert!(extent(&prog, ARM_CALLER) > ARM_CALLEE - ARM_CALLER);
}

#[test]
fn raw_exact_boundaries_drop_discovered_callees_before_symboltab() {
    // 0x100 (Thumb caller) calls 0x110 (Thumb callee) via bl. Placing
    // [0x100, 0x120) as one boundary drops discovered 0x110 before symboltab.
    let image = arm_image_with_thumb();
    let bytes: Arc<[u8]> = image.into();
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, bytes).executable(true))
        .entry(LoadEntry::new(0))
        .entry(LoadEntry::new(0x120));
    let mut prog = Bootstrap::new(&specs())
        .target("ARM:LE:32:v8")
        .arm_isa(Some(ArmIsa::Arm))
        .options(&LoadOptions::default())
        .memory_map("image.bin", &map)
        .unwrap();
    prog.set_exact_boundaries(&[(0x100, 0x120)], false);
    let at = code(&prog, 0x100);
    prog.seed_function(EntrySeed::new(at.clone()).context("TMode", 1)).unwrap();
    let mut prog = commit(prog);
    prog.declare_function(at, None, 0x20, NameSource::Declared).unwrap();
    let report = prog.apply_exact_boundaries();
    assert_eq!(report.inside, 1);
    assert!(listed(&prog, 0x100));
    assert!(!listed(&prog, 0x110));
    let callee_addr = code(&prog, 0x110);
    assert!(
        prog.arch().symboltab.find_function_across_scopes(&callee_addr).is_none(),
        "raw interior discovered callee must not linger in symboltab"
    );
}

struct TempFile(PathBuf);

impl TempFile {
    fn write(name: &str, bytes: &[u8]) -> Self {
        let path = common::scratch_file(name, "tmp");
        std::fs::write(&path, bytes).unwrap();
        Self(path)
    }

    fn as_str(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn sectionless_elf_mode_walk_falls_back_to_executable_segments() {
    let mut elf_bytes = std::fs::read(fixture()).unwrap();
    // Zero e_shoff (bytes 32..36), e_shnum (48..50), e_shstrndx (50..52) in ELF32 header.
    elf_bytes[32..36].fill(0);
    elf_bytes[48..52].fill(0);
    let tmp = TempFile::write("kuna_seededentry_sectionless", &elf_bytes);
    let mut prog = Bootstrap::new(&specs())
        .options(&LoadOptions::default())
        .object(tmp.as_str())
        .unwrap();
    assert!(prog.sections().is_empty(), "fixture should have no section table");
    let at = code(&prog, THUMB_CALLER);
    prog.seed_function(EntrySeed::new(at).context("TMode", 1)).unwrap();
    let mut prog = commit(prog);
    assert!(listed(&prog, THUMB_CALLER) && listed(&prog, THUMB_CALLEE));
    assert!(thumb_at(&prog, THUMB_CALLER));
    assert!(thumb_at(&prog, THUMB_CALLEE));
    assert!(decompile(&mut prog, THUMB_CALLEE).contains("return 7;"));
}

#[test]
fn pre_commit_seed_does_not_truncate_elf_mapping_symbols_and_removal_restores_them() {
    // `arm_funcmode_mapsyms_le32` carries `$a` @ 0x2000000, `$t` @ 0x2000040,
    // `$a` @ 0x2000080. Plant an A32 `bx lr` at 0x2000050 (so the seed's mode
    // walk paints only [0x2000050, 0x2000054)), seed A32 there before commit,
    // and verify `$t` stays Thumb past 0x2000054 and restores on removal.
    let mapsyms = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures/arm_funcmode_mapsyms_le32");
    let mut bytes = std::fs::read(&mapsyms).unwrap();
    let thumb_helper_off = bytes
        .windows(4)
        .position(|w| w == [0x07, 0x20, 0x70, 0x47])
        .expect("thumb_helper bytes at .text+0x40");
    bytes[thumb_helper_off + 0x10..thumb_helper_off + 0x14]
        .copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    let tmp = TempFile::write("kuna_seededentry_mapsyms", &bytes);
    let mut prog = Bootstrap::new(&specs())
        .options(&LoadOptions::default())
        .object(tmp.as_str())
        .unwrap();
    const INSIDE_THUMB: u64 = 0x0200_0050;
    let at = code(&prog, INSIDE_THUMB);
    prog.seed_function(EntrySeed::new(at).context("TMode", 0)).unwrap();
    let mut prog = commit(prog);

    assert!(thumb_at(&prog, 0x0200_0040), "$t before the seed stays Thumb");
    assert!(!thumb_at(&prog, INSIDE_THUMB), "seeded A32 entry overrides $t");
    assert!(thumb_at(&prog, 0x0200_0054), "$t right past the seed must not be truncated");
    assert!(thumb_at(&prog, 0x0200_0070), "$t past the seed must not be truncated");
    assert!(!thumb_at(&prog, 0x0200_0080), "$a after $t stays A32");

    assert!(prog.remove_function(INSIDE_THUMB).unwrap());
    assert!(
        thumb_at(&prog, INSIDE_THUMB),
        "removing the seed restores the committed $t mode"
    );
    assert!(thumb_at(&prog, 0x0200_0070));
}

#[test]
fn remove_function_invalidates_cached_anonymous_symbols_for_named_entries() {
    let mut prog = Bootstrap::new(&specs())
        .options(&LoadOptions::default())
        .object(fixture().to_str().unwrap())
        .unwrap();
    let at = code(&prog, ARM_CALLER);
    prog.seed_function(at).unwrap();
    prog.arch_mut().set_kuna_option("fast_funcdisc", "on").unwrap();
    prog.arch_mut().set_kuna_option("lazyfuncs", "on").unwrap();
    prog.arch_mut().set_kuna_option("namestyle", "angr").unwrap();
    prog.commit_pending_analysis().unwrap();

    // Warm the cached `anonymous_symbols` stream while an anonymous entry
    // (`ARM_CALLEE`) is present alongside named entries (`START`, `ARM_CALLER`).
    assert!(prog.function_entries().any(|(_, a)| a.get_offset() == ARM_CALLER));
    assert!(prog.function_entries().any(|(_, a)| a.get_offset() == ARM_CALLEE));

    // Removing the named `ARM_CALLER` must invalidate `anonymous_symbols`.
    assert!(prog.remove_function(ARM_CALLER).unwrap());
    assert!(
        prog.function_entries().all(|(_, a)| a.get_offset() != ARM_CALLER),
        "cached anonymous_symbols must drop removed named entry"
    );
    assert!(prog.function_entries().any(|(_, a)| a.get_offset() == ARM_CALLEE));
}

#[test]
fn second_commit_on_non_arm_raw_image_does_not_resurrect_removed_callee() {
    // x86-64: 0x0: call 0x10; ret | 0x10: mov eax, 7; ret | 0x18: ret
    let mut image = vec![0x90u8; 0x20];
    image[0..6].copy_from_slice(&[0xe8, 0x0b, 0x00, 0x00, 0x00, 0xc3]);
    image[0x10..0x16].copy_from_slice(&[0xb8, 0x07, 0x00, 0x00, 0x00, 0xc3]);
    image[0x18] = 0xc3;
    let bytes: Arc<[u8]> = image.into();
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, bytes).executable(true))
        .entry(LoadEntry::new(0x18));
    let mut prog = Bootstrap::new(&specs())
        .target("x86:LE:64:default")
        .options(&LoadOptions::default())
        .memory_map("image.bin", &map)
        .unwrap();
    let at = code(&prog, 0);
    prog.seed_function(at).unwrap();
    let mut prog = commit(prog);
    assert!(listed(&prog, 0x10));
    assert!(prog.remove_function(0x10).unwrap());
    assert!(!listed(&prog, 0x10));

    // A second commit must be a no-op and must not rediscover/resurrect 0x10.
    prog.commit_pending_analysis().unwrap();
    assert!(!listed(&prog, 0x10));
}

#[test]
fn seed_function_rejects_spaceless_address() {
    let mut prog = elf(&[]);
    let invalid = Address::default();
    assert!(prog.seed_function(invalid).is_err());
}

#[test]
fn pre_commit_seed_preserves_armwalkmode_and_blx_commits() {
    // `arm_interwork_le32`: A32 `_start` @ 0x2000000 calls `blx 0x2000040`
    // (Thumb `movs r0,#7; bx lr`) and `bl 0x2000080` (A32 `add r0,r0,#1; bx lr`).
    // Plant an unreferenced Thumb helper (`movs r0,#9; bx lr`) at 0x2000060 and
    // seed it before commit with `listing on` + `armwalkmode on`. The walk's own
    // `blx` and `armwalkmode` context updates must persist alongside the seed.
    let interwork = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures/arm_interwork_le32");
    let mut bytes = std::fs::read(&interwork).unwrap();
    let thumb_helper_off = bytes
        .windows(4)
        .position(|w| w == [0x07, 0x20, 0x70, 0x47])
        .expect("thumb_helper bytes at 0x2000040");
    // 0x2000060: movs r0, #9; bx lr
    bytes[thumb_helper_off + 0x20..thumb_helper_off + 0x24]
        .copy_from_slice(&[0x09, 0x20, 0x70, 0x47]);
    let tmp = TempFile::write("kuna_seededentry_interwork", &bytes);
    const SEEDED_THUMB: u64 = 0x0200_0060;
    let load = |seeded: bool| {
        let mut prog = Bootstrap::new(&specs())
            .options(&LoadOptions::default())
            .object(tmp.as_str())
            .unwrap();
        if seeded {
            let at = code(&prog, SEEDED_THUMB);
            prog.seed_function(EntrySeed::new(at).context("TMode", 1)).unwrap();
        }
        prog.arch_mut().set_kuna_option("listing", "on").unwrap();
        prog.arch_mut().set_kuna_option("fast_funcdisc", "on").unwrap();
        prog.arch_mut().set_kuna_option("armwalkmode", "on").unwrap();
        prog.commit_pending_analysis().unwrap();
        prog
    };
    let plain = load(false);
    let mut prog = load(true);

    assert!(thumb_at(&prog, 0x0200_0040), "blx target 0x2000040 must stay Thumb");
    assert!(!thumb_at(&prog, 0x0200_0080), "bl target 0x2000080 must stay A32");
    assert!(thumb_at(&prog, SEEDED_THUMB), "seeded entry must be Thumb");
    assert!(decompile(&mut prog, 0x0200_0040).contains("return 7;"));
    assert!(decompile(&mut prog, 0x0200_0080).contains("+ 1"));
    assert!(decompile(&mut prog, SEEDED_THUMB).contains("return 9;"));

    assert!(prog.remove_function(SEEDED_THUMB).unwrap());
    // The image without the seed reads the helper as the `blx` left it.
    assert!(!listed(&prog, SEEDED_THUMB));
    for at in (0x0200_0000..0x0200_0090).step_by(2) {
        assert_eq!(thumb_at(&prog, at), thumb_at(&plain, at), "{at:#x}");
    }
}

#[test]
fn pre_commit_seed_keeps_explicit_load_entry_name_without_overriding_declared_name() {
    // A32 caller at 0x0: `bl 0x10; bx lr`
    // A32 callee at 0x10: `mov r0, #5; bx lr`
    let mut image = vec![0u8; 0x30];
    // bl +0x10 from 0x0 (pc=0x8, delta=0x8, imm24=2): 0xeb000002
    image[0x00..0x04].copy_from_slice(&0xeb00_0002u32.to_le_bytes());
    image[0x04..0x08].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    image[0x10..0x14].copy_from_slice(&0xe3a0_0005u32.to_le_bytes());
    image[0x14..0x18].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    let bytes: Arc<[u8]> = image.into();

    // Case 1: LoadEntry gives an explicit name "helper"; pre-commit seed_function
    // must not leave a `sub_10` placeholder in symboltab shadowing "helper".
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, Arc::clone(&bytes)).executable(true))
        .entry(LoadEntry::new(0x00))
        .entry(LoadEntry::new(0x10).named("helper"));
    let mut prog = Bootstrap::new(&specs())
        .target("ARM:LE:32:v8")
        .arm_isa(Some(ArmIsa::Arm))
        .options(&LoadOptions::default())
        .memory_map("named.bin", &map)
        .unwrap();
    let helper_addr = code(&prog, 0x10);
    prog.seed_function(EntrySeed::new(helper_addr).context("TMode", 0)).unwrap();
    let mut prog = commit(prog);

    let sym = prog
        .arch()
        .symboltab
        .find_function_across_scopes(&code(&prog, 0x10))
        .expect("helper in symboltab")
        .0;
    assert_eq!(prog.arch().symboltab.symbol(sym).name, "helper");
    assert!(
        prog.function_entries_canonical()
            .iter()
            .any(|e| e.addr.get_offset() == 0x10 && e.name == "helper"),
        "canonical inventory must report helper"
    );
    let caller_c = decompile(&mut prog, 0x00);
    assert!(caller_c.contains("helper("), "caller should render helper(), got:\n{caller_c}");
    assert!(!caller_c.contains("sub_10("), "caller must not render sub_10(), got:\n{caller_c}");

    // Case 2: an explicit caller `declare_function` name before `seed_function`
    // is preserved even when `LoadEntry` also names the address.
    let mut prog = Bootstrap::new(&specs())
        .target("ARM:LE:32:v8")
        .arm_isa(Some(ArmIsa::Arm))
        .options(&LoadOptions::default())
        .memory_map("named.bin", &map)
        .unwrap();
    let helper_addr = code(&prog, 0x10);
    prog.declare_function(helper_addr.clone(), Some("caller_name"), 0, NameSource::Declared).unwrap();
    prog.seed_function(EntrySeed::new(helper_addr).context("TMode", 0)).unwrap();
    let mut prog = commit(prog);

    let sym = prog
        .arch()
        .symboltab
        .find_function_across_scopes(&code(&prog, 0x10))
        .expect("caller_name in symboltab")
        .0;
    assert_eq!(prog.arch().symboltab.symbol(sym).name, "caller_name");
    let caller_c = decompile(&mut prog, 0x00);
    assert!(caller_c.contains("caller_name("), "caller should render caller_name(), got:\n{caller_c}");
}

#[test]
fn pre_commit_seed_on_unnamed_load_entry_does_not_duplicate_symbol_stream() {
    let mut image = vec![0u8; 0x10];
    image[0x00..0x04].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
    let mut prog = raw(&image, ArmIsa::Arm, &[0x00], &[(0x00, Some(ArmIsa::Arm))]);
    let count = prog
        .function_entries()
        .filter(|(_, addr)| addr.get_offset() == 0x00)
        .count();
    assert_eq!(count, 1, "unnamed LoadEntry seeded pre-commit must appear once in self.symbols");
    assert!(!prog.remove_function(0xdead_beef).unwrap());
}

#[test]
fn remove_function_invalidates_cached_call_entries_after_decompile() {
    let mut prog = elf(&[(THUMB_CALLER, Some(ArmIsa::Thumb))]);
    // Trigger lazy initialization of `arch.kuna_call_entries` via decompilation.
    let _ = decompile(&mut prog, THUMB_CALLER);
    assert!(prog.remove_function(THUMB_CALLEE).unwrap());
    assert!(
        prog.arch().kuna_call_entries.get().is_none(),
        "remove_function must clear cached kuna_call_entries"
    );
}

#[test]
fn mips16_odd_address_declare_seed_remove_and_raw_dedup() {
    let mut image = vec![0u8; 0x40];
    image[0x00..0x04].copy_from_slice(&0x03e0_0008u32.to_be_bytes());
    image[0x20..0x28].copy_from_slice(&[0xec, 0x98, 0xea, 0x12, 0xe8, 0x20, 0x4a, 0x03]);
    let bytes: Arc<[u8]> = image.into();

    // Case 1: odd MIPS16 address declared before seeding carries name + extent
    // onto canonical even 0x20, and remove_function(0x21) clears everything.
    let map = LoadMap::new()
        .region(LoadRegion::bytes(0, Arc::clone(&bytes)).executable(true))
        .entry(LoadEntry::new(0x00));
    let mut prog = Bootstrap::new(&specs())
        .target("MIPS:BE:32:default")
        .options(&LoadOptions::default())
        .memory_map("mips_odd.bin", &map)
        .unwrap();
    let odd = code(&prog, 0x21);
    prog.declare_function(odd.clone(), Some("m16_sq"), 0x08, NameSource::Declared).unwrap();
    assert_eq!(prog.seed_function(EntrySeed::new(odd).context("ISA_MODE", 1)).unwrap(), "m16_sq");
    let mut prog = commit(prog);

    assert_eq!(prog.declared_extent(0x20), 0x08);
    assert_eq!(prog.declared_extent(0x21), 0);
    assert_eq!(
        prog.function_entries().filter(|(_, a)| (a.get_offset() & !1) == 0x20).count(),
        1,
        "odd MIPS16 declare+seed must not leave duplicate entries"
    );
    assert!(decompile(&mut prog, 0x20).contains("+ 3"));
    assert!(prog.remove_function(0x21).unwrap());
    assert!(!listed(&prog, 0x20));
    assert!(!prog.is_declared_entry(0x20));
    assert!(!prog.is_declared_entry(0x21));
    assert_eq!(prog.declared_extent(0x20), 0);
    assert_eq!(context_at(&prog, "ISA_MODE", 0x20), 0);

    // Case 2: unnamed raw odd MIPS16 LoadEntry(0x21) seeded pre-commit does not
    // duplicate in self.symbols or symboltab.
    let map_odd = LoadMap::new()
        .region(LoadRegion::bytes(0, bytes).executable(true))
        .entry(LoadEntry::new(0x00))
        .entry(LoadEntry::new(0x21));
    let mut prog = Bootstrap::new(&specs())
        .target("MIPS:BE:32:default")
        .options(&LoadOptions::default())
        .memory_map("mips_odd_raw.bin", &map_odd)
        .unwrap();
    let odd = code(&prog, 0x21);
    prog.seed_function(EntrySeed::new(odd).context("ISA_MODE", 1)).unwrap();
    let prog = commit(prog);
    assert_eq!(
        prog.function_entries().filter(|(_, a)| (a.get_offset() & !1) == 0x20).count(),
        1,
        "raw odd MIPS16 LoadEntry seeded pre-commit must appear once"
    );
}

#[test]
fn removing_a_function_also_removes_its_pending_symbol_extent() {
    let file = repo_root().join("decompiler/crates/kuna-cli/tests/fixtures/ppc-symbol-read.elf");
    for pending in [false, true] {
        let mut prog = Bootstrap::new(&specs())
            .options(&LoadOptions::default())
            .object(file.to_str().unwrap())
            .unwrap();
        if !pending {
            prog = commit(prog);
            assert_eq!(prog.arch().kuna_ppc32_pc_bodies, [(0x1000, 0x1024)]);
        }
        assert!(prog.remove_function(0x1000).unwrap());
        if pending {
            prog = commit(prog);
        }
        assert!(prog.arch().kuna_ppc32_pc_bodies.is_empty());
    }
}

#[test]
fn the_last_removed_interior_entry_restores_the_pc_read_bound() {
    let file = repo_root().join("decompiler/crates/kuna-cli/tests/fixtures/ppc-symbol-read.elf");
    for pending in [false, true] {
        let mut prog = Bootstrap::new(&specs())
            .options(&LoadOptions::default())
            .object(file.to_str().unwrap())
            .unwrap();
        if !pending {
            prog = commit(prog);
        }
        for vma in [0x1008, 0x1014] {
            let at = code(&prog, vma);
            prog.declare_function(at, None, 0, NameSource::Declared).unwrap();
        }
        if pending {
            prog = commit(prog);
        }
        assert!(prog.arch().kuna_ppc32_pc_bodies.is_empty());
        assert!(prog.remove_function(0x1008).unwrap());
        assert!(prog.arch().kuna_ppc32_pc_bodies.is_empty());
        assert!(prog.remove_function(0x1014).unwrap());
        assert_eq!(prog.arch().kuna_ppc32_pc_bodies, [(0x1000, 0x1024)]);
    }
}
