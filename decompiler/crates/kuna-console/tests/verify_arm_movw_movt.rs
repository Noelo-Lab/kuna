//! End-to-end SLEIGH tests for 32-bit ARM `movw`/`movt` address pairs in the
//! xref walk (A32, Thumb-2, ELF `ET_EXEC`/`ET_DYN`/sectionless, predication,
//! and negative cases).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use kuna_analysis::listing::xrefs::{self, XrefKind};
use kuna_console::engine::{
    bootstrap_from_object_with_isa, ArmIsa, Bootstrap, ConsoleProgram, LoadEntry, LoadMap,
    LoadRegion,
};
use kuna_console::inspect::string_uses_in;
use kuna_decomp::kuna_loadoptions::LoadOptions;
use kuna_decomp::kuna_memoryspecs::SpecRoot;

const FLASH: u64 = 0x0800_0000;
const MSG_OFF: u64 = 0x0100;
const MSG_VMA: u64 = FLASH + MSG_OFF;
const MSG_TEXT: &str = "movw movt target";

static NEXT_ELF: AtomicU64 = AtomicU64::new(0);

fn specs() -> [SpecRoot; 1] {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    [root.join("specs").into()]
}

fn load_map(target: &str, isa: ArmIsa, map: &LoadMap) -> ConsoleProgram {
    let options = LoadOptions::default();
    let mut prog = Bootstrap::new(&specs())
        .target(target)
        .arm_isa(Some(isa))
        .options(&options)
        .memory_map("movw_movt.bin", map)
        .unwrap();
    prog.commit_pending_analysis().unwrap();
    prog
}

fn a32_movw(cond: u32, rd: u32, imm: u16) -> u32 {
    let imm = u32::from(imm);
    (cond << 28) | 0x0300_0000 | ((imm & 0xf000) << 4) | (rd << 12) | (imm & 0xfff)
}

fn a32_movt(cond: u32, rd: u32, imm: u16) -> u32 {
    let imm = u32::from(imm);
    (cond << 28) | 0x0340_0000 | ((imm & 0xf000) << 4) | (rd << 12) | (imm & 0xfff)
}

fn thumb2_movw(rd: u16, imm: u16) -> [u16; 2] {
    let imm4 = (imm >> 12) & 0xf;
    let i = (imm >> 11) & 1;
    let imm3 = (imm >> 8) & 7;
    let imm8 = imm & 0xff;
    [0xf240 | (i << 10) | imm4, (imm3 << 12) | (rd << 8) | imm8]
}

fn thumb2_movt(rd: u16, imm: u16) -> [u16; 2] {
    let imm4 = (imm >> 12) & 0xf;
    let i = (imm >> 11) & 1;
    let imm3 = (imm >> 8) & 7;
    let imm8 = imm & 0xff;
    [0xf2c0 | (i << 10) | imm4, (imm3 << 12) | (rd << 8) | imm8]
}

fn build_flash(code: &[u8]) -> Vec<u8> {
    assert!(code.len() <= MSG_OFF as usize);
    let mut bytes = vec![0u8; 0x200];
    bytes[..code.len()].copy_from_slice(code);
    let msg = MSG_TEXT.as_bytes();
    bytes[MSG_OFF as usize..MSG_OFF as usize + msg.len()].copy_from_slice(msg);
    bytes
}

