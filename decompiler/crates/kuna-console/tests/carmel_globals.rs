//! C declarations of DATA objects, from hand-written IEEE-695 debug records.
use std::rc::Rc;

use crate::common;
use kuna_base::address::Address;
use kuna_console::assertions::{apply_program_scoped, Body, Directive};
use kuna_console::engine::{Bootstrap, ConsoleProgram, EntrySelector};
use kuna_console::grammar::{parse_c, DataOrg};
use kuna_console::project::{decompile_targets, FuncResult};
use kuna_decomp::dtype::{type_metatype, Datatype};
use kuna_decomp::varnode::varnode_flags;

const DATA: u8 = 0x02;
const INT: &[u8] = &[0x10];
const LONG: &[u8] = &[0x06];

/// A length-prefixed name.
fn text(name: &str) -> Vec<u8> {
    let mut bytes = match name.len() {
        n @ 0..=0x7f => vec![n as u8],
        n => [&[0x84][..], &(n as u32).to_be_bytes()].concat(),
    };
    bytes.extend(name.as_bytes());
    bytes
}

/// A block with its length, which counts the block record itself.
fn block(kind: u8, name: &str, body: &[Vec<u8>], end: &[u8]) -> Vec<u8> {
    let body = body.concat();
    let name = text(name);
    let size = 7 + name.len() + body.len() + 1 + end.len();
    let mut bytes = vec![0xf8, kind, 0x84];
    bytes.extend((size as u32).to_be_bytes());
    bytes.extend(name);
    bytes.extend(body);
    bytes.push(0xf9);
    bytes.extend(end);
    bytes
}

/// Type 0x100 + `index`.
fn ty(index: u8, name: &str, body: &[u8]) -> Vec<u8> {
    wide_ty(0x100 + u16::from(index), name, body)
}

/// Type `index`, for units with many.
fn wide_ty(index: u16, name: &str, body: &[u8]) -> Vec<u8> {
    [&[0xf0, 0x20][..], &text(name), &[0xf2], &wide_id(index), &[0xce, 0x20], body].concat()
}

fn wide_id(index: u16) -> [u8; 3] {
    let [high, low] = index.to_be_bytes();
    [0x82, high, low]
}

/// A reference to type 0x100 + `index`.
fn id(index: u8) -> [u8; 3] {
    [0x82, 1, index]
}

fn symbol(public: bool, name: &str, ty: &[u8], space: u8, word: u16) -> Vec<u8> {
    let kind = if public { 8 } else { 3 };
    let word = word.to_be_bytes();
    [
        &[0xf0, 0x40][..], &text(name), &[0xf1, 0xce, 0x40], ty,
        &[kind, 0x82, 1, space, 0xe2, 0xce, 0x40, 0x82], &word,
    ].concat()
}

fn global(name: &str, ty: &[u8], word: u16) -> Vec<u8> {
    symbol(true, name, ty, DATA, word)
}

fn local(name: &str, ty: &[u8], word: u16) -> Vec<u8> {
    symbol(false, name, ty, DATA, word)
}

fn module(name: &str, types: &[Vec<u8>], body: &[Vec<u8>]) -> Vec<u8> {
    [block(1, name, types, &[]), block(3, name, body, &[])].concat()
}

/// Four CODE words per function. Two serial NOPs retire any earlier OF
/// writes to r0 before the function sets its DATA pointer and returns.
fn image(debug: &[u8], labels: &[(&str, u8)], returns: &[u8]) -> Vec<u8> {
    labeled_image(debug, DATA, labels, returns)
}

fn labeled_image(debug: &[u8], space: u8, labels: &[(&str, u8)], returns: &[u8]) -> Vec<u8> {
    let mut out = b"\xe0\x06carmel\x05g.abs\xec\x18\x01\xcc".to_vec();
    let code: Vec<u8> = returns.iter().flat_map(|&word| {
        [0xab, 0xec, 0, 0x2b, 0xec, 0, 0xb1, 0, word << 1, 0x2b, 0xd8, 0]
    }).collect();
    let mut names = Vec::new();
    for (n, &(name, word)) in labels.iter().enumerate() {
        let n = 0x20 + n as u8;
        names.extend([0xe8, n, name.len() as u8]);
        names.extend(name.as_bytes());
        names.extend([0xf1, 0xc9, n, 0, 8, 0x82, 1, space, 0xe2, 0xc9, n, word]);
    }
    let mut load = Vec::new();
    load.extend([0xe5, 1, 0xe2, 0xd0, 1, 0x40, 0xed, code.len() as u8]);
    load.extend(code);
    load.extend(b"\xe5\x02\xe2\xd0\x02\x20\xed\x02\x12\x34");
    let parts: [&[u8]; 8] = [
        b"\xf0\x20\x00\xf1\xce\x20\x00\x26\x01",
        b"",
        b"\xe6\x01\xc1\xd3\x04text\x03\xe2\xcc\x01\x40\xe2\xd3\x01\x20\
          \xe6\x02\xc1\xd3\x04data\x02\xe2\xcc\x02\x20\xe2\xd3\x02\x50",
        &names,
        debug,
        &load,
        b"",
        b"\xe1",
    ];
    let mut offset = out.len() + 8 * parts.len();
    for (n, part) in parts.iter().enumerate() {
        out.extend([0xe2, 0xd7, n as u8, 0x84]);
        out.extend((if part.is_empty() { 0 } else { offset as u32 }).to_be_bytes());
        offset += part.len();
    }
    out.extend(parts.concat());
    out
}

fn load(bytes: &[u8]) -> ConsoleProgram {
    let path = common::scratch_file("carmel-globals", "abs");
    std::fs::write(&path, bytes).unwrap();
    let specs = [concat!(env!("CARGO_MANIFEST_DIR"), "/../../../specs")];
    let program = Bootstrap::new(&specs).file(path.to_str().unwrap());
    std::fs::remove_file(path).unwrap();
    program.map_err(|e| e.explain().to_string()).unwrap()
}

fn committed(bytes: &[u8]) -> ConsoleProgram {
    let mut program = load(bytes);
    program.commit_pending_analysis().unwrap();
    program
}

/// [`committed`], for debug records that are well formed: if their declarations
/// are ignored, that is not why.
fn readable(bytes: &[u8]) -> ConsoleProgram {
    kuna_analysis::loader::carmel_image::debug::read(bytes).unwrap();
    committed(bytes)
}

fn data(p: &ConsoleProgram, word: u64) -> Address {
    Address::new(Rc::clone(p.arch().manage().get_space_by_name("DATA").unwrap()), word * 2)
}

