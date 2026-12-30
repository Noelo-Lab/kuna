//! A call of its own return address reads the PC, unless a return takes that address.
//! The decompiler, the raw inventory and `kuna xrefs` must agree on which it is.

use crate::common;
use object::write::{Object, Symbol, SymbolSection};
use object::{Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope};
use std::path::Path;

const TRICORE: (&str, u64) = ("tricore:LE:32:default", 0x8000_0000);
const HEXAGON: (&str, u64) = ("Hexagon:LE:32:default", 0x1000);
const THUMB: (&str, u64) = ("ARM:LE:32:v7", 0x1000);
const A64: (&str, u64) = ("AARCH64:LE:64:v8A", 0x1000);
const RISCV: (&str, u64) = ("RISCV:LE:32:RV32GC", 0x1000);
const NOTE: &str = "is an address in the original image and is not relocated";

fn bytes(hex: &str) -> Vec<u8> {
    let digits: Vec<u8> = hex.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    digits.chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect()
}

struct Image {
    file: tempfile::NamedTempFile,
    target: (&'static str, u64),
    isa: &'static str,
}

impl Image {
    fn new(target: (&'static str, u64), isa: &'static str, hex: &str) -> Image {
        let file = tempfile::Builder::new().suffix(".bin").tempfile().unwrap();
        std::fs::write(file.path(), bytes(hex)).unwrap();
        Image { file, target, isa }
    }

    fn kuna(&self, command: &str, extra: &[&str]) -> String {
        let specs = common::repo_root().join("specs");
        let path: &Path = self.file.path();
        let base = format!("{:#x}", self.target.1);
        let mut args = vec![command, path.to_str().unwrap()];
        args.extend_from_slice(extra);
        args.extend(["--raw-image", "--target", self.target.0, "--base", &base, "--sleighpath", specs.to_str().unwrap()]);
        if !self.isa.is_empty() {
            args.extend(["--isa", self.isa]);
        }
        let (stdout, stderr, status) = common::run_kuna(&args);
        assert_eq!(status, 0, "{command}: {stderr}");
        stdout
    }

    fn code(&self, extra: &[&str]) -> String {
        let entry = format!("{:#x}", self.target.1);
        self.kuna("decompile", &[&[entry.as_str(), "--mode", "fast"], extra].concat())
    }

    fn entries(&self, extra: &[&str]) -> Vec<u64> {
        let entry = format!("{:#x}", self.target.1);
        let text = self.kuna("functions", &[&["--json", "--entry", entry.as_str()], extra].concat());
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        doc["functions"].as_array().unwrap().iter().map(|row| row["address"].as_u64().unwrap()).collect()
    }

    /// The code after the call belongs to the function.
    #[track_caller]
    fn reads_the_pc(&self) -> String {
        let code = self.code(&[]);
        assert_eq!(code.matches("sub_").count(), 1, "{code}");
        assert_eq!(self.entries(&[]), [self.target.1], "{code}");
        code
    }

    #[track_caller]
    fn calls(&self, offset: u64) -> String {
        let callee = self.target.1 + offset;
        let code = self.code(&[]);
        assert!(code.contains(&format!("sub_{callee:x}")), "{code}");
        assert!(!code.contains(NOTE), "{code}");
        assert!(self.entries(&[]).contains(&callee), "{code}");
        code
    }
}

#[test]
fn the_address_of_the_next_instruction_is_data() {
    // The link is moved aside, set by a call of the next instruction, read and restored.
    for (target, isa, bytes, value) in [
        (TRICORE, "", "40b2 5d000200 40bf 402b 80f2 0090", "0x80000006"),
        (HEXAGON, "", "02407f70 00c0007f 0440005a a1c00078 00c21fb0 1fc06270 00c09f52", "00001020"),
        (THUMB, "thumb", "7246 00f000f8 7046 9646 7047", "0x1007"),
        (A64, "", "e2031eaa 01000094 e0031eaa fe0302aa c0035fd6", "0x1008"),
        (RISCV, "", "13860000 ef004000 13850000 93000600 67800000", "0x1008"),
    ] {
        let code = Image::new(target, isa, bytes).reads_the_pc();
        assert!(code.contains(value), "{code}");
        assert_eq!(code.matches(NOTE).count(), 1, "{code}");
    }
}

#[test]
fn a_table_after_the_code_is_read_through_the_address() {
    let image = Image::new(TRICORE, "", "40b2 5d000200 40bf 402b 4832 0090 0000 44332211");
    let code = image.reads_the_pc();
    assert!(code.contains("80000012"), "{code}");
    assert_eq!(code.matches(NOTE).count(), 1, "{code}");
}

#[test]
fn position_independent_code_of_gcc_for_tricore_is_one_function() {
    // `void *lab(void) { __label__ h; h: return &&h; }` with -O2 -mcode-pic.
    let image = Image::new((TRICORE.0, 0x8000_007c), "",
        "40bf 7b0000f8 5d000200 80be 1b6f08f0 91000028 a2fe d9223c10 012e0026 40fb 0090");
    let code = image.code(&[]);
    assert!(code.contains("return sub_8000007c;"), "{code}");
    assert_eq!(code.matches(NOTE).count(), 1, "{code}");
    assert_eq!(image.entries(&[]), [0x8000_007c]);
}

#[test]
fn a_restored_return_address_leaves_only_control_flow() {
    // The frame holds the caller's address, so the return goes there and the code
    // after the call runs once.
    for (target, isa, bytes) in [
        (HEXAGON, "", "00c09da0 0440005a a1c00078 20c000b0 1ec01e96"),
        (THUMB, "thumb", "10b5 00f000f8 0130 10bd"),
        (A64, "", "fd7bbfa9 01000094 00040091 fd7bc1a8 c0035fd6"),
    ] {
        let code = Image::new(target, isa, bytes).reads_the_pc();
        assert!(code.contains("+ 1"), "{code}");
        assert!(!code.contains(NOTE), "{code}");
    }
}

#[test]
fn a_return_that_can_take_the_address_keeps_the_call() {
    for (target, isa, bytes, offset) in [
        // The same register is read as data, then returned through on the first pass.
        (TRICORE, "", "40b2 8202 5d000200 c212 c2f4 8e42 dc0b 402b 0090", 8),
        // A jump through a copy of the link.
        (HEXAGON, "", "1cc07f70 0440005a 00c0007f 204000b0 03407f70 1fc07c70 00c08352", 12),
        // The callee keeps the address in its own frame.
        (THUMB, "thumb", "f446 00f000f8 10b5 0130 10bd", 6),
        (A64, "", "e9031eaa 01000094 fd7bbfa9 00040091 fd7bc1a8 c0035fd6", 8),
        // A leaf returns through the link.
        (RISCV, "", "13860000 ef004000 13051500 67800000", 8),
    ] {
        Image::new(target, isa, bytes).calls(offset);
    }
}

#[test]
fn an_address_that_cannot_be_followed_keeps_the_call() {
    for (target, bytes, offset) in [
        // Stored through an unknown pointer.
        (A64, "e9031eaa 01000094 1e0000f9 fe0309aa c0035fd6", 8),
        // Partly overwritten, then returned through.
        (A64, "e9031eaa 01000094 1e0182f2 c0035fd6", 8),
        // A jump through a register that nothing here defines.
        (A64, "e9031eaa 01000094 e0031eaa 20011fd6", 8),
        // Given to a callee, whose result is returned through.
        (A64, "f3031eaa 01000094 e0031eaa 03000094 fe0300aa c0035fd6 c0035fd6", 8),
        // A callee writes it to the caller's stack slot, which is returned through.
        (A64, "ff4300d1 fe0300f9 01000094 e0030091 e1031eaa 04000094 fe0340f9 ff430091 c0035fd6 010000f9 c0035fd6", 12),
        // The same through memory at a fixed address.
        (A64, "42010010 5e0000f9 01000094 e1031eaa 03000094 be000058 c0035fd6 62000010 410000f9 c0035fd6 0000000000000000", 12),
        // The packet of the call sets a second register to it, which a callee stores.
        (HEXAGON, "01c09da0 00df9da1 0144496a 04c0005a 00c01db0 06c0005a 1fc09d91 00c09f52 00c180a1 00c09f52", 16),
        // A conditional call leaves the link alone when it is not taken.
        (HEXAGON, "02407f70 00c0007f 0440005d a1c00078 00c07f70 1fc06270 00c09f52", 16),
    ] {
        Image::new(target, "", bytes).calls(offset);
    }
}

#[test]
fn a_call_that_saves_more_than_a_link_register_stays_a_call() {
    // CALL returns through the saved context, and FCALL through the stack.
    Image::new(TRICORE, "", "5c01 80bf 6c40 0090").calls(2);
    Image::new(TRICORE, "", "61000200 80bf 0090").calls(4);
}

#[test]
fn a_declared_target_stays_a_function() {
    let image = Image::new(TRICORE, "", "40b2 5d000200 40bf 402b 80f2 0090");
    let declare = ["--define-function", "0x80000006=declared"];
    let code = image.code(&declare);
    assert!(code.contains("declared("), "{code}");
    assert_eq!(image.entries(&declare), [0x8000_0000, 0x8000_0006]);
}

/// What the function `f` transfers to in an object file, by `kuna xrefs`.
fn transfers(architecture: Architecture, target: &str, hex: &str) -> Vec<String> {
    let mut object = Object::new(BinaryFormat::Elf, architecture, Endianness::Little);
    let section = object.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    let code = bytes(hex);
    object.append_section_data(section, &code, 4);
    object.add_symbol(Symbol {
        name: b"f".to_vec(), value: 0, size: code.len() as u64, kind: SymbolKind::Text, scope: SymbolScope::Linkage,
        weak: false, section: SymbolSection::Section(section), flags: SymbolFlags::None,
    });
    let file = tempfile::Builder::new().suffix(".o").tempfile().unwrap();
    std::fs::write(file.path(), object.write().unwrap()).unwrap();
    let specs = common::repo_root().join("specs");
    let (stdout, stderr, status) = common::run_kuna(&[
        "xrefs", file.path().to_str().unwrap(), "--from", "f", "--json", "--target", target,
        "--sleighpath", specs.to_str().unwrap(),
    ]);
    assert_eq!(status, 0, "{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    doc["xrefs"].as_array().unwrap().iter().map(|row| row["kind"].as_str().unwrap().to_owned())
        .filter(|kind| kind == "call" || kind == "jump").collect()
}

#[test]
fn cross_references_follow_the_same_rule() {
    let hexagon = |code| transfers(Architecture::Hexagon, HEXAGON.0, code);
    // A jump inside the function is no reference.
    assert_eq!(hexagon("00c09da0 0440005a a1c00078 20c000b0 1ec01e96"), Vec::<String>::new());
    assert_eq!(hexagon("1cc07f70 0440005a 00c0007f 204000b0 03407f70 1fc07c70 00c08352"), ["call"]);
    let a64 = |code| transfers(Architecture::Aarch64, A64.0, code);
    assert_eq!(a64("e2031eaa 01000094 e0031eaa fe0302aa c0035fd6"), Vec::<String>::new());
    assert_eq!(a64("e9031eaa 01000094 fd7bbfa9 00040091 fd7bc1a8 c0035fd6"), ["call"]);
}
