//! What a PowerPC64 function reaches through its TOC pointer is referenced by
//! the instruction that reaches it, under both ABIs and both linkers' layouts.

use crate::common;
use object::{Object, ObjectSection, ObjectSymbol, ObjectSymbolTable};
use serde_json::Value;

fn report(image: &str, args: &[&str]) -> Value {
    let image = common::fixture(image);
    let mut argv = vec!["xrefs", image.as_str()];
    argv.extend(args);
    argv.push("--json");
    let (stdout, stderr, status) = common::run_kuna(&argv);
    assert_eq!(status, 0, "{argv:?}\n{stderr}\n{stdout}");
    serde_json::from_str(&stdout).unwrap()
}

fn rows(image: &str, args: &[&str]) -> Vec<Value> {
    let doc = report(image, args);
    doc["xrefs"].as_array().unwrap().clone()
}

fn symbol(image: &str, name: &str) -> u64 {
    let bytes = std::fs::read(common::fixture(image)).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    file.symbols().find(|s| s.name() == Ok(name)).unwrap_or_else(|| panic!("{name} in {image}")).address()
}

/// What `function` reads, writes or takes the address of, in address order of
/// the instructions.
fn accesses(image: &str, function: &str) -> Vec<(u64, String)> {
    rows(image, &["--from", function, "--kind", "read,write,data"])
        .iter()
        .map(|r| (r["to_address"].as_u64().unwrap(), r["kind"].as_str().unwrap().to_owned()))
        .collect()
}

fn one(to: u64, kind: &str) -> Vec<(u64, String)> {
    vec![(to, kind.to_owned())]
}

