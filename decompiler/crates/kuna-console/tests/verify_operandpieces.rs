//! `disassemble_structured_at` returns the text `disassemble_at` prints, tiled
//! by typed pieces: registers, constants, and addresses resolved to their
//! target (RIP- and PC-relative, flow targets, dereferenced fixed slots).
//!
//! Fixtures: `adrnext_x86_64`, `strlenscan_gcc9_O1_i386`, `adrnext_aarch64`,
//! `adrnext_arm`, plus in-memory `LoadMap` images. Bootstrapping needs the
//! built `.sla` files under `specs/`.

use std::path::PathBuf;

use kuna_console::engine::{
    bootstrap_from_object, Bootstrap, ConsoleProgram, LoadEntry, LoadMap, LoadRegion, PieceKind,
    StructuredAssembly,
};
use object::{Object, ObjectSection, SectionKind};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn specs_dir() -> String {
    repo_root().join("specs").to_str().unwrap().to_string()
}

fn fixture(name: &str) -> PathBuf {
    repo_root()
        .join("decompiler/crates/kuna-analysis/tests/fixtures")
        .join(name)
}

fn program(name: &str) -> ConsoleProgram {
    let spec_roots = vec![specs_dir()];
    bootstrap_from_object(fixture(name).to_str().unwrap(), "", &spec_roots)
        .expect("bootstrap fixture with built processor specs")
}

fn map_program(target: &str, base: u64, bytes: &[u8]) -> ConsoleProgram {
    let map = LoadMap::new()
        .region(LoadRegion::bytes(base, bytes.to_vec()).executable(true))
        .entry(LoadEntry::new(base));
    Bootstrap::new(&[specs_dir()])
        .target(target)
        .memory_map("test.bin", &map)
        .expect("bootstrap memory map with built processor specs")
}

fn insn(prog: &ConsoleProgram, vma: u64) -> StructuredAssembly {
    prog.disassemble_structured_at(vma)
        .expect("instruction decodes")
}

/// The non-text pieces with their text.
fn typed(s: &StructuredAssembly) -> Vec<(&str, &PieceKind)> {
    s.pieces
        .iter()
        .filter(|p| p.kind != PieceKind::Text)
        .map(|p| (s.text(p), &p.kind))
        .collect()
}

fn assert_reg(piece: (&str, &PieceKind), text: &str, name: &str, offset: u64, size: u32) {
    assert_eq!(piece.0, text);
    match piece.1 {
        PieceKind::Register {
            name: got_name,
            offset: got_offset,
            size: got_size,
            ..
        } => {
            assert_eq!(got_name, name);
            assert_eq!(*got_offset, offset);
            assert_eq!(*got_size, size);
        }
        other => panic!("expected Register({name}), got {other:?}"),
    }
}

fn assert_const(piece: (&str, &PieceKind), text: &str, value: i64) {
    assert_eq!(piece.0, text);
    match piece.1 {
        PieceKind::Constant { value: got, .. } => assert_eq!(*got, value),
        other => panic!("expected Constant({value}), got {other:?}"),
    }
}

fn assert_addr(
    piece: (&str, &PieceKind),
    text: &str,
    space: &str,
    offset: u64,
    code: bool,
    deref: bool,
) {
    assert_eq!(piece.0, text);
    match piece.1 {
        PieceKind::Address {
            space: got_space,
            offset: got_offset,
            code: got_code,
            deref: got_deref,
            ..
        } => {
            assert_eq!(got_space, space);
            assert_eq!(*got_offset, offset);
            assert_eq!(*got_code, code);
            assert_eq!(*got_deref, deref);
        }
        other => panic!("expected Address({space}:{offset:#x}), got {other:?}"),
    }
}

fn assert_matches_text_and_tiles(prog: &ConsoleProgram, vma: u64) -> StructuredAssembly {
    let (length, mnemonic, body) = prog.disassemble_at(vma).expect("text decode");
    let s = insn(prog, vma);
    assert_eq!((s.length, &s.mnemonic, &s.body), (length, &mnemonic, &body));
    let mut at = 0;
    for piece in &s.pieces {
        assert_eq!(piece.span.start, at, "{vma:#x} {body}");
        assert!(piece.span.end > at, "{vma:#x} {body}");
        at = piece.span.end;
    }
    assert_eq!(at, body.len(), "{vma:#x} {body}");
    s
}

