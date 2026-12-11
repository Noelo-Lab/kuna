//! `passthrough`'s tail-call result when the tail callees state different
//! widths in the same register: a function that tail-jumps to a callee stated
//! `int` and to one stated `long` returns the `int` in `decompile-all`, since
//! a tail jump cannot widen what its callee writes. The x86-64 object is gcc 11
//! -O2 code (source and recipe at [`X86_64_TEXT`]): `F` tail-jumps to `geta`,
//! which calls `F` back (openssh `globexp1`'s shape), and to `getb`. Two tail
//! callees of one width keep that width (`G`), and a callee narrower than four
//! bytes is no claim (`H`). The AArch64 object takes the same claim, where the
//! caller extends a narrow return too.
use crate::common;
use common::process;
use object::write::{Object, Symbol, SymbolSection};
use object::{Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope};
use std::process::Command;

/// `.text` of `gcc -O2 -fno-asynchronous-unwind-tables -fcf-protection=none -c`
/// over the source below, linked with `ld -e F` so the calls are resolved:
///
/// ```c
/// #define NI __attribute__((noinline))
/// NI long getb(const char *p, long *g) { return *g + (p[0] == 0); }
/// NI long getw(const char *p, long *g) { return *g - p[1]; }
/// NI signed char getn(const char *p, long *g) { return (signed char)(p[3] - g[2]); }
/// int F(const char *p, long *g);
/// NI int geta(const char *p, long *g) { F(p + 1, g); return p[2] == '}' ? -1 : (int)g[1] - 1; }
/// NI int F(const char *p, long *g) { if (g[3] == '{') return geta(p, g); return getb(p, g); }
/// NI long G(const char *p, long *g) { if (g[3] == 'x') return getb(p, g); return getw(p, g); }
/// NI signed char H(const char *p, long *g) { if (g[3] == 'y') return getn(p, g); return getb(p, g); }
/// ```
const X86_64_TEXT: &str = concat!(
    "31c0803f000f94c0480306c30f1f4000480fbe5701488b064829d0c30f1f4000",
    "0fb647032a4610c30f1f84000000000048837e187b74114883ec08e8c0ffffff",
    "4883c408c30f1f00eb06660f1f440000554889f5534889fb4883c7014883ec08",
    "e8cbffffff807b027d7415488b450883e8014883c4085b5dc30f1f8000000000",
    "b8ffffffffebeb660f1f84000000000048837e18787409e974ffffff0f1f4000",
    "e95bffffff66662e0f1f84000000000048837e18797409e844ffffffc30f1f00",
    "e95bffffff",
);

const X86_64_SYMBOLS: &[(&str, u64, u64)] = &[
    ("getb", 0x00, 0x0c),
    ("getw", 0x10, 0x0c),
    ("getn", 0x20, 0x08),
    ("F", 0x30, 0x1a),
    ("geta", 0x50, 0x37),
    ("G", 0x90, 0x15),
    ("H", 0xb0, 0x15),
];

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

fn words(code: &[u32]) -> Vec<u8> {
    code.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn object_file(arch: Architecture, text: &[u8], symbols: &[(&str, u64, u64)]) -> Vec<u8> {
    let mut object = Object::new(BinaryFormat::Elf, arch, Endianness::Little);
    let section = object.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    object.append_section_data(section, text, 16);
    for &(name, value, size) in symbols {
        object.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value,
            size,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        });
    }
    object.write().unwrap()
}

/// clang -O2 AArch64: `geti` returns a `w0` it computes, `getb` and `getw` an
/// `x0`; `pick` and `same` are `ldr x8,[x1,#24]; cmp x8,#imm; b.ne +8` and two
/// `b`s, to `geti` and `getb`, and to `getb` and `getw`.
fn aarch64_object() -> Vec<u8> {
    let funcs: [(&str, Vec<u8>, &[(&str, u64)]); 5] = [
        ("getb", words(&[0x39400008, 0xf9400029, 0x7100011f, 0x9a891520, 0xd65f03c0]), &[]),
        ("getw", words(&[0xf9400028, 0x39400409, 0xcb090100, 0xd65f03c0]), &[]),
        ("geti", words(&[0x39400c08, 0x39404029, 0x4b090100, 0xd65f03c0]), &[]),
        (
            "pick",
            words(&[0xf9400c28, 0xf101e51f, 0x54000041, 0x14000000, 0x14000000]),
            &[("geti", 12), ("getb", 16)],
        ),
        (
            "same",
            words(&[0xf9400c28, 0xf101e11f, 0x54000041, 0x14000000, 0x14000000]),
            &[("getb", 12), ("getw", 16)],
        ),
    ];
    let mut text = Vec::new();
    let mut at = Vec::new();
    for (_, code, _) in &funcs {
        at.push(text.len() as u64);
        text.extend_from_slice(code);
    }
    for (k, (_, _, branches)) in funcs.iter().enumerate() {
        for &(target, off) in branches.iter() {
            let to = at[funcs.iter().position(|(n, _, _)| *n == target).unwrap()];
            let from = at[k] + off;
            let word = 0x14000000u32 | (((to as i64 - from as i64) >> 2) as u32 & 0x3ffffff);
            text[from as usize..from as usize + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
    let symbols: Vec<(&str, u64, u64)> =
        funcs.iter().zip(&at).map(|((name, code, _), &value)| (*name, value, code.len() as u64)).collect();
    object_file(Architecture::Aarch64, &text, &symbols)
}

fn decompile_all(path: &std::path::Path) -> Vec<(String, String)> {
    let binary = std::env::var_os("KUNA_TEST_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_kuna").into());
    let output = process::required_output(Command::new(binary).args(["decompile-all", path.to_str().unwrap(), "--json"]));
    let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    doc["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            assert!(f["error"].is_null(), "{f}");
            (f["name"].as_str().unwrap().to_owned(), f["code"].as_str().unwrap().to_owned())
        })
        .collect()
}

fn code(functions: &[(String, String)], name: &str) -> String {
    functions
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, c)| c.clone())
        .unwrap_or_else(|| panic!("no {name} in {functions:?}"))
}

#[test]
fn a_tail_call_cycle_returns_the_narrowest_stated_width() {
    let path = common::scratch_file("tail-return-widths", "o");
    std::fs::write(&path, object_file(Architecture::X86_64, &hex(X86_64_TEXT), X86_64_SYMBOLS)).unwrap();
    let functions = decompile_all(&path);
    assert!(code(&functions, "geta").starts_with("int geta("), "{functions:?}");
    assert!(code(&functions, "getb").starts_with("long getb("), "{functions:?}");
    let f = code(&functions, "F");
    assert!(f.starts_with("int F("), "{f}");
    assert!(f.contains("return geta(") && f.contains("return getb("), "{f}");
    let g = code(&functions, "G");
    assert!(g.starts_with("long G("), "{g}");
    assert!(g.contains("return getb(") && g.contains("return getw("), "{g}");
    let h = code(&functions, "H");
    assert!(h.starts_with("void H("), "{h}");
}

#[test]
fn an_aarch64_tail_call_returns_the_narrowest_stated_width() {
    let path = common::scratch_file("tail-return-widths-a64", "o");
    std::fs::write(&path, aarch64_object()).unwrap();
    let functions = decompile_all(&path);
    assert!(code(&functions, "geti").starts_with("int geti("), "{functions:?}");
    let pick = code(&functions, "pick");
    assert!(pick.starts_with("int pick("), "{pick}");
    assert!(pick.contains("return geti(") && pick.contains("return getb("), "{pick}");
    let same = code(&functions, "same");
    assert!(same.starts_with("long same("), "{same}");
}