/// The symbol over a DATA word: its name, first word, size in words and type.
fn at(p: &ConsoleProgram, word: u64) -> Option<(String, u64, i32, Rc<Datatype>)> {
    let db = &p.arch().symboltab;
    let scope = db.get_global_scope().unwrap();
    let entry = db.entry(scope, db.find_container(scope, &data(p, word), 1, &Address::new_invalid())?);
    let symbol = db.symbol(entry.symbol);
    let ty = symbol.dtype.clone().unwrap();
    assert_eq!(entry.get_size(), ty.get_size());
    Some((symbol.get_name().to_string(), entry.get_addr().get_offset() / 2, entry.get_size() / 2, ty))
}

fn typed(p: &ConsoleProgram, word: u64) -> bool {
    let db = &p.arch().symboltab;
    let scope = db.get_global_scope().unwrap();
    db.find_container(scope, &data(p, word), 1, &Address::new_invalid())
        .is_some_and(|entry| db.symbol(db.entry(scope, entry).symbol).flags & varnode_flags::typelock != 0)
}

fn names(p: &ConsoleProgram, words: &[u64]) -> Vec<String> {
    words.iter().map(|&word| at(p, word).map_or_else(String::new, |symbol| symbol.0)).collect()
}

#[test]
fn pipeline_names_do_not_hide_declared_data() {
    let debug = module("history", &[], &[
        global("pendingReadyA", &[0x10], 0x20),
        global("pendingP1", &[0x10], 0x21),
    ]);
    let p = committed(&image(&debug, &[], &[0x20, 0x21]));
    assert_eq!(names(&p, &[0x20, 0x21]), ["pendingReadyA_20", "pendingP1_21"]);
    assert!(typed(&p, 0x20) && typed(&p, 0x21));

    let labels = [("pendingReadyA", 0x20), ("pendingReadyA_20", 0x21)];
    let p = committed(&image(&module("labels", &[], &[]), &labels, &[0x20]));
    assert_eq!(names(&p, &[0x20, 0x21]), ["pendingReadyA_20_1", "pendingReadyA_20"]);
    assert_eq!(p.mapped_data_addresses("pendingReadyA")[0].get_offset(), 0x40);
    assert_eq!(p.mapped_data_addresses("pendingReadyA_20_1")[0].get_offset(), 0x40);
    assert_eq!(p.mapped_data_addresses("pendingReadyA_20")[0].get_offset(), 0x42);
    assert!(p.mapped_data_addresses("pendingReadyA_20_2").is_empty());

    let debug = module("other", &[], &[
        global("pendingReadyA_20", &[0x10], 0x21),
        global("pendingP1", &[0x10], 0x22),
    ]);
    let labels = [("pendingReadyA", 0x20), ("pendingP1", 0x22)];
    let p = committed(&image(&debug, &labels, &[0x20, 0x21, 0x22]));
    assert_eq!(names(&p, &[0x20, 0x21, 0x22]), ["pendingReadyA_20", "pendingReadyA_20_21", "pendingP1_22"]);
    assert!(!typed(&p, 0x20) && typed(&p, 0x21) && typed(&p, 0x22));
}

fn fields(ty: &Datatype) -> Vec<(i32, String, i32)> {
    (0..ty.num_depend()).filter_map(|i| ty.get_field(i))
        .map(|f| (f.offset / 2, f.name.clone(), f.field_type.get_size() / 2)).collect()
}

/// Decompile the function at CODE word `word` as `declaration`.
fn decompile(p: &mut ConsoleProgram, word: u64, declaration: &str) -> FuncResult {
    let code = Rc::clone(p.arch().manage().get_default_code_space().unwrap());
    let name = p.ensure_function_symbol(Address::new(code, word * 3)).unwrap();
    let (addr_size, word_size) = p.arch().data_org();
    let mut pieces = None;
    parse_c(declaration, p.arch().types(), DataOrg { addr_size, word_size }, &[], |proto, _| {
        pieces = Some(proto);
        Ok(())
    }).unwrap();
    p.set_pending_prototype(&name, pieces.unwrap());
    let entry = p.resolve_entry(&EntrySelector::Name(name)).unwrap();
    let result = decompile_targets(p, vec![entry], false, false, false).remove(0);
    assert!(result.error.is_none(), "{:?}", result.error);
    result
}

/// `struct node { int id; struct node *next; int mode:3; unsigned ready:1; long total; }`
/// and other types a compiler unit uses.
fn unit() -> Vec<u8> {
    let types = [
        ty(1, "", b"n\x03\x82\x01\x03\x82\x01\x02"),
        ty(2, "", b"P\x82\x01\x01"),
        ty(3, "node", b"S\x05\x02id\x10\x00\x04next\x82\x01\x02\x01\x04mode\x82\x01\x04\x20\
                        \x05ready\x82\x01\x05\x23\x05total\x06\x03"),
        ty(4, "", b"g\x01\x03"),
        ty(5, "", b"g\x00\x01"),
        ty(6, "", b"Z\x82\x01\x03\x02"),
        ty(7, "", b"Z\x10\x03"),
        ty(8, "", b"x\x00\x00\x00\x10\x00\x00"),
        ty(9, "", b"n\x03\x82\x01\x08\x82\x01\x81"),
        ty(10, "", b"P\x82\x01\x09"),
        ty(11, "", b"n\x03\x10\x82\x11\x02"),
        ty(12, "", b"P\x82\x01\x0b"),
        ty(13, "value", b"U\x02\x04wide\x06\x00\x04text\x02\x00"),
        ty(14, "color", b"N\x03RED\x00\x04BLUE\x84\xff\xff\xff\xfe"),
        ty(15, "", b"S\x02\x01x\x10\x00\x01y\x12\x01"),
        ty(16, "pair", b"T\x82\x01\x0f"),
    ];
    module("unit", &types, &[
        global("count", INT, 0x20),
        global("total", LONG, 0x21),
        global("ratio", &[0x0b], 0x23),
        global("nodes", &id(6), 0x27),
        global("head", &id(2), 0x36),
        global("handler", &id(10), 0x37),
        global("gain", &[0x1a], 0x39),
        global("sum", &[0x40], 0x3a),
        global("ring", &id(12), 0x3d),
        global("either", &id(13), 0x3f),
        global("shade", &id(14), 0x41),
        global("point", &id(16), 0x42),
        global("text", &[0x02], 0x44),
        global("table", &id(7), 0x45),
    ])
}