#[test]
fn structured_text_matches_the_text_api_and_its_pieces_tile_the_body() {
    for (name, target) in [
        ("adrnext_x86_64", ""),
        ("strlenscan_gcc9_O1_i386", ""),
        ("adrnext_aarch64", ""),
        ("adrnext_arm", ""),
        ("adrnext_mips", ""),
        ("adrnext_mips64", ""),
        ("adrnext_ppc32", ""),
        ("adrnext_rv64", ""),
        ("adrnext_sh4", "SuperH4:LE:32:default"),
    ] {
        let spec_roots = vec![specs_dir()];
        let mut prog = bootstrap_from_object(fixture(name).to_str().unwrap(), target, &spec_roots)
            .expect("bootstrap fixture with built processor specs");
        prog.commit_pending_analysis()
            .expect("commit pending analysis");
        let bytes = std::fs::read(fixture(name)).unwrap();
        let file = object::File::parse(&*bytes).unwrap();
        let (mut decoded, mut addresses) = (0, 0);
        for section in file.sections().filter(|s| s.kind() == SectionKind::Text) {
            let end = section.address() + section.size();
            let mut vma = section.address();
            while vma < end {
                let Ok((length, mnemonic, body)) = prog.disassemble_at(vma) else {
                    assert!(
                        prog.disassemble_structured_at(vma).is_err(),
                        "{name} {vma:#x}"
                    );
                    vma += 1;
                    continue;
                };
                let s = insn(&prog, vma);
                assert_eq!(
                    (s.length, &s.mnemonic, &s.body),
                    (length, &mnemonic, &body),
                    "{name} {vma:#x}"
                );
                let mut at = 0;
                for piece in &s.pieces {
                    assert_eq!(piece.span.start, at, "{name} {vma:#x} {body}");
                    assert!(piece.span.end > at, "{name} {vma:#x} {body}");
                    at = piece.span.end;
                }
                assert_eq!(at, body.len(), "{name} {vma:#x} {body}");
                addresses += s
                    .pieces
                    .iter()
                    .filter(|p| matches!(p.kind, PieceKind::Address { .. }))
                    .count();
                decoded += 1;
                vma += length as u64;
            }
        }
        assert!(
            decoded > 10 && addresses > 0,
            "{name}: {decoded} decoded, {addresses} addresses"
        );
    }
}