/// Minimal 32-bit little-endian ARM ELF (`e_type`: 2 = `ET_EXEC`, 3 = `ET_DYN`)
/// with one RX `PT_LOAD` at `base` and optional `.text` section header table.
fn build_arm_elf(e_type: u16, base: u32, payload: &[u8], with_sections: bool) -> Vec<u8> {
    let phoff: u32 = 52;
    let phentsize: u16 = 32;
    let phnum: u16 = 1;
    let text_off: u32 = 0x100;
    let text_size = payload.len() as u32;
    let shstrtab: &[u8] = b"\0.text\0.shstrtab\0";
    let strtab_off = (text_off + text_size + 3) & !3;
    let shoff = if with_sections {
        (strtab_off + shstrtab.len() as u32 + 3) & !3
    } else {
        0
    };
    let shnum: u16 = if with_sections { 3 } else { 0 };
    let shstrndx: u16 = if with_sections { 2 } else { 0 };

    let total = if with_sections {
        shoff as usize + 3 * 40
    } else {
        (text_off + text_size) as usize
    };
    let mut buf = vec![0u8; total];

    buf[0..4].copy_from_slice(b"\x7fELF");
    buf[4] = 1;
    buf[5] = 1;
    buf[6] = 1;
    buf[16..18].copy_from_slice(&e_type.to_le_bytes());
    buf[18..20].copy_from_slice(&40u16.to_le_bytes());
    buf[20..24].copy_from_slice(&1u32.to_le_bytes());
    buf[24..28].copy_from_slice(&base.to_le_bytes());
    buf[28..32].copy_from_slice(&phoff.to_le_bytes());
    buf[32..36].copy_from_slice(&shoff.to_le_bytes());
    buf[36..40].copy_from_slice(&0x0500_0200u32.to_le_bytes());
    buf[40..42].copy_from_slice(&52u16.to_le_bytes());
    buf[42..44].copy_from_slice(&phentsize.to_le_bytes());
    buf[44..46].copy_from_slice(&phnum.to_le_bytes());
    buf[46..48].copy_from_slice(&40u16.to_le_bytes());
    buf[48..50].copy_from_slice(&shnum.to_le_bytes());
    buf[50..52].copy_from_slice(&shstrndx.to_le_bytes());

    let p = phoff as usize;
    for (i, word) in [1u32, text_off, base, base, text_size, text_size, 5, 0x1000]
        .into_iter()
        .enumerate()
    {
        buf[p + 4 * i..p + 4 * (i + 1)].copy_from_slice(&word.to_le_bytes());
    }

    buf[text_off as usize..text_off as usize + payload.len()].copy_from_slice(payload);

    if with_sections {
        buf[strtab_off as usize..strtab_off as usize + shstrtab.len()].copy_from_slice(shstrtab);
        let write_shdr = |buf: &mut [u8], idx: usize, fields: [u32; 10]| {
            let off = shoff as usize + idx * 40;
            for (i, word) in fields.into_iter().enumerate() {
                buf[off + 4 * i..off + 4 * (i + 1)].copy_from_slice(&word.to_le_bytes());
            }
        };
        write_shdr(&mut buf, 1, [1, 1, 6, base, text_off, text_size, 0, 0, 4, 0]);
        write_shdr(
            &mut buf,
            2,
            [7, 3, 0, 0, strtab_off, shstrtab.len() as u32, 0, 0, 1, 0],
        );
    }
    buf
}

fn write_temp_elf(tag: &str, bytes: &[u8]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("arm_movw_movt");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!(
        "{tag}-{}-{}.elf",
        std::process::id(),
        NEXT_ELF.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, bytes).unwrap();
    path
}