#[test]
fn declared_objects_have_their_widths_and_types() {
    use type_metatype::*;
    let p = committed(&image(&unit(), &[("_count", 0x20), ("_tail", 0x2c), ("raw", 0x60)], &[0x20]));
    for (word, name, words, meta) in [
        (0x20, "count", 1, TYPE_INT), (0x21, "total", 2, TYPE_INT), (0x23, "ratio", 4, TYPE_FLOAT),
        (0x27, "nodes", 15, TYPE_ARRAY), (0x36, "head", 1, TYPE_PTR), (0x37, "handler", 2, TYPE_PTR),
        (0x39, "gain", 1, TYPE_UNKNOWN), (0x3a, "sum", 3, TYPE_UNKNOWN), (0x3d, "ring", 2, TYPE_UNKNOWN),
        (0x3f, "either", 2, TYPE_UNION), (0x41, "shade", 1, TYPE_INT), (0x42, "point", 2, TYPE_STRUCT),
        (0x44, "text", 1, TYPE_INT), (0x45, "table", 4, TYPE_ARRAY),
    ] {
        let (found, start, size, ty) = at(&p, word).unwrap();
        assert_eq!((found.as_str(), start, size, ty.get_metatype()), (name, word, words, meta), "{name}");
        assert!(typed(&p, word), "{name}");
    }
    assert!(at(&p, 0x49).is_none());
    // A label is still found, and one inside an object does not split it.
    assert_eq!(p.mapped_data_addresses("_count"), [data(&p, 0x20)]);
    assert_eq!(p.mapped_data_addresses("_tail"), [data(&p, 0x2c)]);
    assert_eq!(at(&p, 0x2c).unwrap().0, "nodes");
    assert_eq!((at(&p, 0x60).unwrap().0.as_str(), typed(&p, 0x60)), ("raw", false));

    let head = at(&p, 0x36).unwrap().3;
    assert_eq!(head.get_word_size(), Some(2));
    let node = at(&p, 0x27).unwrap().3.get_array_base().unwrap();
    assert_eq!(node.get_name(), "node");
    assert_eq!(fields(&node), [(0, "id".into(), 1), (1, "next".into(), 1), (3, "total".into(), 2)]);
    let mut bits = Vec::new();
    node.collect_bit_fields(0, &mut bits, 0, node.get_size());
    let bits: Vec<_> = bits.iter().map(|b| &b.bitfield).map(|b| {
        (b.name.as_str(), b.byte_offset / 2, b.byte_size / 2, b.least_sig_bit, b.num_bits, b.field_type.get_metatype())
    }).collect();
    assert_eq!(bits, [("mode", 2, 1, 0, 3, TYPE_INT), ("ready", 2, 1, 3, 1, TYPE_UINT)]);
    let handler = at(&p, 0x37).unwrap().3;
    assert_eq!((handler.get_ptr_to().unwrap().get_metatype(), handler.get_word_size()), (TYPE_CODE, Some(3)));
    let shade = at(&p, 0x41).unwrap().3;
    assert!(shade.is_enum_type() && shade.has_named_value(0xfffe));
    assert_eq!(at(&p, 0x42).unwrap().3.get_name(), "pair");
}

#[test]
fn recovered_c_names_objects_members_and_elements() {
    let mut p = committed(&image(&unit(), &[("_count", 0x20), ("_tail", 0x2c)], &[0x20, 0x27, 0x2c, 0x2a, 0x36, 0x46]));
    let mut found = Vec::new();
    for (word, prototype) in [
        (0x40, "extern int *f(void);"), (0x44, "extern struct node *f(void);"), (0x48, "extern struct node *f(void);"),
        (0x4c, "extern long *f(void);"), (0x50, "extern struct node **f(void);"), (0x54, "extern int *f(void);"),
    ] {
        let result = decompile(&mut p, word, prototype);
        let code = result.code.unwrap();
        let value = code.lines().find_map(|line| line.trim().strip_prefix("return ")).unwrap().to_string();
        found.push((value, result.globals.into_iter().map(|g| g.declaration).collect::<Vec<_>>().join("; ")));
    }
    let expected = [
        ("&count;", "int2 count"), ("nodes;", "node nodes[3]"), ("&nodes[1];", "node nodes[3]"),
        ("&nodes[0].total;", "node nodes[3]"), ("&head;", "node *head"), ("&table[1];", "int2 table[4]"),
    ].map(|(value, declaration)| (value.to_string(), declaration.to_string()));
    assert_eq!(found, expected);
}

/// The compiler takes no bank beside a fixed address, which decides the bank.
#[test]
fn a_declared_bank_is_a_note_on_the_definition() {
    let types = [
        ty(1, "", b"n\x03\x10\x82\x01\x02"), ty(2, "", b"P\x82\x01\x01"), ty(3, "", b"Z\x82\x01\x02\x01"),
    ];
    let debug = module("m", &types, &[
        symbol(true, "gain", INT, 0x04, 0x20), symbol(true, "rows", &id(3), 0x07, 0x24), global("plain", INT, 0x28),
    ]);
    let mut p = committed(&image(&debug, &[], &[0x20, 0x24, 0x28]));
    let mut declared = Vec::new();
    for (word, prototype) in [(0x40, "extern int *f(void);"), (0x44, "extern int **f(void);"), (0x48, "extern int *f(void);")] {
        declared.extend(decompile(&mut p, word, prototype).globals.into_iter().map(|g| g.declaration));
    }
    assert_eq!(declared, ["int2 gain", "int2 *rows[2]", "int2 plain"]);
    let define = |p: &mut ConsoleProgram| p.data_definitions(&Default::default(), None, &Default::default()).unwrap();
    let text = define(&mut p);
    // The one loaded word is at 0x20.
    for definition in [
        "\nint2 gain _at(0x20) = 4660; /* declared _adp */\n",
        "\nint2 *rows[2] _at(0x24); /* declared _bsp; initial value is not in the image */\n",
        "\nint2 plain _at(0x28); /* initial value is not in the image */\n",
    ] {
        assert!(text.contains(definition), "{text}");
    }
    // The caller's own declaration has no bank.
    declare(&mut p, 0x20, "uint2 gain");
    assert!(define(&mut p).contains("\nuint2 gain _at(0x20) = 0x1234;\n"));
}

#[test]
fn function_blocks_seed_only_loaded_code_and_keep_parameter_order() {
    use type_metatype::{TYPE_INT, TYPE_PTR, TYPE_UINT};
    let types = [
        ty(1, "", b"x\0\0\0\x12\x03\x06\x82\x01\x03\x10\0"),
        ty(2, "", b"n\x03\x10\x82\x01\x02"), ty(3, "", b"P\x82\x01\x02"),
        ty(4, "", b"x\0\0\0\x10\x84\xff\xff\xff\xff\0"), // absent parameter list
        ty(5, "", b"x\0\0\0\x01\x02\x10\x01\0"), // ellipsis
        ty(6, "", b"x\x81\x80\0\0\x01\0\0"), // interrupt
    ];
    let f = |kind, name, index, at, last| block(kind, name, &[vec![0, 0x82, 1, index, at]], &[last]);
    let debug = module("m", &types, &[
        f(6, "measure", 1, 0x40, 0x43), f(4, "unlisted", 4, 0x44, 0x47),
        f(4, "print", 5, 0x48, 0x4b), f(4, "irq", 6, 0x4c, 0x4f),
        f(4, "overlay", 1, 0x50, 0x53), f(6, "other", 4, 0x50, 0x53),
        f(4, "empty", 1, 0x42, 0x41), f(4, "absent", 1, 0x54, 0x57),
    ]);
    let p = readable(&image(&debug, &[], &[0x20; 5]));
    let entries = p.function_entries_canonical();
    let names: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.addr.get_offset())).collect();
    assert_eq!(names, [("measure", 0xc0), ("unlisted", 0xcc), ("print", 0xd8), ("irq", 0xe4), ("overlay", 0xf0)]);
    let proto = p.pending_prototype("measure").unwrap();
    assert_eq!(proto.outtype.as_ref().unwrap().get_metatype(), TYPE_UINT);
    let args: Vec<_> = proto.intypes.iter().map(|ty| (ty.get_metatype(), ty.get_size())).collect();
    assert_eq!(args, [(TYPE_INT, 4), (TYPE_PTR, 2), (TYPE_INT, 2)]);
    for name in ["unlisted", "print", "irq", "overlay"] {
        assert!(p.pending_prototype(name).is_none(), "{name}");
    }
}

