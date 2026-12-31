use crate::common;
use kuna_base::address::Address;
use kuna_console::engine::{Bootstrap, ConsoleProgram, NameSource};
use kuna_console::project::{build_readme, ReadmeFacts};
use kuna_decomp::varnode::varnode_flags;

// Two sequential instructions, a hole and a second return. The same word
// address also names three different transfer cells in secondary memories.
fn absolute(entry: &[u8]) -> Vec<u8> {
    let mut image = b"\xe0\x06carmel\x05b.abs\xec\x18\x01\xcc".to_vec();
    let parts: [&[u8]; 8] = [
        b"\xea\x26\x17Object format: Absolute",
        b"",
        &[
            &b"\xe6\x01\xd2\xc1\xd9\x03\x01c\xe2\xcc\x01\x20\xe2\xd3\x01\x06"[..],
            b"\xe6\x02\xd7\xc1\xd9\x02\x01d\xfb\x02\x10\xe2\xcc\x02\x20\xe2\xd3\x02\x06",
            b"\xe6\x03\xd7\xc1\xd9\x08\x01e\xfb\x03\x10\xe2\xcc\x03\x20\xe2\xd3\x03\x01",
            b"\xe6\x04\xd7\xc1\xd9\x09\x01i\xe2\xcc\x04\x20\xe2\xd3\x04\x01",
            b"\xe6\x05\xd2\xc1\xd9\x03\x01w\xe2\xcc\x05\x83\xe8\x00\x00\xe2\xd3\x05\x04",
        ].concat(),
        &[
            &b"\xe8\x20\x05begin\xf1\xc9\x20\x00\x82\x01\x81\xe2\xc9\x20\x20"[..],
            b"\xe8\x21\x06inside\xf1\xc9\x21\x00\x82\x01\x81\xe2\xc9\x21\x21",
            b"\xe8\x22\x04stop\xf1\xc9\x22\x00\x82\x01\x81\xe2\xc9\x22\x26",
            b"\xe8\x23\x04cell\xf1\xc9\x23\x00\x82\x01\x02\xe2\xc9\x23\x20",
            b"\xe8\x24\x05other\xf1\xc9\x24\x00\x82\x01\x02\xe2\xc9\x24\x20",
            b"\xe8\x25\x04port\xf1\xc9\x25\x00\x82\x01\x08\xe2\xc9\x25\x20",
            b"\xe8\x26\x04port\xf1\xc9\x26\x00\x82\x01\x09\xe2\xc9\x26\x20",
        ].concat(),
        b"",
        &[
            &b"\xe5\x01\xe2\xd0\x01\x20\xed\x06\x2b\xd8\x00\xb1\x80\x54"[..],
            b"\xe2\xd0\x01\x24\xed\x06\x2b\xec\x00\x2b\xd8\x00",
            b"\xe5\x02\xe2\xd0\x02\x20\xed\x04\x12\x34\xab\xcd",
            b"\xe5\x03\xe2\xd0\x03\x20\xed\x02\x98\x76",
            b"\xe5\x04\xe2\xd0\x04\x20\xed\x03\x20\x04\x18",
            b"\xe5\x05\xe2\xd0\x05\x83\xe8\x00\x00\xed\x03\x01\x02\x03",
        ].concat(),
        entry,
        b"\xe1",
    ];
    let mut offset = image.len() + 8 * 8;
    for (n, part) in parts.iter().enumerate() {
        image.extend([0xe2, 0xd7, n as u8, 0x84]);
        image.extend((if part.is_empty() { 0 } else { offset as u32 }).to_be_bytes());
        offset += part.len();
    }
    image.extend(parts.concat());
    image
}

fn load(entry: &[u8], target: &str, console: bool) -> Result<ConsoleProgram, String> {
    let path = common::scratch_file("located-carmel", "image");
    std::fs::write(&path, absolute(entry)).unwrap();
    let path = path.to_str().unwrap();
    let specs = [concat!(env!("CARGO_MANIFEST_DIR"), "/../../../specs")];
    let bootstrap = Bootstrap::new(&specs).target(target);
    let result = if console { bootstrap.file(path) } else { bootstrap.image(path) };
    std::fs::remove_file(path).unwrap();
    let mut prog = result.map_err(|e| e.explain().to_string())?;
    prog.commit_pending_analysis().map_err(|e| e.explain().to_string())?;
    Ok(prog)
}

#[test]
fn separate_memories_and_named_entry() {
    for console in [true, false] {
        let p = load(b"\xe2\xc7\x20", "", console).unwrap();
        let at = |name: &str, word: u64| {
            let space = p.arch().manage().get_space_by_name(name).unwrap();
            Address::new(space.clone(), word * u64::from(space.get_word_size()))
        };
        assert_eq!(p.image_metadata().unwrap().entry, Some(0x60));
        assert_eq!(p.read_bytes(0x60, 6).unwrap(), [0x54, 0x80, 0xb1, 0, 0xd8, 0x2b]);
        assert!(p.read_bytes(0x60, 7).is_none());
        assert!(p.read_bytes(0x66, 1).is_none());
        assert_eq!(p.read_bytes(0x6c, 3).unwrap(), [0, 0xd8, 0x2b]);
        let ext = at("EXT", 0x20);
        let io = at("IO", 0x20);
        let data = at("DATA", 0x20);
        assert_eq!(p.read_bytes_at(&data, 4).unwrap(), [0xcd, 0xab, 0x34, 0x12]);
        assert!(p.read_bytes_at(&data, 5).is_none());
        assert_eq!(p.read_bytes_at(&ext, 2).unwrap(), [0x76, 0x98]);
        assert_eq!(p.read_bytes_at(&io, 3).unwrap(), [0x18, 0x04, 0x20]);
        assert_eq!(p.arch().symboltab.get_property(&data) & varnode_flags::readonly, 0);
        for device in [&io, &ext] {
            assert_ne!(p.arch().symboltab.get_property(device) & varnode_flags::volatil, 0);
        }
        assert_eq!(p.mapped_data_addresses("cell"), [data.clone()]);
        assert_eq!(p.mapped_data_addresses("other"), [data]);
        assert_eq!(p.mapped_data_addresses("port").len(), 2);
        assert_eq!(p.find_entry_at(0x60).unwrap().name, "begin");
        assert!(p.find_entry_at(0x63).is_none());
        assert_eq!(p.find_entry_by_name("inside").unwrap().addr, at("CODE", 0x21));
        assert!(p.find_entry_by_name("stop").is_none());
        // Only the first file word of a definition is present.
        assert!(p.read_bytes_at(&at("CODE", 0xe80000), 1).is_none());
        let words = at("CODE", 0xe80003);
        assert_eq!(p.read_bytes_at(&words, 3).unwrap(), [3, 2, 1]);
        assert!(!p.image_metadata().unwrap().sections.iter().any(|s| s.vma == words.get_offset() && s.kind == "Text"));
    }
}