/// A32 `pair_fn` (`movw r0,#0x100; movt r0,#0x800; ldr r1,[r0]; ldr r2,[r0,#4]; bx lr`),
/// `orr_fn` (`movw r0,#0x100; orr r0,r0,#0x08000000; bx lr`), and `pred_fn`
/// (`movweq r0,#0x100; movteq r0,#0x800; bx lr`).
#[test]
fn a32_movw_movt_files_data_read_and_string_use_while_orr_and_predicated_movw_do_not() {
    let lo = (MSG_VMA & 0xffff) as u16;
    let hi = (MSG_VMA >> 16) as u16;
    let words: [u32; 11] = [
        a32_movw(0xe, 0, lo),
        a32_movt(0xe, 0, hi),
        0xe590_1000,
        0xe590_2004,
        0xe12f_ff1e,
        a32_movw(0xe, 0, lo),
        0xe380_0408,
        0xe12f_ff1e,
        a32_movw(0x0, 0, lo),
        a32_movt(0x0, 0, hi),
        0xe12f_ff1e,
    ];
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let flash = build_flash(&code);

    let map = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, flash).executable(true))
        .entry(LoadEntry::new(FLASH).named("pair_fn"))
        .entry(LoadEntry::new(FLASH + 0x14).named("orr_fn"))
        .entry(LoadEntry::new(FLASH + 0x20).named("pred_fn"));

    let prog = load_map("ARM:LE:32:v7", ArmIsa::Arm, &map);
    let view = prog.image_view().unwrap();
    let index = xrefs::build_in(
        &view,
        prog.arch(),
        prog.arch().translate(),
        &[FLASH, FLASH + 0x14, FLASH + 0x20],
    );

    let refs: Vec<(u64, XrefKind, &str)> = index
        .refs_to(MSG_VMA)
        .iter()
        .map(|r| (r.from, r.kind, &*r.instruction))
        .collect();
    assert_eq!(
        refs.iter().map(|&(f, k, _)| (f, k)).collect::<Vec<_>>(),
        vec![
            (FLASH + 0x04, XrefKind::Data),
            (FLASH + 0x08, XrefKind::Read),
        ],
        "expected movt Data and ldr Read only, not orr or movweq: {refs:?}"
    );
    assert!(
        refs[0].2.starts_with("movt"),
        "expected movt disassembly at +0x04, got {:?}",
        refs[0].2
    );

    let offset_reads: Vec<(u64, XrefKind)> = index
        .refs_to(MSG_VMA + 4)
        .iter()
        .map(|r| (r.from, r.kind))
        .collect();
    assert_eq!(offset_reads, vec![(FLASH + 0x0c, XrefKind::Read)]);

    let uses = string_uses_in(&prog, &view, &[(MSG_VMA, MSG_TEXT.len() as u64 + 1)]);
    let sites: Vec<(u64, Option<&str>)> = uses[0]
        .iter()
        .map(|u| (u.row.site, u.row.name.as_deref()))
        .collect();
    assert_eq!(
        sites,
        vec![(FLASH + 0x04, Some("pair_fn"))],
        "expected string use at movt in pair_fn: {sites:?}"
    );
}

/// Thumb-2 `thumb_pair` (`nop; movw r0,#0x100 @+0x02; movt r0,#0x800 @+0x06;
/// ldr r1,[r0] @+0x0a; bx lr @+0x0c; nop @+0x0e`) and `thumb_orr`
/// (`movw r0,#0x100; orr.w r0,r0,#0x08000000; bx lr` at `+0x10`).
#[test]
fn thumb2_movw_movt_works_at_halfword_alignment_and_rejects_orr() {
    let lo = (MSG_VMA & 0xffff) as u16;
    let hi = (MSG_VMA >> 16) as u16;
    let mut halves: Vec<u16> = Vec::new();
    halves.push(0xbf00);
    halves.extend(thumb2_movw(0, lo));
    halves.extend(thumb2_movt(0, hi));
    halves.extend([0x6801, 0x4770, 0xbf00]);
    let orr_fn_off = (halves.len() * 2) as u64;
    assert_eq!(orr_fn_off, 0x10);
    halves.extend(thumb2_movw(0, lo));
    halves.extend([0xf040, 0x6000]);
    halves.push(0x4770);

    let code: Vec<u8> = halves.iter().flat_map(|h| h.to_le_bytes()).collect();
    let flash = build_flash(&code);

    let map = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, flash).executable(true))
        .entry(LoadEntry::new(FLASH | 1).named("thumb_pair"))
        .entry(LoadEntry::new((FLASH + orr_fn_off) | 1).named("thumb_orr"));

    let prog = load_map("ARM:LE:32:Cortex", ArmIsa::Thumb, &map);
    let view = prog.image_view().unwrap();
    let index = xrefs::build_in(
        &view,
        prog.arch(),
        prog.arch().translate(),
        &[FLASH, FLASH + orr_fn_off],
    );

    let refs: Vec<(u64, XrefKind, &str)> = index
        .refs_to(MSG_VMA)
        .iter()
        .map(|r| (r.from, r.kind, &*r.instruction))
        .collect();
    assert_eq!(
        refs.iter().map(|&(f, k, _)| (f, k)).collect::<Vec<_>>(),
        vec![
            (FLASH + 0x06, XrefKind::Data),
            (FLASH + 0x0a, XrefKind::Read),
        ],
        "expected Thumb-2 movt Data at +0x06 and ldr Read at +0x0a: {refs:?}"
    );
    assert!(
        refs[0].2.starts_with("movt"),
        "expected Thumb-2 movt disassembly at +0x06, got {:?}",
        refs[0].2
    );

    let uses = string_uses_in(&prog, &view, &[(MSG_VMA, MSG_TEXT.len() as u64 + 1)]);
    let sites: Vec<(u64, Option<&str>)> = uses[0]
        .iter()
        .map(|u| (u.row.site, u.row.name.as_deref()))
        .collect();
    assert_eq!(sites, vec![(FLASH + 0x06, Some("thumb_pair"))]);
}

