//! A Thumb function's tail call through the Thumb entry GNU ld puts in front
//! of an ARM PLT stub is a call of the stub's import, with or without symbols.

use crate::common;
use serde_json::Value;

const IMAGES: [&str; 2] = ["thumbplt_arm_gcc.so", "thumbplt_arm_gcc_stripped.so"];

fn kuna(args: &[&str]) -> String {
    let (stdout, stderr, status) = common::run_kuna(args);
    assert_eq!(status, 0, "{args:?}\n{stderr}\n{stdout}");
    assert!(!stderr.contains("also names"), "{args:?}\n{stderr}");
    stdout
}

/// `(from, kind)` of each reference to `name`.
fn callers(image: &str, name: &str) -> Vec<(u64, String)> {
    let doc: Value = serde_json::from_str(&kuna(&["xrefs", &common::fixture(image), "--to", name, "--json"])).unwrap();
    doc["xrefs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["from_address"].as_u64().unwrap(), r["kind"].as_str().unwrap().to_owned()))
        .collect()
}

#[test]
fn the_tail_call_names_its_callee() {
    for image in IMAGES {
        let image = common::fixture(image);
        let wrapper = kuna(&["decompile", &image, "--addr", "0x1cc"]);
        assert!(wrapper.contains("ext(a0,1,a1)"), "{wrapper}");
        assert!(!wrapper.contains("sub_1ac"), "{wrapper}");
        let own = kuna(&["decompile", &image, "--addr", "0x1ec"]);
        assert!(own.contains("chk(a0,1,a1)"), "{own}");
        assert!(!own.contains("sub_1bc"), "{own}");
    }
}

/// `ext_one` jumps to the Thumb entry at 0x1ac, `ext_two` calls the ARM stub
/// at 0x1b0, and `chk_one` jumps to the Thumb entry of the stub of `chk`,
/// which the image defines.
#[test]
fn both_entries_of_a_stub_answer_for_its_name() {
    for image in IMAGES {
        assert_eq!(callers(image, "ext"), [(0x1d0, "jump".to_owned()), (0x1da, "call".to_owned())], "{image}");
        assert_eq!(callers(image, "chk"), [(0x1f0, "jump".to_owned())], "{image}");
        let path = common::fixture(image);
        for entry in ["0x1ac", "0x1b0"] {
            let doc: Value = serde_json::from_str(&kuna(&["xrefs", &path, "--to", entry, "--json"])).unwrap();
            assert_eq!(doc["xrefs"].as_array().unwrap().len(), 2, "{image} {entry}");
        }
    }
}

/// The name selects the ARM stub, which loads the slot, not an ambiguity
/// between its two entries and not the Thumb entry.
#[test]
fn the_imports_name_selects_the_stub() {
    for image in IMAGES {
        let stub = kuna(&["decompile", &common::fixture(image), "ext"]);
        assert!(stub.contains("(*dat_200c)()"), "{stub}");
    }
}

/// A stripped image has no mapping symbols: the entry's own bytes say it is
/// Thumb and the stub behind it A32.
#[test]
fn both_entries_decode_without_mapping_symbols() {
    let all = kuna(&["decompile-all", &common::fixture("thumbplt_arm_gcc_stripped.so")]);
    assert!(!all.contains("halt_baddata"), "{all}");
    assert!(all.contains("// Function: ext @ 0x1ac"), "{all}");
    assert!(all.contains("ext(); // tail-call"), "{all}");
    assert!(all.contains("return chk(a0,a1,a2); // tail-call"), "{all}");
    assert!(!all.contains("arguments of this tail call are unknown"), "{all}");
    // Nothing proves the list of `chk` complete, so its stub says so, and so does the entry
    // in front of the stub, which takes the same prototype. `ext`'s entry has nothing to say.
    assert_eq!(all.matches("gottailcall:").count(), 2, "{all}");
    assert_eq!(all.matches("chk(a0,a1,a2); // tail-call, warn: gottailcall: unproven tail call:").count(), 2, "{all}");
    // The export's entry reaches its definition through the stub on its own too.
    let one = kuna(&["decompile", &common::fixture("thumbplt_arm_gcc_stripped.so"), "--addr", "0x1bc"]);
    assert!(one.contains("return chk(a0,a1,a2); // tail-call"), "{one}");
}

/// A prototype declared for the import reaches the call through either entry.
#[test]
fn a_declared_prototype_reaches_the_tail_call() {
    let header = common::scratch_file("thumb_plt_entry", "h");
    std::fs::write(&header, "struct ctx { int a; };\nlong ext(struct ctx *p, unsigned int k, unsigned int id);\n").unwrap();
    let image = common::fixture("thumbplt_arm_gcc.so");
    let header = header.to_str().unwrap();
    let tail = kuna(&["decompile", &image, "--addr", "0x1cc", "--types", header]);
    assert!(tail.contains("ext_one(ctx *a0,unsigned int a1)"), "{tail}");
    let call = kuna(&["decompile", &image, "--addr", "0x1d4", "--types", header]);
    assert!(call.contains("return ext(a0,2,a1) + 1;"), "{call}");
    // On its own the entry forwards less than it declares, and says so.
    let entry = kuna(&["decompile", &image, "--addr", "0x1ac", "--types", header]);
    assert!(entry.contains("warn: gottailcall: arguments of this tail call are unknown"), "{entry}");
}

/// The Thumb entry is a stub of its own in a project: it takes a `_plt` name
/// and the import's name is defined once.
#[test]
fn a_project_defines_the_imports_name_once() {
    let dir = common::scratch_file("thumb_plt_entry_project", "d");
    let _ = std::fs::remove_dir_all(&dir);
    kuna(&["decompile-project", &common::fixture("thumbplt_arm_gcc.so"), "-o", dir.to_str().unwrap()]);
    let header = std::fs::read_to_string(dir.join("thumbplt_arm_gcc.so.h")).unwrap();
    assert!(!header.contains("C name conflicts"), "{header}");
    for line in ["unsigned int ext_plt(void);", "unsigned int ext(KUNA_ANY_ARGS);", "int chk_plt(int a0,int a1,int a2);", "int chk_plt_1(int a0,int a1,int a2);"] {
        assert!(header.contains(line), "{line}\n{header}");
    }
}

/// The definition `chk` is bound to can print under another name, an alias of
/// its own. The stub then keeps `chk`, and its Thumb entry still takes a `_plt`
/// name.
#[test]
fn a_project_tells_the_entry_from_the_stub_of_an_aliased_export() {
    let mut bytes = std::fs::read(common::fixture("thumbplt_arm_gcc.so")).unwrap();
    // The last "chk" string is `.strtab`'s, which `.dynsym` does not read.
    let at = bytes.windows(5).rposition(|w| w == b"\0chk\0").expect(".strtab name");
    bytes[at + 1..at + 4].copy_from_slice(b"aha");
    let image = common::scratch_file("thumb_plt_entry_alias", "so");
    std::fs::write(&image, bytes).unwrap();
    let dir = common::scratch_file("thumb_plt_entry_alias_project", "d");
    let _ = std::fs::remove_dir_all(&dir);
    kuna(&["decompile-project", image.to_str().unwrap(), "-o", dir.to_str().unwrap()]);
    let name = format!("{}.h", image.file_name().unwrap().to_str().unwrap());
    let header = std::fs::read_to_string(dir.join(name)).unwrap();
    assert!(!header.contains("C name conflicts"), "{header}");
    for line in ["int chk_plt(int a0,int a1,int a2);", "int chk(int a0,int a1,int a2);", "int aha(int a0,int a1,int a2);"] {
        assert!(header.contains(line), "{line}\n{header}");
    }
}

/// With no section table the names come from the dynamic segment, and so does
/// the pairing of the two entries.
#[test]
fn the_entries_are_paired_without_a_section_table() {
    let mut bytes = std::fs::read(common::fixture("thumbplt_arm_gcc_stripped.so")).unwrap();
    // e_shoff, and e_shnum with e_shstrndx.
    bytes[0x20..0x24].fill(0);
    bytes[0x30..0x34].fill(0);
    let image = common::scratch_file("thumb_plt_entry_nosections", "so");
    std::fs::write(&image, bytes).unwrap();
    let text = kuna(&["xrefs", image.to_str().unwrap(), "--to", "ext"]);
    assert!(text.contains("same import at 0x1ac (ext) - the other entry of its PLT stub"), "{text}");
    let dir = common::scratch_file("thumb_plt_entry_nosections_project", "d");
    let _ = std::fs::remove_dir_all(&dir);
    kuna(&["decompile-project", image.to_str().unwrap(), "-o", dir.to_str().unwrap()]);
    let name = format!("{}.h", image.file_name().unwrap().to_str().unwrap());
    let header = std::fs::read_to_string(dir.join(name)).unwrap();
    assert!(!header.contains("C name conflicts"), "{header}");
    assert!(header.contains("void ext_plt(void);") && header.contains("void chk_plt(void);"), "{header}");
}

/// The pairing follows the names: with a `.plt` header that covers nothing,
/// both come from the executable segment.
#[test]
fn the_entries_are_paired_where_they_are_named() {
    let mut bytes = std::fs::read(common::fixture("thumbplt_arm_gcc_stripped.so")).unwrap();
    let word = |bytes: &[u8], at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let half = |bytes: &[u8], at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()) as usize;
    let (shoff, shentsize, shnum, shstrndx) = (word(&bytes, 0x20), half(&bytes, 0x2e), half(&bytes, 0x30), half(&bytes, 0x32));
    let names = word(&bytes, shoff + shstrndx * shentsize + 0x10);
    let plt = (0..shnum)
        .map(|i| shoff + i * shentsize)
        .find(|&sh| bytes[names + word(&bytes, sh)..].starts_with(b".plt\0"))
        .expect(".plt");
    bytes[plt + 0x14..plt + 0x18].fill(0);
    let image = common::scratch_file("thumb_plt_entry_emptyplt", "so");
    std::fs::write(&image, bytes).unwrap();
    let text = kuna(&["xrefs", image.to_str().unwrap(), "--to", "ext"]);
    assert!(text.contains("# 2 references to ext"), "{text}");
    assert!(text.contains("same import at 0x1ac (ext) - the other entry of its PLT stub"), "{text}");
}