#[test]
fn x86_64_loads_lea_cmp_jumps_calls_and_immediates_classify_cleanly() {
    // Code at 0x1000:
    //   0x1000 (7): 48 8b 15 c1 2f 00 00   mov rdx, qword ptr [rip + 0x2fc1]  -> [0x3fc8]
    //   0x1007 (7): 48 8d 3d 02 30 00 00   lea rdi, [rip + 0x3002]            -> 0x4010
    //   0x100e (7): 80 3d fb 2f 00 00 00   cmp byte ptr [rip + 0x2ffb], 0     -> [0x4010], 0
    //   0x1015 (6): ff 25 dd 2f 00 00      jmp qword ptr [rip + 0x2fdd]       -> [0x3ff8]
    //   0x101b (5): e8 10 00 00 00         call 0x1030
    //   0x1020 (2): 74 0e                  jz 0x1030
    //   0x1022 (4): 48 83 ec 08            sub rsp, 0x8
    //   0x1026 (3): 8d 51 01               lea edx, [rcx + 0x1]
    //   0x1029 (1): 90                     nop
    let code: &[u8] = &[
        0x48, 0x8b, 0x15, 0xc1, 0x2f, 0x00, 0x00,
        0x48, 0x8d, 0x3d, 0x02, 0x30, 0x00, 0x00,
        0x80, 0x3d, 0xfb, 0x2f, 0x00, 0x00, 0x00,
        0xff, 0x25, 0xdd, 0x2f, 0x00, 0x00,
        0xe8, 0x10, 0x00, 0x00, 0x00,
        0x74, 0x0e,
        0x48, 0x83, 0xec, 0x08,
        0x8d, 0x51, 0x01,
        0x90,
    ];
    let prog = map_program("x86:LE:64:default", 0x1000, code);

    // RIP-relative load reads a fixed slot.
    let load = assert_matches_text_and_tiles(&prog, 0x1000);
    assert_eq!(load.body, "RDX,qword ptr [0x3fc8]");
    let load_typed = typed(&load);
    assert_eq!(load_typed.len(), 2);
    assert_reg(load_typed[0], "RDX", "RDX", 16, 8);
    assert_addr(load_typed[1], "0x3fc8", "ram", 0x3fc8, false, true);
    let operands: Vec<_> = load
        .pieces
        .iter()
        .map(|p| (load.text(p), p.operand))
        .collect();
    assert_eq!(
        operands,
        [
            ("RDX", Some(1)),
            (",", None),
            ("qword ptr [", Some(0)),
            ("0x3fc8", Some(0)),
            ("]", Some(0)),
        ]
    );

    // LEA takes the address as a value without dereferencing it.
    let lea = assert_matches_text_and_tiles(&prog, 0x1007);
    assert_eq!((lea.mnemonic.as_str(), lea.body.as_str()), ("LEA", "RDI,[0x4010]"));
    let lea_typed = typed(&lea);
    assert_eq!(lea_typed.len(), 2);
    assert_reg(lea_typed[0], "RDI", "RDI", 56, 8);
    assert_addr(lea_typed[1], "0x4010", "ram", 0x4010, false, false);

    // CMP dereferences the slot and compares against an immediate constant.
    let cmp = assert_matches_text_and_tiles(&prog, 0x100e);
    let cmp_typed = typed(&cmp);
    assert_eq!(cmp_typed.len(), 2);
    assert_addr(cmp_typed[0], "0x4010", "ram", 0x4010, false, true);
    assert_const(cmp_typed[1], "0x0", 0);

    // Indirect jump reads its slot as data (not a direct code target).
    let jmp = assert_matches_text_and_tiles(&prog, 0x1015);
    assert_eq!(jmp.body, "qword ptr [0x3ff8]");
    let jmp_typed = typed(&jmp);
    assert_eq!(jmp_typed.len(), 1);
    assert_addr(jmp_typed[0], "0x3ff8", "ram", 0x3ff8, false, true);

    // Direct call and conditional jump resolve to code targets (not derefs).
    let call = assert_matches_text_and_tiles(&prog, 0x101b);
    assert_eq!(call.mnemonic, "CALL");
    let call_typed = typed(&call);
    assert_eq!(call_typed.len(), 1);
    assert_addr(call_typed[0], "0x1030", "ram", 0x1030, true, false);

    let jz = assert_matches_text_and_tiles(&prog, 0x1020);
    assert_eq!(jz.mnemonic, "JZ");
    let jz_typed = typed(&jz);
    assert_eq!(jz_typed.len(), 1);
    assert_addr(jz_typed[0], "0x1030", "ram", 0x1030, true, false);

    // Immediates and register displacements remain constants.
    let sub = assert_matches_text_and_tiles(&prog, 0x1022);
    assert_eq!(sub.body, "RSP,0x8");
    let sub_typed = typed(&sub);
    assert_eq!(sub_typed.len(), 2);
    assert_reg(sub_typed[0], "RSP", "RSP", 32, 8);
    assert_const(sub_typed[1], "0x8", 8);

    let indexed_lea = assert_matches_text_and_tiles(&prog, 0x1026);
    assert_eq!(indexed_lea.body, "EDX,[RCX + 0x1]");
    let idx_typed = typed(&indexed_lea);
    assert_eq!(idx_typed.len(), 3);
    assert_reg(idx_typed[0], "EDX", "EDX", 16, 4);
    assert_reg(idx_typed[1], "RCX", "RCX", 8, 8);
    assert_const(idx_typed[2], "0x1", 1);

    // Zero-operand instruction has an empty body and no pieces.
    let nop = assert_matches_text_and_tiles(&prog, 0x1029);
    assert_eq!(nop.mnemonic, "NOP");
    assert!(nop.body.is_empty());
    assert!(nop.pieces.is_empty());

    // Unmapped address fails just like `disassemble_at`.
    assert!(prog.disassemble_structured_at(0x9000).is_err());
}