fn routine(kind: u8, name: &str, index: u8, start: u8) -> Vec<u8> {
    block(kind, name, &[vec![0, 0x82, 1, index, start]], &[start + 3])
}

#[test]
fn public_entries_and_objects_take_their_names_before_statics() {
    let types = [ty(1, "", b"x\0\0\0\x10\0\0")];
    for (public, private) in [(0x40, 0x44), (0x44, 0x40)] {
        let debug = [
            module("local", &types, &[
                routine(6, "tick", 1, private), routine(6, "total", 1, 0x48), routine(6, "alias", 1, 0x4c),
            ]),
            module("exported", &types, &[
                routine(4, "tick", 1, public), global("total", INT, 0x20), routine(4, "entry", 1, 0x4c),
            ]),
        ].concat();
        let p = readable(&image(&debug, &[], &[0x20; 4]));
        let entries = p.function_entries_canonical();
        let word = |name: &str| entries.iter().find(|e| e.name == name).unwrap().addr.get_offset() / 3;
        assert_eq!(word("tick"), u64::from(public));
        assert_eq!(word(&format!("tick_{private:x}")), u64::from(private));
        assert_eq!((word("total_48"), word("entry")), (0x48, 0x4c));
        assert_eq!(names(&p, &[0x20]), ["total"]);
    }
}

#[test]
fn shared_lists_below_the_truncation_boundary_remain_complete() {
    let list = |count: u8| {
        let mut body = vec![b'x', 0, 0, 0, 0x10, count, 0x06];
        body.extend(vec![0x10; usize::from(count - 1)]);
        body.push(0);
        ty(count, "", &body)
    };
    let debug = module("limits", &[list(49), list(50)], &[
        routine(4, "first", 49, 0x40), routine(4, "next", 49, 0x44), routine(4, "cut", 50, 0x48),
    ]);
    let p = readable(&image(&debug, &[], &[0x20; 3]));
    for name in ["first", "next"] {
        let proto = p.pending_prototype(name).unwrap();
        assert_eq!(proto.name, name);
        assert_eq!((proto.intypes.len(), proto.intypes[0].get_size(), proto.intypes[48].get_size()), (49, 4, 2));
    }
    assert!(p.pending_prototype("cut").is_none());
}

#[test]
fn the_host_can_declare_a_function_by_its_linker_name_before_discovery() {
    // An explicit signature wins over int mix(int) and fills in int mix().
    for list in [&b"x\0\0\0\x10\x01\x10\0"[..], b"x\0\0\0\x10\x84\xff\xff\xff\xff\0"] {
        let debug = module("m", &[ty(1, "", list)], &[routine(4, "mix", 1, 0x40)]);
        let mut p = load(&labeled_image(&debug, 0x81, &[("_mix", 0x40)], &[0x20]));
        let (addr_size, word_size) = p.arch().data_org();
        let mut host = None;
        parse_c("extern long _mix(void);", p.arch().types(), DataOrg { addr_size, word_size }, &[], |proto, _| {
            host = Some(proto);
            Ok(())
        }).unwrap();
        p.set_pending_prototype("_mix", host.unwrap());
        p.commit_pending_analysis().unwrap();
        for spelling in ["mix", "_mix"] {
            let pieces = p.pending_prototype(spelling).unwrap();
            assert_eq!(pieces.outtype.as_ref().unwrap().get_size(), 4);
            assert!(pieces.intypes.is_empty());
        }
    }
}

#[test]
fn statics_and_types_of_equal_modules_stay_apart() {
    let record = |first: &[u8], second: &[u8]| ty(1, "state", &[b"S\x03", first, second].concat());
    let narrow_first = || record(b"\x01a\x10\x00", b"\x01b\x06\x01");
    let wide_first = record(b"\x01b\x06\x00", b"\x01a\x10\x02");
    let function = block(4, "tick", &[vec![0, 0x10, 0x40], local("state", INT, 0x30)], &[0x41]);
    let debug = [
        module("m", &[narrow_first()], &[local("state", &id(1), 0x20), local("only", INT, 0x23)]),
        module("m", &[wide_first], &[local("state", &id(1), 0x24), function]),
        module("n", &[narrow_first()], &[global("shared", &id(1), 0x28)]),
        module("n", &[], &[global("int", INT, 0x2c), local("_mark", INT, 0x2d)]),
    ].concat();
    let p = committed(&image(&debug, &[("_mark", 0x2e)], &[0x20]));
    assert_eq!(names(&p, &[0x20, 0x23, 0x24, 0x30, 0x28, 0x2c, 0x2d, 0x2e]),
        ["m_state", "only", "m_state_24", "tick_state", "shared", "int_2c", "n__mark", "_mark"]);
    assert!(!typed(&p, 0x2e));
    let (a, b, shared) = (at(&p, 0x20).unwrap().3, at(&p, 0x24).unwrap().3, at(&p, 0x28).unwrap().3);
    assert_eq!(fields(&a), [(0, "a".into(), 1), (1, "b".into(), 2)]);
    assert_eq!(fields(&b), [(0, "b".into(), 2), (2, "a".into(), 1)]);
    assert_ne!(a.get_name(), b.get_name());
    assert!(Rc::ptr_eq(&a, &shared));
}

/// C89 names that later C, GNU C or the exported header give a meaning.
#[test]
fn keywords_and_macros_do_not_name_anything() {
    let types = [
        ty(1, "bool", b"S\x02\x04bool\x82\x01\x02\x00\x04NULL\x82\x01\x02\x03\x03asm\x10\x01"),
        ty(2, "", b"g\x01\x03"),
        ty(3, "mode", b"N\x04NULL\x00"),
        ty(4, "flags", b"N\x04GOOD\x01\x04WELL\x01"),
        ty(5, "again", b"N\x04GOOD\x02"),
    ];
    let p = committed(&image(&module("m", &types, &[
        global("true", &id(1), 0x20), global("nullptr", INT, 0x22), global("a", &id(3), 0x23),
        global("b", &id(4), 0x24), global("c", &id(5), 0x25),
    ]), &[], &[0x20]));
    assert_eq!(names(&p, &[0x20, 0x22]), ["true_20", "nullptr_22"]);
    let record = at(&p, 0x20).unwrap().3;
    assert_eq!((record.get_name(), fields(&record)), ("bool_1", vec![(1, "asm_".into(), 1)]));
    let mut bits = Vec::new();
    record.collect_bit_fields(0, &mut bits, 0, record.get_size());
    assert_eq!(bits.iter().map(|b| b.bitfield.name.as_str()).collect::<Vec<_>>(), ["bool_", "NULL_"]);
    // An enumeration whose constants would clash is its integer.
    let enums = [0x23, 0x24, 0x25].map(|word| at(&p, word).unwrap().3.is_enum_type());
    assert_eq!(enums, [false, true, false]);
}