#[test]
fn readme_uses_code_words_and_byte_sizes() {
    let missing = std::path::Path::new("no-such-file");
    let p = load(b"\xe2\xc7\x20", "", true).unwrap();
    let facts = ReadmeFacts::snapshot(missing, "b.abs", "b.abs", &p);
    assert_eq!(facts.entry, Some(0x20));
    let rows: Vec<_> = facts.sections.iter().map(|s| (s.name.as_str(), s.vma, s.size)).collect();
    assert_eq!(rows, [("c", 0x20, 6), ("c", 0x24, 6), ("w", 0xe80003, 3)]);
    let readme = build_readme(missing, "b.abs", "b.abs", &p, &[]);
    for line in [
        "| Entry point | `0x20` |",
        "| Name | Address | Size (bytes) | Kind |",
        "| `c` | `0x24` | `0x6` | Text |",
        "| `w` | `0xe80003` | `0x3` | Data |",
    ] {
        assert!(readme.lines().any(|l| l == line), "{line}\n{readme}");
    }
    let p = load(b"", "", true).unwrap();
    let readme = build_readme(missing, "b.abs", "b.abs", &p, &[]);
    assert!(readme.contains("| Entry point | unavailable |"), "{readme}");
}

// `inside` labels CODE word 0x21, which discovery does not list as an entry.
#[test]
fn a_label_names_a_function_the_caller_leaves_unnamed() {
    let start = || {
        let p = load(b"\xe2\xc7\x20", "", true).unwrap();
        let code = p.arch().manage().get_default_code_space().unwrap().clone();
        (p, Address::new(code.clone(), 0x21 * 3), Address::new(code, 0x24 * 3))
    };
    let listed = |p: &ConsoleProgram, name: &str, source: NameSource| {
        let entry = p.find_entry_at(0x63).unwrap();
        assert_eq!((entry.name.as_str(), entry.origin.unwrap().source), (name, source));
        assert_eq!(p.find_entry_by_name("inside").unwrap().addr.get_offset(), 0x63);
    };

    let (mut p, inside, bare) = start();
    assert_eq!(p.ensure_function_symbol(inside.clone()).unwrap(), "inside");
    listed(&p, "inside", NameSource::SymbolTable);
    assert!(p.remove_function(0x63).unwrap());
    assert_eq!(p.find_entry_by_name("inside").unwrap().addr, inside);
    assert_eq!(p.ensure_function_symbol(inside).unwrap(), "inside");
    listed(&p, "inside", NameSource::SymbolTable);
    let placeholder = p.arch().name_function(&bare);
    assert_eq!(p.ensure_function_symbol(bare).unwrap(), placeholder);
    assert_eq!(p.find_entry_at(0x6c).unwrap().origin.unwrap().source, NameSource::Placeholder);

    let (mut p, inside, bare) = start();
    assert_eq!(p.declare_function(inside, None, 3, NameSource::Declared).unwrap(), "inside");
    listed(&p, "inside", NameSource::SymbolTable);
    assert_eq!(p.declared_extent(0x63), 3);
    assert_eq!(p.declare_function(bare, None, 3, NameSource::Declared).unwrap(), placeholder);

    // The caller's name wins over the label, first or last, and stays.
    for labelled_first in [false, true] {
        let (mut p, inside, _) = start();
        if labelled_first {
            p.ensure_function_symbol(inside.clone()).unwrap();
        }
        let given = p.declare_function(inside.clone(), Some("mine"), 0, NameSource::Declared).unwrap();
        assert_eq!(given, "mine");
        assert_eq!(p.declare_function(inside.clone(), None, 3, NameSource::Declared).unwrap(), "mine");
        assert_eq!(p.ensure_function_symbol(inside).unwrap(), "mine");
        listed(&p, "mine", NameSource::Declared);
    }
}

#[test]
fn no_invented_entry_and_no_wrong_language() {
    let p = load(b"", "default", true).unwrap();
    assert_eq!(p.image_metadata().unwrap().entry, None);
    assert!(p.function_entries_canonical().is_empty());
    assert_eq!(p.find_entry_by_name("begin").unwrap().addr.get_offset(), 0x60);
    for (start, target, expected) in [
        (&b"\xe2\xc7\x22"[..], "", "outside every executable region"),
        (b"\xe2\xc7\x83\xe8\x00\x00", "", "outside every executable region"),
        (b"\xe2\xc7\x20", "x86:LE:64:default", "requires Carmel"),
    ] {
        let detail = load(start, target, false).err().unwrap();
        assert!(detail.contains(expected), "{detail}");
    }
}
