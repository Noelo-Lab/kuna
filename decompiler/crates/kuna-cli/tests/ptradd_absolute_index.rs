//! A constant that names an address inside a named object is an unsigned byte
//! offset, never a host-sized negative delta.
//!
//! Z80 (`z80:LE:16:default:default`) has 16-bit pointers and a 64 KiB `ram`
//! space, so `LD HL,0x8040; ADD HL,DE` addresses `0x8040 + DE` modulo 0x10000.
//! Printing that constant as `-0x7fc0` — the same two's-complement bits at 16
//! bits — names a *different* address once the host widens it, so the C stops
//! computing what the p-code computes.  The index of a pointer whose base is an
//! absolute location is an unsigned byte offset of the pointer's width; a delta
//! relative to a variable base (`p[-1]`) keeps its sign.

use crate::common;

use std::process::Command;

/// Decompile the Z80 function at `entry` of `bytes` and return its C.
fn decompile(tag: &str, bytes: &[u8], entry: &str, asserts: &[&str]) -> String {
    let path = common::scratch_file(tag, "bin");
    std::fs::write(&path, bytes).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kuna"));
    cmd.args([
        "decompile",
        path.to_str().unwrap(),
        entry,
        "--addr",
        "--raw-image",
        "--target",
        "z80:LE:16:default:default",
        "--base",
        "0x0",
        "--json",
    ]);
    for directive in asserts {
        cmd.arg("--assert").arg(directive);
    }
    let out = cmd.output().expect("run kuna");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    );
    assert!(out.status.success(), "{tag}: {stdout}\n{stderr}");
    let document: serde_json::Value = serde_json::from_str(&stdout).expect("valid CLI JSON");
    document["functions"][0]["code"].as_str().expect("decompiled C").to_owned()
}

/// `mem` covers the whole `ram` space from address 0, so `0x8040` names
/// `mem[0x8040]`.
const MEM: &str = "data 0x0 volatile unsigned char mem[65536]";

/// Code at 0x100 (so the function does not share address 0 with `mem`):
/// `LD HL,0x8040; ADD HL,DE; LD A,(HL); RET`.  The sum is an index into an
/// absolute location, so its constant is the unsigned byte offset `0x8040`,
/// and because that offset can carry the sum past 16 bits (`DE = 0x9000`
/// addresses `0x1040`) the sum is reduced to the pointer width: `a0 + 0x8040`
/// alone would index past `mem[65535]`.
#[test]
fn a_named_absolute_base_indexes_with_an_unsigned_byte_offset() {
    let mut image = vec![0u8; 0x100];
    image.extend_from_slice(&[0x21, 0x40, 0x80, 0x19, 0x7e, 0xc9]);
    let code = decompile("ptradd_abs_base", &image, "0x100", &[MEM]);
    assert!(!code.contains("-0x7fc0"), "{code}");
    assert!(code.contains("(unsigned short)(a0 + 0x8040)"), "{code}");
}

/// `LD A,(0x8040); RET`: a constant index cannot wrap, so it stays a plain
/// unsigned subscript with no reduction.
#[test]
fn a_constant_index_needs_no_reduction() {
    let code = decompile("ptradd_const_index", &[0x3a, 0x40, 0x80, 0xc9], "0x0", &[MEM]);
    assert!(code.contains("mem[0x8040]"), "{code}");
    assert!(!code.contains("(unsigned short)"), "{code}");
}

/// `LD HL,0x8000; LD B,4; LD (HL),A; INC HL; DJNZ -4; RET`: a constant pointer
/// at the start of a named object keeps naming that object (`buf`), never a
/// negative address.
#[test]
fn an_absolute_pointer_constant_stays_unsigned() {
    let code = decompile(
        "ptradd_abs_const",
        &[0x21, 0x00, 0x80, 0x06, 0x04, 0x77, 0x23, 0x10, 0xfc, 0xc9],
        "0x0",
        &["data 0x8000 volatile unsigned char buf[0x8000]"],
    );
    assert!(!code.contains("-0x8000"), "{code}");
    assert!(code.contains("buf"), "{code}");
}

/// `DEC HL; LD A,(HL); RET`: a delta from a variable pointer base is signed
/// two's complement, and `-1` is what it means.
#[test]
fn a_variable_pointer_delta_keeps_its_sign() {
    let code = decompile("ptradd_var_delta", &[0x2b, 0x7e, 0xc9], "0x0", &[]);
    assert!(code.contains("[-1]"), "{code}");
    assert!(!code.contains("0xffff"), "{code}");
}

/// `LD HL,(gp); DEC HL; LD E,(HL); LD D,0; LD HL,0x8040; ADD HL,DE;
/// LD A,(HL); RET`: the absolute index `gp[-1] + 0x8040` reduces to 16 bits,
/// but the load inside it is its own expression, so its delta from the
/// variable base `gp` keeps its sign rather than reading `gp[0xffff]`.
#[test]
fn a_delta_nested_in_an_absolute_index_keeps_its_sign() {
    let mut image = vec![0u8; 0x100];
    image.extend_from_slice(&[
        0x2a, 0x00, 0x90, 0x2b, 0x5e, 0x16, 0x00, 0x21, 0x40, 0x80, 0x19, 0x7e, 0xc9,
    ]);
    let code = decompile(
        "ptradd_abs_nested",
        &image,
        "0x100",
        &[MEM, "data 0x9000 unsigned char *gp"],
    );
    assert!(code.contains("mem[(unsigned short)("), "{code}");
    assert!(code.contains("-1") && code.contains("+ 0x8040)]"), "{code}");
    assert!(!code.contains("0xffff"), "{code}");
}

/// An SDCC frame function (`PUSH IX; LD IX,0; ADD IX,SP; ...; LD (IX-4),A`):
/// its frame pointer is the stack pointer, a variable, so its constant indices
/// stay signed deltas (`[-4]`) even with `mem` covering `0xfffc`.
#[test]
fn a_frame_pointer_delta_keeps_its_sign() {
    let mut image = vec![0u8; 0x200];
    image.extend_from_slice(&[
        0xdd, 0xe5, 0xdd, 0x21, 0x00, 0x00, 0xdd, 0x39, 0xf5, 0xf5, 0xdd, 0x6e, 0x06, 0xdd, 0x66,
        0x07, 0xe5, 0xdd, 0x6e, 0x04, 0xdd, 0x66, 0x05, 0xe5, 0xdd, 0x6e, 0x0e, 0xdd, 0x66, 0x0f,
        0xe5, 0xdd, 0x6e, 0x0c, 0xdd, 0x66, 0x0d, 0xe5, 0xcd, 0xfe, 0x13, 0xf1, 0xf1, 0xf1, 0xf1,
        0xdd, 0x7e, 0x08, 0xdd, 0x77, 0xfc, 0xdd, 0x7e, 0x09, 0xdd, 0x77, 0xfd, 0xdd, 0x7e, 0x0a,
        0xdd, 0x77, 0xfe, 0xdd, 0x7e, 0x0b, 0xdd, 0x77, 0xff, 0x7d, 0xdd, 0xae, 0xfc, 0x6f, 0x7c,
        0xdd, 0xae, 0xfd, 0x67, 0x7b, 0xdd, 0xae, 0xfe, 0x5f, 0x7a, 0xdd, 0xae, 0xff, 0x57, 0xdd,
        0xf9, 0xdd, 0xe1, 0xc9,
    ]);
    let code = decompile("ptradd_abs_frame", &image, "0x200", &[MEM]);
    assert!(code.contains("[-4]"), "{code}");
    assert!(!code.contains("0xfffc"), "{code}");
}