#[test]
fn like_records_need_like_references() {
    // `struct link { T *to; }`, with `to` through type 0x102.
    let link = |target: &[u8], place: Option<[u8; 2]>| {
        let mut types = vec![ty(3, "link", b"S\x01\x02to\x82\x01\x02\x00")];
        if let Some(class) = place {
            types.push(ty(1, "", &[&b"n\x03"[..], target, &[0x82], &class].concat()));
        }
        let target = if place.is_some() { &id(1) } else { target };
        types.push(ty(2, "", &[&b"P"[..], target].concat()));
        types
    };
    let missing = id(0x70);
    let debug: Vec<u8> = [
        link(&missing, Some([1, 2])), link(&missing, Some([1, 2])), // the same, whatever it is
        link(INT, Some([1, 2])),                                    // a known target
        link(INT, Some([0x11, 2])),                                 // circular: two words, too long
        link(INT, None),                                            // no space
        link(INT, Some([1, 2])),
    ].iter().enumerate()
        .flat_map(|(n, types)| module("m", types, &[global(&format!("v{n}"), &id(3), 0x20 + n as u16)])).collect();
    let p = committed(&image(&debug, &[], &[0x20]));
    let ty = |n: u64| at(&p, 0x20 + n).map(|symbol| symbol.3);
    assert!(Rc::ptr_eq(&ty(0).unwrap(), &ty(1).unwrap()));
    assert!(Rc::ptr_eq(&ty(2).unwrap(), &ty(5).unwrap()));
    assert_ne!(ty(0).unwrap().get_name(), ty(2).unwrap().get_name());
    let target = |n| ty(n).unwrap().get_field(0).unwrap().field_type.get_ptr_to().unwrap().get_metatype();
    assert_eq!((target(0), target(2)), (type_metatype::TYPE_VOID, type_metatype::TYPE_INT));
    // A bad record of the same name neither builds nor spoils the good ones.
    assert!(ty(3).is_none() && ty(4).is_none());
}

#[test]
fn overlapping_declarations_leave_the_labels() {
    let array = || ty(7, "", b"Z\x10\x03");
    let debug = [
        module("a", &[array()], &[local("whole", &id(7), 0x20), global("clear", INT, 0x24), global("twice", LONG, 0x26)]),
        module("b", &[array()], &[local("part", LONG, 0x22), global("twice", LONG, 0x26)]),
        // The extent is unknown, but not the first word.
        module("c", &[], &[local("wide", LONG, 0x2a), local("vague", &[0x01], 0x2b)]),
    ].concat();
    let p = committed(&image(&debug, &[("_whole", 0x20), ("_part", 0x22), ("_wide", 0x2a)], &[0x20]));
    for (word, name) in [(0x20, "_whole"), (0x22, "_part"), (0x2a, "_wide")] {
        let (found, _, words, _) = at(&p, word).unwrap();
        assert_eq!((found.as_str(), words, typed(&p, word)), (name, 1, false));
    }
    assert!(at(&p, 0x21).is_none() && at(&p, 0x2b).is_none());
    assert_eq!(names(&p, &[0x24, 0x26, 0x27]), ["clear", "twice", "twice"]);
}

#[test]
fn unsupported_declarations_cost_only_themselves() {
    let types = [
        ty(1, "", b"Z\x10\x84\xff\xff\xff\xff"),            // int a[]
        ty(2, "", b"P\x10"),                                // no pointer space
        ty(3, "", b"n\x03\x10\x82\x01\x08"),                // EXT
        ty(4, "", b"P\x82\x01\x03"),
        ty(5, "outside", b"S\x02\x01a\x10\x00\x01b\x06\x01"),
        ty(6, "shared", b"S\x02\x01a\x06\x00\x01b\x10\x01"),
        ty(7, "itself", b"S\x02\x01a\x82\x01\x07\x00"),
        ty(8, "loop", b"T\x82\x01\x08"),
        ty(9, "", b"Z\x82\x01\x0a\x83\x01\x00\x00"),
        ty(10, "", b"Z\x10\x83\x01\x00\x00"),
        ty(11, "", b"g\x01\x04"),
        ty(12, "overlay", b"U\x01\x01a\x82\x01\x0b\x00\x01b\x10\x00"),
        ty(13, "", b"n\x03\x82\x01\x05\x82\x01\x02"),
        ty(14, "", b"P\x82\x01\x0d"),
    ];
    let mut body: Vec<_> = [&[0x01][..], &[0x00], &id(1), &id(2), &id(4), &id(5), &id(6), &id(7), &id(8), &id(9),
        &id(12), &id(0x7f)].iter().enumerate()
        .map(|(n, ty)| global(&format!("bad{n}"), ty, 0x20 + 2 * n as u16)).collect();
    let unsupported = body.len() as u64;
    body.extend([
        symbol(true, "end", LONG, DATA, 0xffff),
        symbol(true, "coefficient", INT, 0x81, 0x50),
        symbol(true, "device", INT, 8, 0x50),
        global("fine", INT, 0x52),
        global("opaque", &id(14), 0x53),
    ]);
    let p = committed(&image(&module("m", &types, &body), &[("_bad0", 0x20)], &[0x20]));
    assert_eq!((at(&p, 0x20).unwrap().0.as_str(), typed(&p, 0x20)), ("_bad0", false));
    for n in 1..unsupported {
        assert!(at(&p, 0x20 + 2 * n).is_none(), "{n}: {:?}", names(&p, &[0x20 + 2 * n]));
    }
    assert!(at(&p, 0xffff).is_none() && at(&p, 0x50).is_none());
    assert_eq!(names(&p, &[0x52, 0x53]), ["fine", "opaque"]);
    // The pointer is one word whatever its record is.
    let to = at(&p, 0x53).unwrap().3.get_ptr_to().unwrap();
    assert!(to.is_incomplete() && to.get_name() == "outside");
}