/// The export's stub keeps its own line; the Thumb entry in front is the other
/// entry.
#[test]
fn the_notes_tell_the_stub_from_its_thumb_entry() {
    let text = kuna(&["xrefs", &common::fixture("thumbplt_arm_gcc.so"), "--to", "chk"]);
    assert!(text.contains("# same export at 0x1bc (chk) - the other entry of its PLT stub"), "{text}");
    assert!(text.contains("# same export at 0x1c0 (chk) - its own PLT stub"), "{text}");
    let image = common::fixture("thumbplt_arm_gcc.so");
    for (asked, other) in [("0x1bc", "0x1c0"), ("0x1c0", "0x1bc")] {
        let text = kuna(&["xrefs", &image, "--to", asked]);
        assert!(text.contains(&format!("# same export at {other} (chk) - the other entry of its PLT stub")), "{text}");
    }
}

/// Two data words that read as Thumb pointers beside the entry at 0x1ac: into
/// the PLT header's literal and to the `b .` the entry's `bx pc` skips. Neither
/// is a function.
#[test]
fn the_bytes_beside_an_entry_are_no_functions() {
    let mut bytes = std::fs::read(common::fixture("thumbplt_arm_gcc_stripped.so")).unwrap();
    // The two words of `.got` the dynamic loader fills, zero in the file.
    assert_eq!(bytes[0x1004..0x100c], [0; 8]);
    bytes[0x1004..0x1008].copy_from_slice(&0x1a9u32.to_le_bytes());
    bytes[0x1008..0x100c].copy_from_slice(&0x1afu32.to_le_bytes());
    let image = common::scratch_file("thumb_plt_entry_beside", "so");
    std::fs::write(&image, bytes).unwrap();
    let list = |path: &str| kuna(&["functions", path]);
    assert_eq!(list(image.to_str().unwrap()), list(&common::fixture("thumbplt_arm_gcc_stripped.so")));
}