#[test]
fn x86_64_high_half_code_addresses_match_unsigned_hex_formatting() {
    // 64-bit high-half code (e.g. kernel text): `call` and `jz` propagate the
    // 64-bit code-address formatting flag through subtables so targets print as
    // unsigned hex (`0xffffffff80001020`), not signed `-0x...`.
    let base = 0xffff_ffff_8000_1000u64;
    let code: &[u8] = &[
        0xe8, 0x1b, 0x00, 0x00, 0x00, // call +0x1b -> 0xffffffff80001020
        0x74, 0x19,                   // jz +0x19   -> 0xffffffff80001020
    ];
    let prog = map_program("x86:LE:64:default", base, code);

    let call = assert_matches_text_and_tiles(&prog, base);
    assert_eq!(call.body, "0xffffffff80001020");
    let call_typed = typed(&call);
    assert_eq!(call_typed.len(), 1);
    assert_addr(
        call_typed[0],
        "0xffffffff80001020",
        "ram",
        0xffff_ffff_8000_1020,
        true,
        false,
    );

    let jz = assert_matches_text_and_tiles(&prog, base + 5);
    assert_eq!(jz.body, "0xffffffff80001020");
    let jz_typed = typed(&jz);
    assert_eq!(jz_typed.len(), 1);
    assert_addr(
        jz_typed[0],
        "0xffffffff80001020",
        "ram",
        0xffff_ffff_8000_1020,
        true,
        false,
    );
}

#[test]
fn i386_direct_slot_and_call_classify_cleanly() {
    // Code at 0x08048000:
    //   0x08048000 (5): a1 00 a0 04 08   mov eax, dword ptr [0x0804a000]
    //   0x08048005 (5): e8 06 00 00 00   call 0x08048010
    //   0x0804800a (3): 83 c4 10         add esp, 0x10
    let base = 0x0804_8000u64;
    let code: &[u8] = &[
        0xa1, 0x00, 0xa0, 0x04, 0x08,
        0xe8, 0x06, 0x00, 0x00, 0x00,
        0x83, 0xc4, 0x10,
    ];
    let prog = map_program("x86:LE:32:default", base, code);

    let load = assert_matches_text_and_tiles(&prog, base);
    let load_typed = typed(&load);
    assert_eq!(load_typed.len(), 2);
    assert_reg(load_typed[0], "EAX", "EAX", 0, 4);
    assert_addr(load_typed[1], "0x804a000", "ram", 0x0804_a000, false, true);

    let call = assert_matches_text_and_tiles(&prog, base + 5);
    let call_typed = typed(&call);
    assert_eq!(call_typed.len(), 1);
    assert_addr(call_typed[0], "0x8048010", "ram", 0x0804_8010, true, false);

    let add = assert_matches_text_and_tiles(&prog, base + 10);
    let add_typed = typed(&add);
    assert_eq!(add_typed.len(), 2);
    assert_reg(add_typed[0], "ESP", "ESP", 16, 4);
    assert_const(add_typed[1], "0x10", 0x10);
}

#[test]
fn aarch64_pc_relative_values_and_branch_targets_are_addresses() {
    let prog = program("adrnext_aarch64");
    let adr = assert_matches_text_and_tiles(&prog, 0x210128);
    assert_eq!(adr.body, "x0, 0x21012c");
    let adr_typed = typed(&adr);
    assert_eq!(adr_typed.len(), 2);
    assert_reg(adr_typed[0], "x0", "x0", 0x4000, 8);
    assert_addr(adr_typed[1], "0x21012c", "ram", 0x21012c, false, false);

    let bl = assert_matches_text_and_tiles(&prog, 0x210140);
    assert_eq!(bl.mnemonic, "bl");
    let bl_typed = typed(&bl);
    assert_eq!(bl_typed.len(), 1);
    assert_addr(bl_typed[0], "0x210120", "ram", 0x210120, true, false);

    let stp = assert_matches_text_and_tiles(&prog, 0x21013c);
    assert_eq!(stp.body, "x29, x30, [sp, #-0x10]!");
    let stp_typed = typed(&stp);
    assert_eq!(stp_typed.len(), 4);
    assert_reg(stp_typed[0], "x29", "x29", 0x40e8, 8);
    assert_reg(stp_typed[1], "x30", "x30", 0x40f0, 8);
    assert_reg(stp_typed[2], "sp", "sp", 8, 8);
    assert_const(stp_typed[3], "-0x10", -16);
}