/// The slot each dynamic relocation fills, by the symbol it names.
fn slot(image: &str, name: &str) -> u64 {
    let bytes = std::fs::read(common::fixture(image)).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let symbols = file.dynamic_symbol_table().unwrap();
    file.dynamic_relocations()
        .unwrap()
        .find_map(|(at, reloc)| match reloc.target() {
            object::RelocationTarget::Symbol(index) => (symbols.symbol_by_index(index).unwrap().name() == Ok(name)).then_some(at),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{name} in {image}"))
}

/// GCC loads the table pointer from the TOC in the small model and
/// adds a split offset to r2 in the medium model.
#[test]
fn a_toc_switch_reaches_the_import_read_in_each_case() {
    for (image, dispatch) in [
        ("toc_switch_ppc64_small.so", "0x35c"),
        ("toc_switch_ppc64_medium.so", "0x350"),
        ("toc_switch_ppc64le_small.so", "0x354"),
        ("toc_switch_ppc64le_medium.so", "0x348"),
    ] {
        let readers = rows(image, &["--to", "first"]);
        assert_eq!(readers.len(), 1, "{image}");
        assert_eq!(readers[0]["from_function"]["name"], "choose");
        assert_eq!(readers[0]["kind"], "read");
        let cases = rows(image, &["--from", dispatch, "--kind", "jump"]);
        assert_eq!(cases.len(), 6, "{image}");
        let refs = rows(image, &["--from", "choose"]);
        for name in ["first", "second", "third", "fourth", "fifth", "sixth"] {
            let word = slot(image, name);
            assert!(refs.iter().any(|r| r["kind"] == "read" && r["to_address"] == word), "{image}: {name}");
        }
    }
}

const ELF_V1: &str = "toc_switch_ppc64_small.so";
const ELF_V2: &str = "toc_switch_ppc64le_small.so";

/// In the linked images the instruction addresses are also file offsets.
fn patched_switch(image: &str, change: impl FnOnce(&mut Vec<u8>), args: &[&str]) -> Value {
    let mut bytes = std::fs::read(common::fixture(image)).unwrap();
    change(&mut bytes);
    let path = common::scratch_file("toc-switch", "so");
    std::fs::write(&path, bytes).unwrap();
    let doc = report(path.to_str().unwrap(), args);
    std::fs::remove_file(path).unwrap();
    doc
}

fn word(bytes: &mut [u8], at: usize, value: u32) {
    let word = if bytes[5] == object::elf::ELFDATA2MSB { value.to_be_bytes() } else { value.to_le_bytes() };
    bytes[at..at + 4].copy_from_slice(&word);
}

#[derive(Clone, Copy)]
enum Bypass {
    Branch(u32),
    LocalEntry(u8, Option<u64>),
    Replace(usize, u32),
    SplitAddress,
    ByteDomain,
    Interior,
}

/// Move the table and cases together into the padding at the end of
/// .text. Make room for three words around the compare and branch.
fn selector_cases(image: &str, before: &[u32], after: &[u32], bypass: Option<Bypass>) -> Vec<u64> {
    let query = |args: &[&str]| selector_query(image, before, after, bypass, args);
    let doc = query(&[]);
    assert_eq!(doc["xrefs"], query(&["--option", "switchextent", "off"])["xrefs"]);
    doc["xrefs"].as_array().unwrap().iter().map(|r| r["to_address"].as_u64().unwrap()).collect()
}

fn selector_query(image: &str, before: &[u32], after: &[u32], bypass: Option<Bypass>, options: &[&str]) -> Value {
    let (start, cases, addend) = if image == ELF_V1 { (0x340, 0x380, 0x2ac) } else { (0x338, 0x370, 0x298) };
    let jump = start + 0x28;
    let address = format!("{jump:#x}");
    let change = |b: &mut Vec<u8>| {
        b.copy_within(start..cases + 0x68, start + 12);
        word(b, addend, (jump + 4) as u32);
        let cmp = start + 4 * before.len();
        let default = cases + 12 + 0x60;
        assert!(before.len() + after.len() <= 3);
        for (i, &insn) in before.iter().enumerate() {
            word(b, start + i * 4, insn);
        }
        word(b, cmp, 0x2809_0005); // cmplwi r9,5
        word(b, cmp + 4, 0x4181_0000 | (default - cmp - 4) as u32); // bgt default
        for (i, at) in (cmp + 8..start + 20).step_by(4).enumerate() {
            word(b, at, after.get(i).copied().unwrap_or(0x6000_0000)); // nop
        }
        word(b, start + 24, 0x7929_1764); // sldi r9,r9,2
        word(b, start + 28, 0x7d2a_4aaa); // lwax r9,r10,r9
        match bypass {
            Some(Bypass::Replace(offset, insn)) => word(b, start + offset, insn),
            Some(Bypass::ByteDomain) => {
                assert_eq!(image, ELF_V1);
                // Extend .text and its segment for 256 entries and four arms.
                word(b, 0x40 + 36, 0x77c);
                word(b, 0x40 + 44, 0x77c);
                word(b, 0x1210 + 5 * 64 + 36, 0x77c - 0x340);
                word(b, cmp, 0x2809_00ff); // cmplwi r9,255
                word(b, cmp + 4, 0x4181_0424); // bgt 0x76c
                for i in 0..256 {
                    word(b, jump + 4 + i * 4, 0x400 + (i % 4) as u32 * 4);
                }
                for at in (0x76c..0x77c).step_by(4) {
                    word(b, at, 0x4e80_0020); // blr
                }
            }
            Some(Bypass::SplitAddress) => {
                // Both images have r2 = 0x9f00. Finish the address started
                // by addis r10,r2,-1 before the second lbz.
                word(b, start + 20, 0x394a_0000 | (jump + 4 + 0x6100) as u32); // addi r10,r10,lo
                word(b, start + 24, 0x7969_1764); // sldi r9,r11,2
            }
            Some(Bypass::Interior) => {
                assert_eq!(image, ELF_V1);
                word(b, 0xefc, (cmp + 8) as u32); // unnamed .opd word at the reload
            }
            Some(Bypass::Branch(opcode)) => {
                // A case reaches the compare without executing the load.
                let at = cases + 12 + 0x2c;
                word(b, at, opcode | ((cmp as u32).wrapping_sub(at as u32) & 0x03ff_fffc));
            }
            Some(Bypass::LocalEntry(bits, size)) => {
                assert_eq!(image, ELF_V2);
                // st_other on choose in .dynsym and .symtab.
                for sym in [0x180 + 8 * 24, 0xf68 + 18 * 24] {
                    assert_eq!(b[sym + 5], 3 << 5);
                    b[sym + 5] = bits << 5;
                    if let Some(bytes) = size {
                        b[sym + 16..sym + 24].copy_from_slice(&bytes.to_le_bytes());
                    }
                }
            }
            None => {}
        }
    };
    let args = ["--from", &address, "--kind", "jump"];
    patched_switch(image, change, &[&args[..], options].concat())
}

const LOAD_WORD: u32 = 0x8123_0000; // lwz r9,0(r3)
const LOAD_BYTE: u32 = 0x8923_0000; // lbz r9,0(r3)

const STABLE: &[&str] = &["--option", "switchextent", "stable-byte"];

#[test]
fn toc_switch_reloading_a_byte_requires_explicit_stability() {
    for (image, first) in [(ELF_V1, 0x38c), (ELF_V2, 0x37c)] {
        let reload = |options: &[&str]| selector_query(image, &[LOAD_BYTE], &[LOAD_BYTE], None, options);
        for value in ["on", "off"] {
            assert_eq!(reload(&[STABLE, &["--option", "switchextent", value]].concat())["count"], 0);
        }
        let doc = reload(STABLE);
        let targets: Vec<_> = doc["xrefs"].as_array().unwrap().iter().map(|r| r["to_address"].as_u64().unwrap()).collect();
        assert_eq!(targets, (0..6).map(|i| first + i * 16).collect::<Vec<_>>());
        assert_eq!(doc["coverage"]["unread_tables_count"], 0);
        // The first case cannot corroborate the extent of a truncated read.
        assert_eq!(reload(&[STABLE, &["--option", "jumptablemax", "5"]].concat())["count"], 0);
    }
}

#[test]
fn stable_byte_includes_the_last_byte_value() {
    let cases = |limit| selector_query(ELF_V1, &[LOAD_BYTE], &[LOAD_BYTE], Some(Bypass::ByteDomain),
        &[STABLE, &["--option", "jumptablemax", limit]].concat());
    assert_eq!(cases("255")["count"], 0);
    let doc = cases("256");
    let targets: Vec<_> = doc["xrefs"].as_array().unwrap().iter().map(|r| r["to_address"].as_u64().unwrap()).collect();
    assert_eq!(targets, [0x76c, 0x770, 0x774, 0x778]);
}

#[test]
fn stable_byte_needs_the_same_address_and_a_complete_inline_table() {
    for image in [ELF_V1, ELF_V2] {
        let query = |load, after: &[u32], change| selector_query(image, &[load], after, change, STABLE)["count"].clone();
        // The reload can use another register and overlap TOC address setup.
        let other = 0x8963_0000; // lbz r11,0(r3)
        let split = Some(Bypass::SplitAddress);
        let doc = selector_query(image, &[LOAD_BYTE], &[0x3d42_ffff, other], split, STABLE);
        let first = if image == ELF_V1 { 0x38c } else { 0x37c };
        let targets: Vec<_> = doc["xrefs"].as_array().unwrap().iter().map(|r| r["to_address"].as_u64().unwrap()).collect();
        assert_eq!(targets, (0..6).map(|i| first + i * 16).collect::<Vec<_>>());
        assert_eq!(query(LOAD_BYTE, &[0x3d42_0000, other], split), 0); // wrong high half
        let shift = Some(Bypass::Replace(24, 0x7969_1764)); // sldi r9,r11,2
        assert_eq!(query(LOAD_BYTE, &[0x3c62_0001, other], shift), 0); // addis overwrites r3
        assert_eq!(query(LOAD_WORD, &[LOAD_WORD], None), 0);
        assert_eq!(query(LOAD_BYTE, &[LOAD_BYTE + 1], None), 0);
        assert_eq!(query(LOAD_BYTE, &[0x8924_0000], None), 0); // another pointer
        assert_eq!(query(0x8929_0000, &[0x8929_0000], None), 0); // lbz r9,0(r9)
        assert_eq!(query(LOAD_BYTE, &[0x9883_0000, LOAD_BYTE], None), 0); // intervening stb
        // The default may share the first case, with other arms following it.
        let branch = if image == ELF_V1 { 0x4181_0044 } else { 0x4181_003c };
        assert_eq!(query(LOAD_BYTE, &[LOAD_BYTE], Some(Bypass::Replace(8, branch))), 6);
        for change in [
            Bypass::Branch(0x4800_0000), // case jumps past the first load
            Bypass::Replace(4, 0x2809_0004), // five claimed entries, six present
            Bypass::Replace(8, 0x4181_0030), // default inside the table
            Bypass::Replace(8, 0x4181_7ffc), // default outside the code section
            Bypass::Replace(44, 0), // first delta targets the table
            Bypass::Replace(64, 3), // bad last delta
        ] {
            assert_eq!(query(LOAD_BYTE, &[LOAD_BYTE], Some(change)), 0, "{image}");
        }
    }
    assert_eq!(selector_query(ELF_V1, &[LOAD_BYTE], &[LOAD_BYTE], Some(Bypass::Interior), STABLE)["count"], 0);
    assert_eq!(selector_query(ELF_V2, &[LOAD_BYTE], &[LOAD_BYTE],
        Some(Bypass::LocalEntry(4, None)), STABLE)["count"], 0);
}

#[test]
fn toc_switch_uses_a_single_load_to_bound_a_wide_scale() {
    for (image, first) in [(ELF_V1, 0x38c), (ELF_V2, 0x37c)] {
        let targets: Vec<u64> = (0..6).map(|i| first + i * 16).collect();
        for load in [LOAD_WORD, LOAD_BYTE] {
            assert_eq!(selector_cases(image, &[load], &[], None), targets, "{image}");
            let default = 0x3860_ffff; // li r3,-1
            assert_eq!(selector_cases(image, &[load, default], &[], None), targets, "{image}");
        }
    }
}

#[test]
fn toc_switch_local_entry_must_execute_the_load() {
    let before = [LOAD_BYTE, 0x3860_ffff]; // lbz and li after the global entry pair
    let cases = |bits, size| selector_cases(ELF_V2, &before, &[], Some(Bypass::LocalEntry(bits, size)));
    assert_eq!(cases(3, None).len(), 6); // +8, at the load
    assert!(cases(4, None).is_empty()); // +16, at the comparison
    assert!(cases(4, Some(16)).is_empty()); // A short symbol cannot prove the load ran.
    assert!(cases(5, None).is_empty()); // +32, at the shift
}

#[test]
fn toc_switch_needs_the_same_loaded_value_on_every_path() {
    for image in [ELF_V1, ELF_V2] {
        let reject = |before: &[u32], after: &[u32]| {
            assert!(selector_cases(image, before, after, None).is_empty(), "{image} {before:x?} {after:x?}");
        };
        reject(&[0x8143_0000], &[]); // lwz r10,0(r3)
        reject(&[0xa923_0000], &[]); // lha r9,0(r3) sign extends
        reject(&[LOAD_WORD, 0x3920_ffff], &[]); // li r9,-1 clobbers the selector
        reject(&[LOAD_WORD, 0x3863_ffff], &[]); // addi is not li
        reject(&[LOAD_WORD, 0x3840_ffff], &[]); // li r2,-1 replaces the TOC
        reject(&[LOAD_WORD], &[0x7c89_2378]); // mr r9,r4 after the guard
        reject(&[LOAD_WORD], &[LOAD_WORD]);
        reject(&[LOAD_BYTE], &[LOAD_BYTE]);
        reject(&[LOAD_BYTE], &[0x9883_0000, LOAD_BYTE]); // stb r4,0(r3) then reload
        for branch in [0x4800_0000, 0x4800_0001] { // b or bl to the compare
            assert!(selector_cases(image, &[LOAD_WORD], &[], Some(Bypass::Branch(branch))).is_empty(), "{image} {branch:x}");
        }
    }
}

#[test]
fn toc_switch_uses_the_relocation_addend_and_signed_deltas() {
    let doc = patched_switch(ELF_V1, |b| {
        // A working register is safe here. The rotate discards its high half.
        word(b, 0x340, 0x280b_0002); // cmplwi r11,2
        word(b, 0x34c, 0x796b_1788); // rldic r11,r11,2,30
        word(b, 0x350, 0x7d2a_5aaa); // lwax r9,r10,r11
        // Leave the TOC word empty. Move the table into padding after the cases.
        word(b, 0xf0c, 0);
        word(b, 0x2ac, 0x3e8); // R_PPC64_RELATIVE addend
        for (i, target) in [0x3a0u32, 0x3b0, 0x3c0].into_iter().enumerate() {
            word(b, 0x3e8 + i * 4, target.wrapping_sub(0x3e8));
        }
    }, &["--from", "0x35c", "--kind", "jump"]);
    let targets: Vec<_> = doc["xrefs"].as_array().unwrap().iter().map(|r| r["to_address"].as_u64().unwrap()).collect();
    assert_eq!(targets, [0x3a0, 0x3b0, 0x3c0]);
}

#[test]
fn toc_switch_needs_a_stable_base_and_a_bounded_selector() {
    let reject = |change: fn(&mut [u8])| {
        let doc = patched_switch(ELF_V1, |b| change(b), &["--from", "0x35c", "--kind", "jump"]);
        assert_eq!(doc["count"], 0, "{doc}");
    };
    reject(|b| word(b, 0x344, 0x4185_009c)); // bgt cr1, but cmplwi sets cr0
    reject(|b| word(b, 0x364, 3)); // misaligned target inside the table
    reject(|b| word(b, 0x364, 0x8000_0000)); // not code
    reject(|b| word(b, 0x294, 0x9f40)); // .opd states a different TOC base
    reject(|b| word(b, 0x2a4, 20)); // GLOB_DAT instead of RELATIVE
    reject(|b| {
        // r11 is not a zero-extended argument. cmplwi leaves its high bits unchecked.
        word(b, 0x340, 0x280b_0005);
        word(b, 0x34c, 0x796b_1764); // sldi r11,r11,2
        word(b, 0x350, 0x7d2a_5aaa); // lwax r9,r10,r11
    });
}

const CALLED: &str = "toc_switch_ppc64_called.so";

#[test]
fn toc_switch_recognizes_a_called_unnamed_descriptor() {
    let args = ["--from", "0x38c", "--kind", "jump"];
    let targets: Vec<_> = rows(CALLED, &args).iter().map(|r| r["to_address"].as_u64().unwrap()).collect();
    assert_eq!(targets, [0x3b0, 0x3c0, 0x3d0, 0x3e0, 0x3f0, 0x400]);
    let off = [&args[..], &["--option", "switchextent", "off"]].concat();
    assert!(rows(CALLED, &off).is_empty());
    assert_eq!(rows(CALLED, &["--to", "first"]).len(), 1);
    assert!(rows(CALLED, &["--to", "first", "--option", "switchextent", "off"]).is_empty());
}

#[test]
fn toc_switch_needs_both_the_call_and_the_descriptor_at_the_guard() {
    let focus = patched_switch(CALLED, |b| {
        word(b, 0x43c, 0x6000_0000); // no call from run
        word(b, 0x3dc, 0x4bff_ff95); // a case cannot justify its own recovery
    }, &["--from", "0x370", "--kind", "read"]);
    assert_eq!(focus["count"], 1); // table pointer only
    let reject = |at, insn| {
        let doc = patched_switch(CALLED, |b| word(b, at, insn), &["--from", "0x38c", "--kind", "jump"]);
        assert_eq!(doc["count"], 0, "{at:#x}");
    };
    reject(0x43c, 0x4bff_ff34); // b instead of bl
    reject(0x43c, 0x4800_0373); // bla 0x370 does not move with the image
    reject(0x27c, 0x430); // relocated entry disagrees with the file word
    reject(0x274, 0); // entry lacks a rebase
    reject(0x28c, 0); // TOC lacks a rebase
    reject(0x37c, 0x7883_1764); // sldi r3,r4,2 changes selector
    // Only the cases reveal these other ways into the run.
    reject(0x3dc, 0x4bff_ff94); // b 0x370
    reject(0x3dc, 0x4bff_ffa1); // bl 0x37c, past the guard
}

#[test]
fn toc_switch_needs_descriptor_rebases_in_the_loaded_table() {
    let doc = patched_switch(CALLED, |b| {
        // Leave .rela.dyn intact but tell the loader to start after
        // the entry and TOC relocations of the unnamed function.
        word(b, 0xe4c, 0x298); // DT_RELA
        word(b, 0xe5c, 9 * 24); // DT_RELASZ
        word(b, 0xe7c, 3); // DT_RELACOUNT
    }, &["--from", "0x38c", "--kind", "jump"]);
    assert_eq!(doc["count"], 0);
}

#[test]
fn toc_switch_uses_only_live_descriptor_writes_in_an_executable() {
    let cases = |change: fn(&mut [u8])| patched_switch(CALLED, |b| {
        b[17] = object::elf::ET_EXEC as u8;
        change(b);
    }, &["--from", "0x38c", "--kind", "jump"])["count"].as_u64().unwrap();
    assert_eq!(cases(|b| word(b, 0xed4, 0)), 6); // active rebase supplies the entry
    assert_eq!(cases(|b| {
        // The stored words suffice at a fixed address.
        word(b, 0x274, 0);
        word(b, 0x28c, 0);
        word(b, 0xe7c, 0); // no RELACOUNT prefix
    }), 6);
    assert_eq!(cases(|b| {
        // A section record names the guard, but the loader skips
        // both words and leaves a null entry.
        word(b, 0xed4, 0);
        word(b, 0xe4c, 0x298);
        word(b, 0xe5c, 9 * 24);
        word(b, 0xe7c, 3);
    }), 0);
}

#[test]
fn toc_switch_checks_the_loaded_relocation_bytes() {
    let doc = patched_switch(CALLED, |b| {
        // Give the section reader the original records in padding.
        // The mapped array writes the entry a second time.
        b.copy_within(0x268..0x370, 0x500);
        word(b, 0xfc8 + 4 * 64 + 28, 0x500);
        word(b, 0x2e4, 0x1ed0);
    }, &["--from", "0x38c", "--kind", "jump"]);
    assert_eq!(doc["count"], 0);
}

/// Split the loader's RELA array at a record boundary, as with
/// -z nocombreloc. Reuse the empty .eh_frame section header.
fn split_called_rela(b: &mut [u8], records: u32) {
    let first = 0xfc8 + 4 * 64;
    let next = 0xfc8 + 6 * 64;
    b.copy_within(first..first + 64, next);
    let bytes = 24 * records;
    word(b, first + 36, bytes);
    word(b, next + 20, 0x268 + bytes);
    word(b, next + 28, 0x268 + bytes);
    word(b, next + 36, 11 * 24 - bytes);
}

#[test]
fn toc_switch_checks_both_sections_of_a_split_relocation_array() {
    let cases = |loaded: u32| patched_switch(CALLED, |b| {
        split_called_rela(b, 4);
        word(b, 0xf0c, 0); // only the fifth relocation supplies the table
        word(b, 0xe5c, loaded * 24);
        word(b, 0xe7c, loaded.min(5));
    }, &["--from", "0x38c", "--kind", "jump"])["count"].as_u64().unwrap();
    assert_eq!(cases(11), 6);
    assert_eq!(cases(4), 0);
}

#[test]
fn toc_switch_cannot_hide_a_bypass_with_an_inactive_record() {
    let doc = patched_switch(CALLED, |b| {
        b[17] = object::elf::ET_EXEC as u8;
        split_called_rela(b, 2);
        word(b, 0xe5c, 2 * 24);
        word(b, 0xe7c, 2);
        // Name run directly. The unused third relocation would
        // hide the second descriptor pointing past the guard.
        let sym = 0x148 + 9 * 24;
        b[sym + 7] = 5;
        word(b, sym + 12, 0x430);
        word(b, 0xeec, 0x378);
    }, &["--from", "0x38c", "--kind", "jump"]);
    assert_eq!(doc["count"], 0);
}

#[test]
fn toc_switch_cannot_exclude_a_symbolic_descriptor_bypass() {
    let doc = patched_switch(CALLED, |b| {
        // Name run in .text and use its old descriptor for a symbolic
        // code word. run - 0xb8 enters the switch after the comparison.
        let sym = 0x148 + 9 * 24;
        b[sym + 7] = 5;
        word(b, sym + 12, 0x430);
        word(b, 0xe7c, 2);
        word(b, 0x2a0, 9);
        word(b, 0x2a4, object::elf::R_PPC64_ADDR64);
        word(b, 0x2a8, u32::MAX);
        word(b, 0x2ac, 0u32.wrapping_sub(0xb8));
    }, &["--from", "0x38c", "--kind", "jump"]);
    assert_eq!(doc["count"], 0);
}

#[test]
fn toc_switch_requires_the_loaded_inline_table() {
    let doc = patched_switch(CALLED, |b| {
        // The section has the original cases, but the first signed
        // offset in the segment loaded at runtime is not aligned.
        b.copy_within(0x370..0x464, 0x500);
        word(b, 0xfc8 + 5 * 64 + 28, 0x500);
        word(b, 0x390, 3);
    }, &["--from", "0x38c", "--kind", "jump"]);
    assert_eq!(doc["count"], 0);
}

#[test]
fn toc_switch_rejects_a_fall_through_into_a_called_guard() {
    for first in [0x7863_07c6, 0x4800_0005, 0x6000_0000] { // sldi r3,r3,32; bl .+4; nop
        let doc = patched_switch(CALLED, |b| {
            b.copy_within(0x370..0x418, 0x374);
            word(b, 0x2dc, 0x394); // table relocation
            word(b, 0x370, first);
            if first != 0x7863_07c6 {
                word(b, 0x27c, 0x374); // descriptor names the guard
            }
            if first == 0x6000_0000 {
                word(b, 0x43c, 0x4bff_ff39); // run calls the guard
                word(b, 0x3e0, 0x4bff_ff90); // a case branches to the nop
            }
        }, &["--from", "0x390", "--kind", "jump"]);
        assert_eq!(doc["count"], 0, "{first:#x}");
    }
}

#[test]
fn toc_switch_checks_all_unnamed_descriptors() {
    let cases = |entry, missing| patched_switch(CALLED, |b| {
        // Name run directly in .text. Its descriptor is now unnamed.
        let sym = 0x148 + 9 * 24;
        b[sym + 7] = 5;
        word(b, sym + 12, 0x430);
        word(b, 0xeec, entry);
        word(b, 0x2ac, entry);
        if let Some(at) = missing { word(b, at, 0); }
    }, &["--from", "0x38c", "--kind", "jump"])["count"].as_u64().unwrap();
    assert_eq!(cases(0x378, None), 0); // uncalled entry after the guard
    assert_eq!(cases(0x370, None), 6); // agreeing aliases
    assert_eq!(cases(0x370, Some(0x274)), 0); // first alias lacks a rebase
    assert_eq!(cases(0x370, Some(0x2a4)), 0); // second alias lacks a rebase
}

#[test]
fn toc_switch_can_learn_of_a_call_after_walking_the_callee() {
    let doc = patched_switch(CALLED, |b| {
        word(b, 0x43c, 0x6000_0000); // only the focus reaches the guard at first
        word(b, 0x410, 0x4800_0011); // default calls a helper at 0x420
        word(b, 0x420, 0x4bff_ff51); // helper calls the callee
        word(b, 0x424, 0x4e80_0020);
    }, &["--from", "0x370", "--kind", "read"]);
    assert_eq!(doc["count"], 7); // table pointer and all six imports
}

#[test]
fn toc_switch_forgets_a_call_when_its_case_is_rejected() {
    let reads = |cross| patched_switch(CALLED, |b| {
        // Extend the executable segment and .text for a second switch.
        b.copy_within(0x370..0x418, 0x470);
        word(b, 0x40 + 36, 0x518);
        word(b, 0x40 + 44, 0x518);
        word(b, 0xfc8 + 5 * 64 + 36, 0x1a8);
        word(b, 0x470, 0x2823_0005); // cmpldi needs no argument inference
        word(b, 0x478, 0xe942_8010); // use first's slot for the second table
        word(b, 0x2e8, 0);
        word(b, 0x2ec, object::elf::R_PPC64_RELATIVE);
        word(b, 0x2f4, 0x490);
        word(b, 0x43c, 0x6000_0000); // no call from run
        word(b, 0x410, 0x4800_0061); // default calls second switch
        word(b, 0x4dc, 0x4bff_fe95); // second switch calls first
        word(b, 0x3dc, 0x4bff_ff95); // first switch calls itself
        if cross {
            word(b, 0x3cc, 0x4800_00b0); // bypass second guard, invalidating its cases
        }
    }, &["--from", "0x370", "--kind", "read"])["count"].as_u64().unwrap();
    assert_eq!(reads(false), 7);
    assert_eq!(reads(true), 1); // the recursive call cannot justify recovery
}

#[test]
fn toc_switch_needs_an_independent_entry_for_an_argument() {
    // The ELFv1 descriptor points elsewhere. Asking for the compare
    // explicitly does not make its selector an incoming argument.
    let doc = patched_switch(ELF_V1, |b| {
        word(b, 0x27c, 0x3e0); // descriptor entry relocation addend
        word(b, 0xeec, 0x3e0); // descriptor file bytes
    }, &["--from", "0x340", "--kind", "read"]);
    assert_eq!(doc["count"], 1); // just the table pointer
}

#[test]
fn toc_switch_needs_a_fresh_argument_at_the_entry() {
    let doc = patched_switch(ELF_V1, |b| {
        // Move choose forward one word. A case now branches to an
        // instruction that changes r3 and falls into the comparison.
        b.copy_within(0x340..0x3e8, 0x344);
        word(b, 0x27c, 0x344);
        word(b, 0xeec, 0x344);
        word(b, 0x2ac, 0x364);
        word(b, 0x340, 0x7863_07c6); // sldi r3,r3,32
        word(b, 0x3b0, 0x4bff_ff90); // b 0x340
    }, &["--from", "0x360", "--kind", "jump"]);
    assert_eq!(doc["count"], 0);
}

#[test]
fn toc_switch_checks_the_entry_setup_even_with_a_full_width_compare() {
    let doc = patched_switch(ELF_V2, |b| {
        word(b, 0x338, 0x2823_0005); // cmpldi r3,5
        word(b, 0x2a0, 0x330); // relocation writes the entry pair
    }, &["--from", "0x354", "--kind", "jump"]);
    assert_eq!(doc["count"], 0);
}

#[test]
fn toc_switch_requires_an_immutable_table() {
    for (at, value) in [
        (0x44, 7), // The text PT_LOAD is writable despite the section flags.
        (0x2a0, 0x35a), // An unaligned relocation overlaps two deltas.
        (0x2a0, 0x340), // The loader writes the ld instruction.
        (0x290, 0), // R_PPC64_NONE, leaving an unrebased pointer.
        (0xe78, 0x290), // DT_RELA extends beyond the readable relocations.
    ] {
        let doc = patched_switch(ELF_V2, |b| word(b, at, value), &["--from", "0x354", "--kind", "jump"]);
        assert_eq!(doc["count"], 0, "edit at {at:#x}");
    }
}

#[test]
fn toc_switch_declines_a_symbol_sized_copy() {
    let doc = patched_switch(ELF_V2, |b| {
        word(b, 0x2a0, 0x310); // Copy starts well before the code and table.
        word(b, 0x2a8, object::elf::R_PPC64_COPY);
        word(b, 0x238, 0x68); // st_size of the copied symbol
    }, &["--from", "0x354", "--kind", "jump"]);
    assert_eq!(doc["count"], 0);
}

#[test]
fn toc_switch_needs_relro_protection_on_every_possible_page_size() {
    let doc = patched_switch(ELF_V2, |b| {
        // Put the second load at a file offset congruent to its VMA
        // even on 64 KiB pages. RELRO ends at 0x2000.
        b.resize(0x2000, 0);
        b.copy_within(0xe10..0xf40, 0x1e10);
        word(b, 0x80, 0x1e10);
    }, &["--from", "0x354", "--kind", "jump"]);
    assert_eq!(doc["count"], 0);
}

#[test]
fn toc_switch_accepts_a_local_entry_call_but_not_a_jump_back_to_an_argument() {
    let args = ["--from", "0x354", "--kind", "jump"];
    // A case calls the local entry, discovered after the switch.
    let called = patched_switch(ELF_V2, |b| word(b, 0x39c, 0x4bff_ff9d), &args);
    assert_eq!(called["count"], 6);
    for branch in [0x4bff_ff9c, 0x4bff_ff94] { // branch to local or global entry
        let jumped = patched_switch(ELF_V2, |b| word(b, 0x39c, branch), &args);
        assert_eq!(jumped["count"], 0);
    }
}

#[test]
fn toc_switch_rejects_an_invalid_first_word_even_at_the_minimum_ceiling() {
    let doc = patched_switch(ELF_V1, |b| word(b, 0x360, 3),
        &["--from", "choose", "--option", "jumptablemax", "1"]);
    assert_eq!(doc["coverage"]["unread_tables_count"], 1);
}

#[test]
fn toc_switch_needs_switchextent_only_for_an_inferred_argument_width() {
    let args = ["--from", "0x35c", "--kind", "jump", "--option", "switchextent", "off"];
    assert!(rows(ELF_V1, &args).is_empty());
    // cmpldi checks the entire selector. No inference is needed.
    let doc = patched_switch(ELF_V1, |b| word(b, 0x340, 0x2823_0005), &args);
    assert_eq!(doc["count"], 6);
}

#[test]
fn toc_switch_rejects_a_writable_slot() {
    let doc = patched_switch(ELF_V1, |b| {
        // Turn the last program header (GNU_RELRO) into PT_NULL.
        assert_eq!(&b[0xe8..0xec], &object::elf::PT_GNU_RELRO.to_be_bytes());
        word(b, 0xe8, 0);
    }, &["--from", "0x35c", "--kind", "jump"]);
    assert_eq!(doc["count"], 0);
}

#[test]
fn toc_switch_does_not_give_cases_a_replaced_toc_pointer() {
    let doc = patched_switch(ELF_V1, |b| {
        word(b, 0x348, 0xe842_8008); // ld r2,-32760(r2)
        word(b, 0x350, 0x7d22_1aaa); // lwax r9,r2,r3
        word(b, 0x354, 0x7d29_1214); // add r9,r9,r2
    }, &["--to", "first"]);
    assert_eq!(doc["count"], 0);
}

#[test]
fn toc_switch_rejects_a_join_from_a_longer_default_path() {
    let doc = patched_switch(ELF_V1, |b| {
        // The default reaches the scale after the other path reaches bctr.
        word(b, 0x344, 0x4181_003c); // bgt 0x380
        word(b, 0x38c, 0x6000_0000); // nop
        word(b, 0x39c, 0x4bff_ffb0); // b 0x34c
    }, &["--from", "0x35c", "--kind", "jump"]);
    assert_eq!(doc["count"], 0);
    assert_eq!(doc["coverage"]["unread_tables_count"], 1);
}

#[test]
fn toc_switch_loses_its_proof_when_a_case_bypasses_the_guard() {
    for branch in [0x4bff_ffa4, 0x4bff_ff94] { // b 0x350 (lwax) or 0x340 (entry)
        let doc = patched_switch(ELF_V1, |b| word(b, 0x3ac, branch), &["--from", "choose"]);
        assert_eq!(doc["coverage"]["unread_tables_count"], 1);
        assert_eq!(doc["count"], 1); // Only the TOC word. No speculative case reads.
    }
}

#[test]
fn toc_switch_respects_the_table_ceiling() {
    for (limit, jumps) in [("1", 0), ("2", 2)] {
        let doc = report(ELF_V1,
            &["--from", "0x35c", "--kind", "jump", "--option", "jumptablemax", limit]);
        assert_eq!(doc["count"], jumps);
        assert_eq!(doc["coverage"]["unread_tables_count"], 0);
    }
}

#[test]
fn toc_switch_votes_for_calls_to_known_function_entries() {
    // Give three of the six destinations function symbols in .symtab.
    let vote = |back_edge| patched_switch(ELF_V2, |b| {
        if back_edge { word(b, 0x35c, 0xffff_ffd8); } // one target is the global entry
        let file = object::File::parse(b.as_slice()).unwrap();
        let (start, _) = file.section_by_name(".symtab").unwrap().file_range().unwrap();
        let text = file.section_by_name(".text").unwrap().index().0;
        for (i, entry) in [0x390, 0x3a0, 0x3b0].into_iter().enumerate() {
            let at = start as usize + (14 + i) * 24;
            b[at + 4] = 0x12; // STB_GLOBAL, STT_FUNC
            b[at + 6..at + 8].copy_from_slice(&(text as u16).to_le_bytes());
            word(b, at + 8, entry);
            word(b, at + 16, 16);
        }
    }, &["--from", "0x354", "--kind", "call", "--option", "calltable", "on"]);
    assert_eq!(vote(false)["count"], 6);
    assert_eq!(vote(true)["count"], 0);
}

/// A linked, fixed executable with its TOC at 0x23000. Both possible
/// low halves land in .rodata. The original entry reads value.
fn fixed_entry(change: impl FnOnce(&mut [u8]), args: &[&str]) -> Value {
    patched_switch("toc_offset_ppc64le", |b| change(b), args)
}

fn local_entry(b: &mut [u8], other: u8) {
    b[0x32a0 + 20 * 24 + 5] = other; // read_far's st_other in .symtab
}

#[test]
fn a_global_entry_low_half_is_no_address() {
    let from = &["--from", "read_far"];
    for (first, lo) in [
        (0x3c40_0002, 0x3000), // lis r2,2
        (0x3c4c_0002, 0x2d80), // addis r2,r12,2
    ] {
        let doc = fixed_entry(|b| {
            word(b, 0x280, first);
            word(b, 0x284, 0x3842_0000 | lo);
            word(b, 0x28c, 0x3880_0000 | lo); // li r4,lo
        }, from);
        assert_eq!(doc["count"], 2, "{doc}");
        let rows = doc["xrefs"].as_array().unwrap();
        assert!(rows.iter().any(|r| r["from_address"] == 0x28c && r["kind"] == "data" && r["to_address"] == lo));
        assert!(rows.iter().any(|r| r["kind"] == "read" && r["to_address"] == 0x22000));
    }
    let to = &["--to", "0x3000", "--kind", "data"];
    for (first, last, count) in [
        (0x3c40_0002, 0x4e80_0020, 0), // complete pair
        (0x3c40_0001, 0x4e80_0020, 1), // wrong high half
        (0x6000_0000, 0x4e80_0020, 1), // no high half
        (0x3c40_0002, 0x4bff_fff8, 1), // branch into the pair
    ] {
        let doc = fixed_entry(|b| {
            word(b, 0x280, first);
            word(b, 0x28c, last);
        }, to);
        assert_eq!(doc["count"], count, "{doc}");
    }
}

#[test]
fn an_unproven_entry_keeps_the_scalar_reference() {
    let from = &["--from", "read_far", "--kind", "data"];
    let interior = fixed_entry(|b| {
        // The arithmetic would give the TOC if r12 held 0x284. It
        // actually cancels the high half and r2 holds 0x2d7c.
        word(b, 0x280, 0x3d80_fffe); // lis r12,-2
        word(b, 0x284, 0x3c4c_0002); // addis r2,r12,2
        word(b, 0x288, 0x3842_2d7c); // addi r2,r2,0x2d7c
    }, from);
    let writable = fixed_entry(|b| word(b, 64 + 2 * 56 + 4, 7), from); // PF_R | PF_W | PF_X
    let alternate = fixed_entry(|b| local_entry(b, 2 << 5), from); // local entry at the addi
    // e_entry bypasses the lis, so the addi is owned by a different function.
    let process = fixed_entry(|b| word(b, 24, 0x284), &["--to", "0x3000", "--kind", "data"]);
    let unflagged = fixed_entry(|b| {
        // Only read_far is walked. The skipped write_far can bypass the lis.
        word(b, 24, 0x2d00);
        word(b, 0x3590 + 64 + 8, 2); // .text: SHF_ALLOC
        word(b, 0x3590 + 2 * 64 + 8, 6); // .rodata: add SHF_EXECINSTR
        word(b, 0xd00, 0x4e80_0020);
        word(b, 0x2a0, 0x3840_0000); // li r2,0
        word(b, 0x2a4, 0x4bff_ffe0); // b 0x284
    }, from);
    assert_eq!(interior["xrefs"][0]["from_address"], 0x288, "{interior}");
    for doc in [writable, alternate, process, unflagged] {
        assert_eq!(doc["xrefs"][0]["from_address"], 0x284, "{doc}");
    }
}

#[test]
fn the_relative_form_needs_an_incoming_entry_address() {
    let local = fixed_entry(|b| {
        local_entry(b, 0); // read_far has no distinct local entry
        word(b, 0x280, 0x3c4c_0002);
        word(b, 0x284, 0x3842_2d80);
        word(b, 0x2a0, 0x3d80_fffe); // lis r12,-2
        word(b, 0x2a4, 0x4bff_ffdd); // bl read_far
    }, &["--from", "read_far", "--kind", "data"]);
    let back = fixed_entry(|b| {
        word(b, 0x280, 0x3c4c_0002); // addis r2,r12,2
        word(b, 0x284, 0x3842_2d80);
        word(b, 0x288, 0x3d80_fffe); // lis r12,-2
        word(b, 0x28c, 0x4bff_fff4); // b read_far
    }, &["--from", "read_far", "--kind", "data"]);
    let fall = fixed_entry(|b| {
        for at in (0x280..0x29c).step_by(4) { word(b, at, 0x6000_0000); }
        word(b, 0x29c, 0x3d80_fffe); // lis r12,-2, then fall into write_far
        word(b, 0x2a0, 0x3c4c_0002);
        word(b, 0x2a4, 0x3842_2d60);
        word(b, 0x2a8, 0x4e80_0020);
    }, &["--from", "write_far", "--kind", "data"]);
    let focus = fixed_entry(|b| {
        word(b, 0x280, 0x4e80_0020); // only the query starts a walk at 0x290
        word(b, 0x290, 0x3c4c_0002);
        word(b, 0x294, 0x3842_2d70);
        word(b, 0x298, 0x4e80_0020);
    }, &["--from", "0x290", "--kind", "data"]);
    for (doc, at) in [(local, 0x284), (back, 0x284), (fall, 0x2a4), (focus, 0x294)] {
        assert_eq!(doc["xrefs"][0]["from_address"], at, "{doc}");
    }
}

#[test]
fn an_absolute_entry_overwrites_an_unknown_r2() {
    let doc = fixed_entry(|b| {
        local_entry(b, 0);
        word(b, 0x280, 0x7c62_1b78); // mr r2,r3
        word(b, 0x284, 0x3c40_0002); // lis r2,2
        word(b, 0x288, 0x3842_3000);
    }, &["--from", "read_far", "--kind", "data"]);
    assert_eq!(doc["count"], 0, "{doc}");
}

/// The other function clears r2, then executes a prefixed instruction
/// the default decoder cannot lift. Its branch bypasses the lis.
#[test]
fn an_unwalked_branch_can_enter_the_low_half() {
    let doc = fixed_entry(|b| {
        word(b, 0x2a0, 0x3840_0000); // li r2,0
        word(b, 0x2a4, 0x0410_0000); // pld r3,0(0),1
        word(b, 0x2a8, 0xe460_0000);
        word(b, 0x2ac, 0x4bff_ffd8); // b 0x284
    }, &["--to", "0x3000", "--kind", "data"]);
    assert_eq!(doc["count"], 1, "{doc}");
}

/// Leave just the pair and a return. No TOC read can trigger the
/// reachability pass. A dynamic write to either instruction invalidates
/// the pair even when the file bytes compute the right value.
#[test]
fn an_entry_offset_needs_stable_code_but_no_later_load() {
    for (relocation, count) in [(0x22008, 0), (0x280, 1), (0x284, 1)] {
        let doc = fixed_entry(|b| {
            word(b, 0x3288, relocation); // R_PPC64_ADDR64
            word(b, 0x288, 0x4e80_0020); // blr
        }, &["--from", "read_far", "--kind", "data"]);
        assert_eq!(doc["count"], count, "{doc}");
    }
}

/// The last is a position-dependent executable, whose global entries the
/// linker rewrote to `lis r2,hi; addi r2,r2,lo`.
#[test]
fn an_imports_toc_word_is_read_by_every_load_of_it_and_found_by_name() {
    for image in
        ["gotslot_ppc64_gcc.so", "gotslot_ppc64le_gcc.so", "gotslot_ppc64le_clang.so", "gotslot_ppc64le_gcc_nopie"]
    {
        let readers: Vec<(String, String)> = rows(image, &["--to", "shared_count"])
            .iter()
            .map(|r| (r["from_function"]["name"].as_str().unwrap().to_owned(), r["kind"].as_str().unwrap().to_owned()))
            .collect();
        let read = |f: &str| (f.to_owned(), "read".to_owned());
        assert_eq!(readers, [read("read_shared"), read("write_shared"), read("twice")], "{image}");
        assert_eq!(accesses(image, "read_shared"), one(slot(image, "shared_count"), "read"), "{image}");
    }
    for image in ["gotslot_ppc64_gcc.so", "gotslot_ppc64le_gcc.so", "gotslot_ppc64le_clang.so"] {
        assert_eq!(accesses(image, "through_handler"), one(slot(image, "handler"), "read"), "{image}");
    }
}

#[test]
fn a_high_half_reaches_the_access_that_completes_it() {
    for image in ["toc_access_ppc64_gcc.so", "toc_access_ppc64le_gcc.so"] {
        let far = symbol(image, "far_bytes") + 0x1fff0;
        let near = symbol(image, "near_count");
        assert_eq!(accesses(image, "read_far"), one(far, "read"), "{image}");
        assert_eq!(accesses(image, "write_far"), one(far, "write"), "{image}");
        assert_eq!(accesses(image, "far_address"), one(far, "data"), "{image}");
        assert_eq!(accesses(image, "read_near"), one(near, "read"), "{image}");
        // After a call through a pointer, which under ELFv1 runs with the
        // callee's TOC pointer in r2 until the reload.
        assert_eq!(accesses(image, "through"), one(near, "read"), "{image}");
    }
}

/// Clang takes the address of `far_bytes` and indexes it, and LLD maps
/// `.rodata` in the image's first page, below the floor an immediate must
/// clear to be read as an address.
#[test]
fn clang_and_lld_forms_are_read_too() {
    let image = "toc_access_ppc64le_clang.so";
    let far = symbol(image, "far_bytes");
    let near = symbol(image, "near_count");
    let primes = symbol(image, "primes");
    assert!(primes < 0x1000, "{primes:#x}");
    assert_eq!(accesses(image, "prime"), one(primes, "data"));
    for function in ["read_far", "write_far", "far_address"] {
        assert_eq!(accesses(image, function), one(far, "data"), "{function}");
    }
    assert_eq!(accesses(image, "read_near"), one(near, "read"));
    assert_eq!(accesses(image, "through"), one(near, "read"));
}

/// The TOC base is 0x10000 past the function, so its entry pair ends in
/// `addi r2,r2,0`.
#[test]
fn an_entry_pair_with_a_zero_low_half_is_one() {
    let image = "toc_entry_ppc64le.so";
    assert_eq!(accesses(image, "round"), one(symbol(image, "word"), "read"));
}

#[test]
fn the_toc_pointer_is_believed_only_where_it_holds() {
    let image = "toc_rules_ppc64le.so";
    let slots = symbol(image, "slots");
    let far = symbol(image, "far");
    let toc = {
        let bytes = std::fs::read(common::fixture(image)).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        file.section_by_name(".got").unwrap().address() + 0x8000
    };
    assert_eq!(accesses(image, "plain"), one(slots, "read"));
    assert_eq!(accesses(image, "reloaded"), one(slots + 40, "read"));
    assert_eq!(accesses(image, "self_copy"), one(slots + 80, "read"));
    assert_eq!(accesses(image, "barrier"), one(slots + 128, "read"));
    assert_eq!(accesses(image, "kept"), [(far, "read".to_owned()), (far + 4, "read".to_owned())]);
    assert_eq!(accesses(image, "past_branch"), one(far + 40, "read"));
    assert_eq!(accesses(image, "past_return"), [(far + 8, "read".to_owned()), (far + 12, "write".to_owned())]);
    assert_eq!(accesses(image, "zero_high"), one(slots + 88, "read"));
    assert_eq!(accesses(image, "copied"), one(slots + 96, "read"));
    assert_eq!(accesses(image, "zero_low"), one(toc + 0x20000, "data"));
    assert_eq!(accesses(image, "far_add"), one(toc + 0x20000, "data"));
    assert_eq!(accesses(image, "two_high"), one(toc + 0x20008, "read"));
    assert_eq!(accesses(image, "updated"), one(far + 48, "read"));
    for refused in [
        "wrong_entry",
        "scratch",
        "left_foreign",
        "unreloaded",
        "wrong_slot",
        "entered_foreign",
        "clobbered",
        "joined",
        "looped",
        "across_call",
        "copied_half",
        "trapped",
        "hot",
        "cold_half",
        "cold_next",
        "jumps_foreign",
        "hot_li",
        "cold_li",
        "saved_foreign",
        "hot_saved",
        "cold_saved",
        "falls_out",
        "fallen",
        "after_foreign",
    ] {
        assert_eq!(accesses(image, refused), [], "{refused}");
    }
    // The load after `trapped` has no symbol: nothing refers to its word.
    assert_eq!(rows(image, &["--to", &format!("{:#x}", far + 52)]).len(), 0);
}

/// A use of r2 the rule does not model refuses the function, and the ones it
/// jumps into, and nothing else.
#[test]
fn a_function_that_misuses_the_toc_pointer_files_nothing() {
    let image = "toc_scratch_ppc64le.so";
    let slots = symbol(image, "slots");
    assert_eq!(accesses(image, "away_and_back"), one(slots, "read"));
    assert_eq!(accesses(image, "after_padding"), one(slots + 80, "read"));
    // A call through a register with no reload stops the run's rows, no more.
    assert_eq!(accesses(image, "called_unreloaded"), one(slots + 88, "read"));
    assert_eq!(accesses(image, "runs_into_entry"), one(slots + 96, "read"));
    assert_eq!(rows(image, &["--to", &format!("{:#x}", slots + 104)]).len(), 1);
    assert_eq!(accesses(image, "tail_through"), one(slots + 112, "read"));
    for refused in [
        "stores_then_jumps",
        "lands_reloading",
        "mid_pair",
        "jumps_mid_pair",
        "loops_mid_pair",
        "slot_other",
        "slot_part",
        "moved_stack",
        "conditional_jump",
        "through_frame_copy",
        "indexed_store",
        "moved_frame",
        "hot_stop",
        "cold_stop",
    ] {
        assert_eq!(accesses(image, refused), [], "{refused}");
    }
}

/// `isel` is decoded only under a language that has it.
#[test]
fn a_conditional_select_of_the_toc_pointer_is_no_copy() {
    let image = "toc_isel_ppc64le.so";
    let slots = symbol(image, "slots");
    let read: Vec<(u64, String)> = rows(image, &["--from", "selected", "--kind", "read,write,data", "--target", "PowerPC:LE:64:A2ALT"])
        .iter()
        .map(|r| (r["to_address"].as_u64().unwrap(), r["kind"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(read, one(slots + 8, "read"));
}

/// Pc-relative code keeps any value in r2, here set by a prefixed load the walk
/// does not decode. A function whose own entry pair forms the TOC base is still
/// read.
#[test]
fn pc_relative_code_has_no_toc_pointer() {
    let image = "toc_pcrel_ppc64le.so";
    assert_eq!(accesses(image, "hot.cold"), []);
    assert_eq!(accesses(image, "read_near"), one(symbol(image, "near_count"), "read"));
}

/// Without one pc-relative instruction, code for that mode still allocates r2,
/// and only the TOC code of the image reads through a TOC pointer. Nothing in
/// the stripped copy says where `fatal`, which does not return, ends.
#[test]
fn a_foreign_cold_part_reads_through_no_toc_pointer() {
    let image = "toc_cold_ppc64le.so";
    let stripped = "toc_cold_stripped_ppc64le.so";
    let failures = symbol(image, "failures");
    let checks = symbol(image, "checks");
    let both = |a: u64, a_kind: &str, b: u64, b_kind: &str| vec![(a, a_kind.to_owned()), (b, b_kind.to_owned())];
    for file in [image, stripped] {
        assert_eq!(accesses(file, "checked"), both(checks, "read", checks, "write"), "{file}");
        for cold in ["hot_field", "hot_word", "hot_field.cold", "hot_word.cold"] {
            let at = format!("{:#x}", symbol(image, cold));
            assert_eq!(accesses(file, &at), [], "{file} {cold}");
        }
        for (word, users) in [(failures, 3), (checks, 3)] {
            assert_eq!(rows(file, &["--to", &format!("{word:#x}")]).len(), users, "{file} {word:#x}");
        }
        let mut fatal = accesses(file, "fatal");
        fatal.sort();
        assert_eq!(fatal, both(failures, "read", failures, "write"), "{file}");
    }
    // The TOC code's own cold part is reached by a jump from its hot part.
    assert_eq!(accesses(image, "checked.cold"), both(failures, "write", checks, "read"));
}

/// A function that ends in a trap, or in a call through a pointer that does not
/// return, has another function's cold part right behind it. Nothing in this
/// stripped file says where it ends.
#[test]
fn a_function_that_ends_without_a_branch_does_not_go_on_into_a_foreign_cold_part() {
    let image = "toc_runs_on_ppc64le.so";
    let bytes = std::fs::read(common::fixture(image)).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let trapped = file.section_by_name(".bss").unwrap().address();
    let called = trapped + 8;
    assert_eq!(accesses(image, "ends_in_trap"), one(trapped, "write"));
    assert_eq!(accesses(image, "ends_in_call"), [(called, "write".to_owned()), (called, "read".to_owned())]);
}

/// The entry pairs of `caller` and `other_save` state another module's base.
/// `caller` calls `other_save` behind its pair, where it saves that r2 and reads
/// through it, and nothing in this stripped file says where `other_save` starts.
#[test]
fn a_save_of_the_toc_pointer_does_not_say_whose_it_is() {
    let image = "toc_other_base_ppc64le.so";
    let calls = rows(image, &["--from", "caller", "--kind", "call"]);
    let other_save = calls[0]["to_address"].as_u64().unwrap();
    assert_eq!(accesses(image, &format!("{other_save:#x}")), []);
    assert_eq!(accesses(image, "caller"), []);
    let bytes = std::fs::read(common::fixture(image)).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let word = file.section_by_name(".data").unwrap().address();
    assert_eq!(accesses(image, "own"), one(word, "read"));
}

/// `arm` takes the address of `expire` through the TOC pointer, and `expire`
/// calls `arm`. `kuna xrefs` lists it, and the order of a whole-program
/// decompilation, which numbers the records by it, does not follow it.
#[test]
fn an_address_taken_through_the_toc_pointer_does_not_order_the_decompilation() {
    let image = "toc_order_ppc64le.so";
    let arm = format!("{:#x}", symbol(image, "arm"));
    assert_eq!(accesses(image, &arm), one(symbol(image, "expire"), "data"));
    let path = common::fixture(image);
    let (text, stderr, status) = common::run_kuna(&["decompile-all", path.as_str()]);
    assert_eq!(status, 0, "{stderr}\n{text}");
    assert!(text.contains("void arm(struct_0 *a0,unsigned short a1)"), "{text}");
    assert!(text.contains("void expire(struct_1 *a0)"), "{text}");
    let (graph, stderr, status) = common::run_kuna(&["decompile-graph", path.as_str()]);
    assert_eq!(status, 0, "{stderr}");
    let graph: Value = serde_json::from_str(&graph).unwrap();
    assert!(graph["edges"].as_array().unwrap().iter().all(|edge| edge["kind"] == "call"), "{}", graph["edges"]);
}