#[test]
fn a_broken_debug_part_keeps_the_image() {
    let mut broken = unit();
    broken.pop();
    for debug in [&b"\xff"[..], &broken] {
        let p = committed(&image(debug, &[("_count", 0x20)], &[0x20]));
        assert_eq!((at(&p, 0x20).unwrap().0.as_str(), typed(&p, 0x20)), ("_count", false));
        assert_eq!(p.read_bytes_at(&data(&p, 0x20), 2).unwrap(), [0x34, 0x12]);
        assert!(at(&p, 0x27).is_none());
    }
}

#[test]
fn what_the_caller_maps_or_changes_stays() {
    let mut p = load(&image(&unit(), &[], &[0x20]));
    let place = data(&p, 0x2c);
    let elsewhere = data(&p, 0x70);
    let int = p.arch().types().get_base(2, type_metatype::TYPE_INT).unwrap();
    let invalid = Address::new_invalid();
    let db = &mut p.arch_mut().symboltab;
    let scope = db.get_global_scope().unwrap();
    db.add_symbol_mapped(scope, "mine", Rc::clone(&int), &place, &invalid).unwrap();
    db.add_symbol_mapped(scope, "count", Rc::clone(&int), &elsewhere, &invalid).unwrap();
    p.commit_pending_analysis().unwrap();
    assert_eq!(names(&p, &[0x27, 0x2c, 0x20, 0x70, 0x21]), ["", "mine", "", "count", "total"]);

    p.commit_pending_analysis().unwrap();
    assert_eq!(names(&p, &[0x21]), ["total"]);
}

fn try_declare(p: &mut ConsoleProgram, word: u64, decl: &str) -> &'static str {
    p.set_assertions(vec![Directive {
        raw: decl.into(),
        body: Body::Data { addr: word, space: Some("DATA".into()), decl: decl.into() },
    }]);
    apply_program_scoped(p);
    p.assertion_outcomes()[0].status
}

fn declare(p: &mut ConsoleProgram, word: u64, decl: &str) {
    assert_eq!(try_declare(p, word, decl), "applied", "{decl}");
}

/// Each word's symbol, its first word, size and type name, and whether it is typed.
fn snapshot(p: &ConsoleProgram) -> Vec<Option<(String, u64, i32, String, bool)>> {
    (0..0x80).map(|word| {
        at(p, word).map(|(name, first, size, ty)| (name, first, size, ty.get_name().to_string(), typed(p, word)))
    }).collect()
}

#[test]
fn a_refused_caller_declaration_changes_nothing() {
    let mut p = committed(&image(&unit(), &[("_count", 0x20), ("_tail", 0x2c), ("raw", 0x60)], &[0x20]));
    p.arch().types().get_type_struct("hollow").unwrap();
    let before = snapshot(&p);
    // At the start of an object, inside one, on a label and on nothing: past
    // the end of DATA, then without a size.
    for word in [0x20, 0x2c, 0x60, 0x70] {
        for decl in ["int x[65536]", "hollow x"] {
            assert_eq!(try_declare(&mut p, word, decl), "rejected", "{word:#x} {decl}");
            assert_eq!(snapshot(&p), before, "{word:#x} {decl}");
        }
    }
    // The last word is not past the end.
    declare(&mut p, 0x7f, "int x[65409]");
    assert_eq!(at(&p, 0xffff).unwrap().0, "x");
}

#[test]
fn shrinking_before_commit_leaves_the_freed_object_to_the_debug_part() {
    let mut p = load(&image(&unit(), &[("_total", 0x21)], &[0x20]));
    declare(&mut p, 0x20, "long mine");
    declare(&mut p, 0x20, "int mine");
    p.commit_pending_analysis().unwrap();
    assert_eq!(names(&p, &[0x20, 0x21]), ["mine", "total"]);
    assert!(typed(&p, 0x21));
}

#[test]
fn a_caller_declaration_covers_the_labels_in_it() {
    let labels = [("_nodes", 0x27), ("_tail", 0x2d), ("raw", 0x60), ("next", 0x61)];
    let mut p = committed(&image(&unit(), &labels, &[0x20]));
    declare(&mut p, 0x2c, "int mine");
    assert_eq!(names(&p, &[0x27, 0x2c, 0x2d]), ["_nodes", "mine", "_tail"]);
    declare(&mut p, 0x2c, "long mine");
    assert_eq!(names(&p, &[0x27, 0x2c, 0x2d]), ["_nodes", "mine", "mine"]);
    declare(&mut p, 0x2c, "int mine");
    assert_eq!(names(&p, &[0x27, 0x2c, 0x2d]), ["_nodes", "mine", "_tail"]);
    assert!(!typed(&p, 0x2d));
    // The caller's own symbol inside a later one stays, even on a label.
    declare(&mut p, 0x61, "int own");
    declare(&mut p, 0x60, "int wide[3]");
    assert_eq!(names(&p, &[0x60, 0x61, 0x62]), ["wide", "own", "wide"]);
    assert_eq!(p.mapped_data_addresses("next"), [data(&p, 0x61)]);
}

#[test]
fn a_caller_declaration_replaces_the_objects_it_touches() {
    let labels = [("_nodes", 0x27), ("_tail", 0x2c), ("_last", 0x31), ("_total", 0x21)];
    // Inside `nodes`, whose other labels return.
    let mut p = committed(&image(&unit(), &labels, &[0x20]));
    declare(&mut p, 0x2c, "int mine");
    assert_eq!(names(&p, &[0x26, 0x27, 0x28, 0x2c, 0x2d, 0x31, 0x36]),
        ["ratio", "_nodes", "", "mine", "", "_last", "head"]);
    assert!(typed(&p, 0x2c) && !typed(&p, 0x27));
    // A second one replaces the caller's own, not a neighbour.
    declare(&mut p, 0x2c, "long mine");
    assert_eq!(names(&p, &[0x27, 0x2c, 0x2d, 0x2e, 0x36]), ["_nodes", "mine", "mine", "", "head"]);
    // At the start of an object, and over the end of one and the start of the next.
    declare(&mut p, 0x21, "int low");
    declare(&mut p, 0x36, "int both[2]");
    assert_eq!(names(&p, &[0x20, 0x21, 0x22, 0x23, 0x36, 0x37, 0x38, 0x39]),
        ["count", "low", "", "ratio", "both", "both", "", "gain"]);
    // The same numbers in another memory touch nothing.
    p.set_assertions(vec![Directive {
        raw: "code".into(), body: Body::Data { addr: 0x41, space: Some("CODE".into()), decl: "int code_word".into() },
    }]);
    apply_program_scoped(&mut p);
    assert_eq!(names(&p, &[0x45]), ["table"]);
}

/// `size` linked records alike in all but `size`: placed, pointer, struct.
fn ring(size: u16) -> Vec<Vec<u8>> {
    (0..size).flat_map(|n| {
        let first = 0x100 + 3 * n;
        let next = 0x100 + 3 * ((n + 1) % size) + 2;
        [
            wide_ty(first, "", &[&b"n\x03"[..], &wide_id(next), &[0x82, 1, DATA]].concat()),
            wide_ty(first + 1, "", &[&b"P"[..], &wide_id(first)].concat()),
            wide_ty(first + 2, "ring", &[&b"S\x01\x04next"[..], &wide_id(first + 1), &[0]].concat()),
        ]
    }).collect()
}