#[test]
fn arm_and_thumb_branch_and_adr_resolve_to_their_targets() {
    let mut prog = program("adrnext_arm");
    prog.commit_pending_analysis()
        .expect("commit pending analysis for Thumb markers");

    // A32 `bl a_next` and `adr r0, 1f`.
    let bl = assert_matches_text_and_tiles(&prog, 0x200c8);
    assert_eq!(bl.mnemonic, "bl");
    let bl_typed = typed(&bl);
    assert_eq!(bl_typed.len(), 1);
    assert_addr(bl_typed[0], "0x200b4", "ram", 0x200b4, true, false);

    let adr = assert_matches_text_and_tiles(&prog, 0x200b4);
    assert_eq!(adr.body, "r0,0x200b8");
    let adr_typed = typed(&adr);
    assert_eq!(adr_typed.len(), 2);
    assert_reg(adr_typed[0], "r0", "r0", 0x20, 4);
    assert_addr(adr_typed[1], "0x200b8", "ram", 0x200b8, false, false);

    // Thumb-2 `adr.w r0, 1f` (`t_next + 2`) and `bl t_next` (`t_calls + 2`).
    let t_adr = assert_matches_text_and_tiles(&prog, 0x200e6);
    assert_eq!(t_adr.length, 4);
    let t_adr_typed = typed(&t_adr);
    assert_eq!(t_adr_typed.len(), 2);
    assert_reg(t_adr_typed[0], "r0", "r0", 0x20, 4);
    assert_addr(t_adr_typed[1], "0x200ea", "ram", 0x200ea, false, false);

    let t_bl = assert_matches_text_and_tiles(&prog, 0x200ee);
    assert_eq!(t_bl.mnemonic, "bl");
    let t_bl_typed = typed(&t_bl);
    assert_eq!(t_bl_typed.len(), 1);
    assert_addr(t_bl_typed[0], "0x200e4", "ram", 0x200e4, true, false);
}