/// ELF `ET_EXEC` (both with a section table and sectionless `sstrip`) tracks
/// `movw`/`movt`, whereas ELF `ET_DYN` leaves no half.
#[test]
fn elf_exec_and_sectionless_elf_track_movw_movt_while_et_dyn_does_not() {
    let base: u32 = 0x0001_0000;
    let target: u64 = u64::from(base) + MSG_OFF;
    let lo = (target & 0xffff) as u16;
    let hi = (target >> 16) as u16;
    let words: [u32; 3] = [a32_movw(0xe, 0, lo), a32_movt(0xe, 0, hi), 0xe12f_ff1e];
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let payload = build_flash(&code);

    let specs_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../specs")
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    for (tag, e_type, with_sections, expected) in [
        ("exec-sections", 2u16, true, vec![(u64::from(base) + 4, XrefKind::Data)]),
        ("exec-sectionless", 2u16, false, vec![(u64::from(base) + 4, XrefKind::Data)]),
        ("dyn-sections", 3u16, true, Vec::new()),
    ] {
        let elf = build_arm_elf(e_type, base, &payload, with_sections);
        let path = write_temp_elf(tag, &elf);
        let mut prog = bootstrap_from_object_with_isa(
            path.to_str().unwrap(),
            "ARM:LE:32:v7",
            &[specs_dir.clone()],
            Some(ArmIsa::Arm),
        )
        .unwrap();
        prog.commit_pending_analysis().unwrap();
        let file = object::File::parse(&*elf).unwrap();
        let index = xrefs::build(&file, prog.arch(), prog.arch().translate(), &[u64::from(base)]);
        let got: Vec<(u64, XrefKind)> = index
            .refs_to(target)
            .iter()
            .map(|r| (r.from, r.kind))
            .collect();
        assert_eq!(got, expected, "{tag}: unexpected refs {got:?}");
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn big_endian_arm_movw_movt_does_not_carry_a_half() {
    let lo = (MSG_VMA & 0xffff) as u16;
    let hi = (MSG_VMA >> 16) as u16;
    let words: [u32; 3] = [a32_movw(0xe, 0, lo), a32_movt(0xe, 0, hi), 0xe12f_ff1e];
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
    let flash = build_flash(&code);

    let map = LoadMap::new()
        .region(LoadRegion::bytes(FLASH, flash).executable(true))
        .entry(LoadEntry::new(FLASH).named("be_pair"));

    let prog = load_map("ARM:BE:32:v7", ArmIsa::Arm, &map);
    let view = prog.image_view().unwrap();
    let index = xrefs::build_in(&view, prog.arch(), prog.arch().translate(), &[FLASH]);

    assert!(
        index.refs_to(MSG_VMA).is_empty(),
        "big-endian ARM must not file movw/movt refs: {:?}",
        index.refs_to(MSG_VMA)
    );
}