fn rings(a: u16, b: u16) -> ConsoleProgram {
    let debug = [
        module("a", &ring(a), &[global("a", &id(2), 0x20)]),
        module("b", &ring(b), &[global("b", &id(2), 0x21)]),
    ].concat();
    readable(&image(&debug, &[("_a", 0x20)], &[0x20]))
}

#[test]
fn comparing_types_is_bounded() {
    let p = rings(7, 8);
    assert!(Rc::ptr_eq(&at(&p, 0x20).unwrap().3, &at(&p, 0x21).unwrap().3));
    // The pairs of two like rings of coprime lengths are their product.
    let p = rings(1500, 1501);
    assert_eq!((names(&p, &[0x20, 0x21]), typed(&p, 0x20)), (vec!["_a".to_string(), String::new()], false));
    assert!(p.arch().types().find_by_name("ring").unwrap().is_none(), "no type is left behind");
}

/// A union with a pointer to each of `count` unlike records.
fn unlike_types(count: u16, name: impl Fn(u16) -> String) -> Vec<Vec<u8>> {
    let types: Vec<_> = (0..count).map(|n| {
        let [high, low] = (n + 1).to_be_bytes();
        wide_ty(0x100 + n, &name(n), &[b'S', 0x82, high, low, 1, b'x', 0x10, 0])
    }).collect();
    // One object holds them all: a union of pointers to each.
    let pointers: Vec<_> = (0..count).flat_map(|n| [
        wide_ty(0x3000 + 2 * n, "", &[&b"n\x03"[..], &wide_id(0x100 + n), &[0x82, 1, DATA]].concat()),
        wide_ty(0x3001 + 2 * n, "", &[&b"P"[..], &wide_id(0x3000 + 2 * n)].concat()),
    ]).collect();
    let mut all = b"U\x01".to_vec();
    for n in 0..count {
        all.extend(text(&format!("m{n}")));
        all.extend(wide_id(0x3001 + 2 * n));
        all.push(0);
    }
    [types, pointers, vec![wide_ty(0x7000, "all", &all)]].concat()
}

#[test]
fn excess_argument_types_leave_the_entry_and_the_data() {
    let mut types = unlike_types(4100, |n| format!("s{n}"));
    types.extend([
        wide_ty(0x7003, "", b"x\0\0\0\x10\x01\x82\x70\x02\0"),
        wide_ty(0x7001, "", b"n\x03\x82\x70\x00\x82\x01\x02"),
        wide_ty(0x7002, "", b"P\x82\x70\x01"),
    ]);
    let debug = module("m", &types, &[global("total", INT, 0x20), block(4, "use_all", &[vec![0, 0x82, 0x70, 3, 0x40]], &[0x43])]);
    let p = readable(&image(&debug, &[("_total", 0x20)], &[0x20]));
    assert_eq!(names(&p, &[0x20]), ["total"]);
    assert!(typed(&p, 0x20));
    assert_eq!(p.function_entries_canonical()[0].name, "use_all");
    assert!(p.pending_prototype("use_all").is_none());
    assert!(p.arch().types().find_by_name("s0").unwrap().is_none());
}

fn unlike(count: u16, name: impl Fn(u16) -> String) -> ConsoleProgram {
    let types = unlike_types(count, name);
    readable(&image(&module("m", &types, &[global("all", &wide_id(0x7000), 0x20)]), &[("_all", 0x20)], &[0x20]))
}

#[test]
fn named_types_are_bounded() {
    let p = unlike(300, |_| "s".into());
    assert_eq!(names(&p, &[0x20]), ["all"]);
    let record = |name: &str| p.arch().types().find_by_name(name).unwrap().map(|ty| ty.get_size());
    assert_eq!((record("s"), record("s_1"), record("s_299"), record("s_300")), (Some(2), Some(4), Some(600), None));
    // Too many to compare, then too many to add.
    for name in [(|_| "s".into()) as fn(u16) -> String, |n| format!("s{n}")] {
        let p = unlike(4100, name);
        assert_eq!((names(&p, &[0x20]), typed(&p, 0x20)), (vec!["_all".to_string()], false));
        assert!(p.arch().types().find_by_name("s").unwrap().is_none());
        assert!(p.arch().types().find_by_name("s0").unwrap().is_none());
    }
}

#[test]
fn long_names_are_cut_and_stay_apart() {
    let long = "m".repeat(100_000);
    let debug = [
        module(&long, &[ty(1, &long, b"S\x01\x01x\x10\x00")], &[local("state", INT, 0x20), local("state", &id(1), 0x21)]),
        module(&long, &[], &[local("state", INT, 0x22)]),
    ].concat();
    let p = committed(&image(&debug, &[], &[0x20]));
    let prefix = "m".repeat(256);
    assert_eq!(names(&p, &[0x20, 0x21, 0x22]),
        [format!("{prefix}_state"), format!("{prefix}_state_21"), format!("{prefix}_state_22")]);
    assert_eq!(at(&p, 0x21).unwrap().3.get_name(), prefix);
}

/// Record 0 holds record 1 and so on: whether an object has a type depends on
/// what it holds, not on what was built before it.
#[test]
fn nesting_limits_do_not_depend_on_order() {
    let chain: Vec<_> = (0..70u8).map(|n| {
        let held = if n == 69 { INT.to_vec() } else { id(n + 1).to_vec() };
        ty(n, &format!("level{n}"), &[&b"S\x01\x01x"[..], &held, &[0]].concat())
    }).collect();
    // `level5` holds 64 records.
    let objects = [("a", 0), ("b", 4), ("c", 5), ("d", 69)];
    for reversed in [false, true] {
        let mut body: Vec<_> = objects.iter().enumerate()
            .map(|(n, &(name, level))| global(name, &id(level), 0x20 + if reversed { 3 - n } else { n } as u16)).collect();
        if reversed {
            body.reverse();
        }
        let p = committed(&image(&module("m", &chain, &body), &[], &[0x20]));
        let mut found = names(&p, &[0x20, 0x21, 0x22, 0x23]);
        if reversed {
            found.reverse();
        }
        assert_eq!(found, ["", "", "c", "d"], "reversed: {reversed}");
    }
}

