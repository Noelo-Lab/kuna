//! A Cortex-M firmware's reads and writes of the Peripheral and System regions
//! are volatile: each one reaches a device register.

use crate::common;

use std::process::{Command, Output};

/// Thumb code at 0x08000040 (`clang -target thumbv7m-none-eabi`): `ldr r2,=0x40023800;
/// ldr r3,[r2]; orr r3,#1; str r3,[r2]; L1: ldr r3,[r2]; lsls r3,#30; bpl L1; movs r3,#1;
/// str r3,[r2,#8]; movs r3,#2; str r3,[r2,#8]; L2: ldr r3,[r2,#8]; and r3,#0xc; cmp r3,#8;
/// bne L2; movs r3,#0; str r3,[r2,#4]; bx lr` -- set an enable bit and wait for its ready
/// bit, write one register twice and wait for a status field, then a last write.
const CODE: [u8; 44] = [
    0x09, 0x4a, 0x13, 0x68, 0x43, 0xf0, 0x01, 0x03, 0x13, 0x60, 0x13, 0x68, 0x9b, 0x07, 0xfc, 0xd5, 0x01, 0x23,
    0x93, 0x60, 0x02, 0x23, 0x93, 0x60, 0x93, 0x68, 0x03, 0xf0, 0x0c, 0x03, 0x08, 0x2b, 0xfa, 0xd1, 0x00, 0x23,
    0x53, 0x60, 0x70, 0x47, 0x00, 0x38, 0x02, 0x40,
];

/// An ELF32 ARM executable loaded at 0x08000000: `.isr_vector` (16 words: initial
/// SP `sp`, then the reset vector and handlers, all 0x08000041) and `.text` = [`CODE`].
fn firmware(sp: u32) -> Vec<u8> {
    const BASE: u32 = 0x0800_0000;
    const EHDR: u32 = 52;
    const PHDR: u32 = 32;
    let entry = BASE + 0x41;
    let mut seg = Vec::new();
    seg.extend_from_slice(&sp.to_le_bytes());
    for _ in 1..16 {
        seg.extend_from_slice(&entry.to_le_bytes());
    }
    seg.extend_from_slice(&CODE);
    let seg_off = EHDR + PHDR;
    let shstr = b"\0.shstrtab\0.isr_vector\0.text\0";
    let shstr_off = seg_off + seg.len() as u32;
    let sh_off = shstr_off + shstr.len() as u32;

    let mut out = vec![0x7f, b'E', b'L', b'F', 1, 1, 1];
    out.resize(16, 0);
    let half = |out: &mut Vec<u8>, v: u16| out.extend_from_slice(&v.to_le_bytes());
    let word = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
    half(&mut out, 2); // ET_EXEC
    half(&mut out, 40); // EM_ARM
    word(&mut out, 1);
    word(&mut out, entry);
    word(&mut out, EHDR);
    word(&mut out, sh_off);
    word(&mut out, 0x0500_0200); // EABI5
    for v in [EHDR as u16, PHDR as u16, 1, 40, 4, 3] {
        half(&mut out, v);
    }
    // PT_LOAD, R+X, the whole image.
    for v in [1, seg_off, BASE, BASE, seg.len() as u32, seg.len() as u32, 5, 4] {
        word(&mut out, v);
    }
    out.extend_from_slice(&seg);
    out.extend_from_slice(shstr);
    let shdrs: [[u32; 10]; 4] = [
        [0; 10],
        [11, 1, 0x6, BASE, seg_off, 0x40, 0, 0, 4, 0],
        [23, 1, 0x6, BASE + 0x40, seg_off + 0x40, CODE.len() as u32, 0, 0, 4, 0],
        [1, 3, 0, 0, shstr_off, shstr.len() as u32, 0, 0, 1, 0],
    ];
    for shdr in shdrs {
        for v in shdr {
            word(&mut out, v);
        }
    }
    out
}

fn kuna(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kuna")).args(args).output().expect("run kuna")
}

fn decompile(image: &[u8], stem: &str) -> String {
    let path = common::scratch_file(stem, "elf");
    std::fs::write(&path, image).unwrap();
    let args = ["decompile", path.to_str().unwrap(), "0x8000040", "--addr", "--isa", "thumb"];
    let out = kuna(&args);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{args:?}: {text}\n{}", String::from_utf8_lossy(&out.stderr));
    std::fs::remove_file(&path).unwrap();
    text
}

#[test]
fn a_cortexm_firmware_reads_its_peripheral_registers_as_volatile() {
    let c = decompile(&firmware(0x2000_1000), "cortexm-device");
    assert!(c.contains("dat_40023800 = dat_40023800 | 1;"), "the enable bit is written: {c}");
    assert!(c.contains("(dat_40023800 << 0x1e)"), "the ready poll reads the register again: {c}");
    assert!(c.contains("dat_40023808 = 1;\n  dat_40023808 = 2;"), "both writes: {c}");
    assert!(c.contains("while ((dat_40023808 & 0xc) != 8)"), "the status poll reads the register: {c}");
    assert!(c.contains("dat_40023804 = 0;"), "the write after the poll: {c}");
}

#[test]
fn an_arm_image_without_a_vector_table_keeps_memory_reads() {
    // An initial SP outside the SRAM region: not a Cortex-M vector table.
    let c = decompile(&firmware(0x0000_1000), "cortexm-device-none");
    assert!(!c.contains("dat_40023804 = 0;"), "memory reads still fold: {c}");
}