#[test]
fn x86_64_flowthru_prefixes_segment_relative_and_negative_offsets() {
    // Code at 0x1000:
    //   0x1000 (5): f0 48 0f c1 07                lock xadd qword ptr [rdi], rax
    //   0x1005 (2): f3 a4                         rep movsb
    //   0x1007 (9): 64 48 8b 04 25 28 00 00 00    mov rax, qword ptr fs:[0x28]
    //   0x1010 (8): 48 8b 04 25 28 00 00 00       mov rax, qword ptr [0x28]
    //   0x1018 (4): 48 83 c4 f8                   add rsp, -0x8
    //   0x101c (4): 48 8b 45 f0                   mov rax, qword ptr [rbp + -0x10]
    //   0x1020 (8): 48 8b 04 25 00 10 00 80       mov rax, qword ptr [-0x7ffff000]
    //   0x1028 (2): eb fe                         jmp 0x1028
    let base = 0x1000u64;
    let code: &[u8] = &[
        0xf0, 0x48, 0x0f, 0xc1, 0x07,
        0xf3, 0xa4,
        0x64, 0x48, 0x8b, 0x04, 0x25, 0x28, 0x00, 0x00, 0x00,
        0x48, 0x8b, 0x04, 0x25, 0x28, 0x00, 0x00, 0x00,
        0x48, 0x83, 0xc4, 0xf8,
        0x48, 0x8b, 0x45, 0xf0,
        0x48, 0x8b, 0x04, 0x25, 0x00, 0x10, 0x00, 0x80,
        0xeb, 0xfe,
    ];
    let prog = map_program("x86:LE:64:default", base, code);

    // Chained flow-through prefixes (`LOCK` + `REX`): operands keep distinct
    // indices on the inner root constructor.
    let xadd = assert_matches_text_and_tiles(&prog, base);
    assert_eq!(xadd.mnemonic, "XADD.LOCK");
    let xadd_typed = typed(&xadd);
    assert_eq!(xadd_typed.len(), 2);
    assert_reg(xadd_typed[0], "RDI", "RDI", 56, 8);
    assert_reg(xadd_typed[1], "RAX", "RAX", 0, 8);
    let op_indices: Vec<Option<u32>> = xadd
        .pieces
        .iter()
        .filter(|p| p.kind != PieceKind::Text)
        .map(|p| p.operand)
        .collect();
    assert_eq!(op_indices.len(), 2);
    assert!(op_indices[0].is_some() && op_indices[1].is_some());
    assert_ne!(op_indices[0], op_indices[1]);

    let rep = assert_matches_text_and_tiles(&prog, base + 5);
    assert_eq!(rep.mnemonic, "MOVSB.REP");

    // Segment-relative `fs:[0x28]` has a dynamic offset handle (`offset_space`
    // is set), so `0x28` stays a Constant rather than a flat `ram:0x28` address;
    // the same encoding without `fs:` resolves to `ram:0x28` (`deref: true`).
    let fs_load = assert_matches_text_and_tiles(&prog, base + 7);
    let fs_typed = typed(&fs_load);
    assert_eq!(fs_typed.len(), 3);
    assert_reg(fs_typed[0], "RAX", "RAX", 0, 8);
    assert_eq!(fs_typed[1].0, "FS");
    assert!(matches!(fs_typed[1].1, PieceKind::Register { name, .. } if name == "FS"));
    assert_const(fs_typed[2], "0x28", 0x28);

    let abs_load = assert_matches_text_and_tiles(&prog, base + 0x10);
    let abs_typed = typed(&abs_load);
    assert_eq!(abs_typed.len(), 2);
    assert_reg(abs_typed[0], "RAX", "RAX", 0, 8);
    assert_addr(abs_typed[1], "0x28", "ram", 0x28, false, true);

    // Negative immediate and negative base-register displacement stay Constants.
    let add = assert_matches_text_and_tiles(&prog, base + 0x18);
    let add_typed = typed(&add);
    assert_eq!(add_typed.len(), 2);
    assert_reg(add_typed[0], "RSP", "RSP", 32, 8);
    assert_const(add_typed[1], "-0x8", -8);

    let disp = assert_matches_text_and_tiles(&prog, base + 0x1c);
    let disp_typed = typed(&disp);
    assert_eq!(disp_typed.len(), 3);
    assert_reg(disp_typed[0], "RAX", "RAX", 0, 8);
    assert_reg(disp_typed[1], "RBP", "RBP", 40, 8);
    assert_const(disp_typed[2], "-0x10", -16);

    // Sign-extended 32-bit absolute address maps to high-half 64-bit `ram` slot.
    let hi_slot = assert_matches_text_and_tiles(&prog, base + 0x20);
    let hi_typed = typed(&hi_slot);
    assert_eq!(hi_typed.len(), 2);
    assert_reg(hi_typed[0], "RAX", "RAX", 0, 8);
    assert_addr(
        hi_typed[1],
        "-0x7ffff000",
        "ram",
        0xffff_ffff_8000_1000,
        false,
        true,
    );

    // Self-loop backward branch resolves to its own address as a code target.
    let jmp = assert_matches_text_and_tiles(&prog, base + 0x28);
    assert_eq!(jmp.mnemonic, "JMP");
    let jmp_typed = typed(&jmp);
    assert_eq!(jmp_typed.len(), 1);
    assert_addr(jmp_typed[0], "0x1028", "ram", base + 0x28, true, false);
}

#[test]
fn word_addressed_branch_targets_are_byte_offsets() {
    // AVR code space is word-addressed: `rjmp` at word 0 reaches word 2 and
    // `jmp` names word 4. The spec prints byte offsets and exports the word
    // location; the pieces carry the byte offset, as every kuna address does.
    let prog = map_program(
        "avr8:LE:16:default",
        0,
        &[0x01, 0xc0, 0, 0, 0x0c, 0x94, 0x04, 0x00, 0, 0],
    );
    let rjmp = assert_matches_text_and_tiles(&prog, 0);
    assert_eq!(rjmp.mnemonic, "rjmp");
    let rjmp_typed = typed(&rjmp);
    assert_eq!(rjmp_typed.len(), 1);
    assert_addr(rjmp_typed[0], "0x4", "code", 4, true, false);

    let jmp = assert_matches_text_and_tiles(&prog, 4);
    assert_eq!(jmp.mnemonic, "jmp");
    let jmp_typed = typed(&jmp);
    assert_eq!(jmp_typed.len(), 1);
    assert_addr(jmp_typed[0], "0x8", "code", 8, true, false);
}