/// `struct s { struct t (*many)[3]; }; struct t { struct s one; };`
#[test]
fn a_pointer_to_an_array_needs_the_layout_of_its_elements() {
    let types = [
        ty(1, "s", b"S\x01\x04many\x82\x01\x04\x00"),
        ty(2, "t", b"S\x01\x03one\x82\x01\x01\x00"),
        ty(3, "", b"n\x03\x82\x01\x05\x82\x01\x02"),
        ty(4, "", b"P\x82\x01\x03"),
        ty(5, "", b"Z\x82\x01\x02\x02"),
    ];
    let p = committed(&image(&module("m", &types, &[
        global("a", &id(1), 0x20), global("b", &id(2), 0x21), global("c", &id(4), 0x22),
    ]), &[], &[0x20]));
    assert_eq!(names(&p, &[0x20, 0x21, 0x22]), ["a", "b", "c"]);
    let member = at(&p, 0x20).unwrap().3.get_field(0).unwrap().field_type.clone();
    assert_eq!((member.get_size(), member.get_ptr_to().unwrap().get_metatype()), (2, type_metatype::TYPE_VOID));
    let array = at(&p, 0x22).unwrap().3.get_ptr_to().unwrap();
    assert_eq!((array.num_elements(), array.get_array_base().unwrap().get_name()), (Some(3), "t"));
}

/// `count` variables of one name and address, the first of type 0x100 and the
/// others of type 0x101, beside an object of their own module.
fn crowd(types: &[Vec<u8>], count: usize) -> ConsoleProgram {
    let mut body = vec![global("clear", INT, 0x30), global("v", &id(0), 0x20)];
    body.resize(count + 1, global("v", &id(1), 0x20));
    let types = [types, &[ty(9, "tag", b"S\x01\x01x\x10\x00")]].concat();
    body.push(global("record", &id(9), 0x31));
    readable(&image(&module("m", &types, &body), &[("_v", 0x20), ("_clear", 0x30)], &[0x20]))
}

fn assert_ignored(p: &ConsoleProgram, what: &str, tag: &str) {
    assert_eq!((names(p, &[0x30, 0x31]), typed(p, 0x30)), (vec!["_clear".to_string(), String::new()], false), "{what}");
    assert!(p.arch().types().find_by_name(tag).unwrap().is_none(), "{what}");
}

/// Two types that differ only at the end, compared for each of many variables.
#[test]
fn comparing_long_declarations_is_bounded() {
    let constants = |last: u8| {
        let mut body = b"N".to_vec();
        for n in 0..2000 {
            body.extend(text(&format!("c{n}")));
            body.push(if n == 1999 { last } else { 0 });
        }
        body
    };
    let parameters = |last: u8| [&b"x\x00\x00\x00\x10\x82\x07\xd0"[..], &[0x10; 1999], &[last, 0]].concat();
    let long = |last: &str| "t".repeat(100_000) + last;
    for (what, types, many) in [
        ("constants", [ty(0, "e", &constants(0)), ty(1, "e", &constants(1))], 2000),
        ("parameters", [ty(0, "", &parameters(0x10)), ty(1, "", &parameters(0x06))], 2000),
        ("typedefs", [ty(0, &long("a"), b"T\x10"), ty(1, &long("b"), b"T\x10")], 300),
    ] {
        let p = crowd(&types, 3);
        assert_eq!(names(&p, &[0x20, 0x30, 0x31]), ["_v", "clear", "record"], "{what}");
        assert_ignored(&crowd(&types, many), what, "tag");
    }
}

/// One name record can serve any number of variables.
#[test]
fn a_long_name_is_paid_for_by_each_variable() {
    let name = "n".repeat(100_000);
    let first = global(&name, INT, 0x20);
    let again = first[2 + text(&name).len()..].to_vec();
    for (count, ignored) in [(3, false), (300, true)] {
        let mut body = vec![global("clear", INT, 0x30), global("record", &id(9), 0x31), first.clone()];
        body.resize(count + 2, again.clone());
        let types = [ty(9, "tag", b"S\x01\x01x\x10\x00")];
        let p = readable(&image(&module("m", &types, &body), &[("_clear", 0x30)], &[0x20]));
        if ignored {
            assert_ignored(&p, "name", "tag");
        } else {
            assert_eq!(names(&p, &[0x20, 0x30, 0x31]), ["n".repeat(256), "clear".into(), "record".into()]);
        }
    }
}

#[test]
fn nested_pointers_share_the_typedef_depth_limit() {
    for (aliases, opaque) in [(62, false), (63, true)] {
        // Two pointers separated by one typedef, then the rest of the chain.
        let mut types = vec![
            ty(0, "", b"P\x82\x01\x01"),
            ty(1, "", b"n\x03\x82\x01\x02\x82\x01\x02"),
            ty(2, "inner", b"T\x82\x01\x03"),
            ty(3, "", b"P\x82\x01\x04"),
            ty(4, "", b"n\x03\x82\x02\x00\x82\x01\x02"),
        ];
        for n in 1..aliases {
            let to = if n + 1 == aliases { INT.to_vec() } else { wide_id(0x200 + n).to_vec() };
            types.push(wide_ty(0x200 + n - 1, "number", &[&b"T"[..], &to].concat()));
        }
        let p = readable(&image(&module("m", &types, &[global("ptr", &id(0), 0x20)]), &[], &[0x20]));
        let outer = at(&p, 0x20).unwrap().3;
        let inner = outer.get_ptr_to().unwrap();
        let target = inner.get_ptr_to().unwrap();
        assert_eq!(target.get_metatype() == type_metatype::TYPE_VOID, opaque);
    }
}

/// `int x[1][1]..[1]`, as an object and as each member of a union.
#[test]
fn deep_arrays_are_bounded_by_depth_and_by_use() {
    let program = |levels: u16, members: u16| {
        let mut types: Vec<_> = (0..levels).map(|n| {
            let element = if n + 1 == levels { INT.to_vec() } else { wide_id(0x201 + n).to_vec() };
            wide_ty(0x200 + n, "", &[&b"Z"[..], &element, &[0]].concat())
        }).collect();
        let mut body = b"U\x01".to_vec();
        for n in 0..members {
            body.extend(text(&format!("m{n}")));
            body.extend(wide_id(0x200));
            body.push(0);
        }
        types.push(ty(0, "tag", &body));
        types.push(ty(1, "", b"n\x03\x82\x01\x00\x82\x01\x02"));
        types.push(ty(2, "", b"P\x82\x01\x01"));
        readable(&image(&module("m", &types, &[
            global("clear", INT, 0x30), global("array", &wide_id(0x200), 0x31), global("either", &id(0), 0x32),
            global("to", &id(2), 0x33),
        ]), &[("_clear", 0x30)], &[0x20]))
    };
    for members in [1, 1000] {
        let p = program(64, members);
        assert_eq!(names(&p, &[0x30, 0x31, 0x32, 0x33]), ["clear", "array", "either", "to"], "{members}");
        assert_eq!(at(&p, 0x32).unwrap().3.num_depend(), i32::from(members));
    }
    // One level more costs only what has it. The pointer keeps its width.
    let p = program(65, 1);
    assert_eq!(names(&p, &[0x30, 0x31, 0x32, 0x33]), ["clear", "", "", "to"]);
    // Used often enough, 64 levels are too much for the whole image.
    assert_ignored(&program(64, 21_000), "members", "tag");
}
