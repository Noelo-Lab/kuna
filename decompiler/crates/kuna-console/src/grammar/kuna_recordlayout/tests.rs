use std::rc::Rc;

use kuna_decomp::dtype::{type_metatype as meta, Datatype, TypeFactory, TypeFactoryImpl};

use super::super::{parse_c, DataOrg};

fn factory() -> TypeFactoryImpl {
    let f = TypeFactoryImpl::new();
    f.set_default_alignment_map();
    f.set_max_basetype_size(8);
    f.set_core_type("void", 0, meta::TYPE_VOID, false).unwrap();
    f.set_core_type("char", 1, meta::TYPE_INT, true).unwrap();
    f.set_core_type("uint1", 1, meta::TYPE_UINT, false).unwrap();
    f.set_core_type("int2", 2, meta::TYPE_INT, false).unwrap();
    f.set_core_type("int4", 4, meta::TYPE_INT, false).unwrap();
    f.set_core_type("uint4", 4, meta::TYPE_UINT, false).unwrap();
    f.set_core_type("float8", 8, meta::TYPE_FLOAT, false).unwrap();
    f.cache_core_types().unwrap();
    f
}

fn org() -> DataOrg {
    DataOrg { addr_size: 4, word_size: 1 }
}

fn parse(f: &TypeFactoryImpl, decl: &str) -> Result<(), String> {
    parse_c(decl, f, org(), &[], |_, _| Ok(())).map_err(|e| e.explain().to_string())
}

/// `(name, offset)` of each field, the size and the alignment of `name`.
fn layout(decl: &str, name: &str) -> (Vec<(String, i32)>, i32, i32) {
    let f = factory();
    parse(&f, decl).unwrap();
    let ct: Rc<Datatype> = f.find_by_name(name).unwrap().unwrap();
    let fields = (0..).map_while(|i| ct.get_field(i).map(|fd| (fd.name.clone(), fd.offset))).collect();
    (fields, ct.get_size(), ct.get_alignment())
}

fn at(fields: &[(&str, i32)]) -> Vec<(String, i32)> {
    fields.iter().map(|(n, o)| (n.to_string(), *o)).collect()
}

#[test]
fn an_aligned_member_moves_and_the_record_rounds_up() {
    for decl in [
        "struct Item { uint1 tag; _Alignas(16) uint4 value; };",
        "struct Item { uint1 tag; uint4 value __attribute__((aligned(16))); };",
        "struct Item { uint1 tag; __attribute__((__aligned__(16))) uint4 value; };",
        "struct Item { uint1 tag; alignas(16) uint4 value; };",
    ] {
        assert_eq!(layout(decl, "Item"), (at(&[("tag", 0), ("value", 16)]), 32, 16), "{decl}");
    }
}

#[test]
fn packing_drops_padding_and_an_aligned_member_keeps_its_own() {
    for decl in [
        "struct __attribute__((packed)) hdr { char tag; int4 len; };",
        "struct hdr { char tag; int4 len; } __attribute__((__packed__));",
    ] {
        assert_eq!(layout(decl, "hdr"), (at(&[("tag", 0), ("len", 1)]), 5, 1), "{decl}");
    }
    assert_eq!(
        layout("struct m { char tag; int4 len __attribute__((packed)); int2 x; };", "m"),
        (at(&[("tag", 0), ("len", 1), ("x", 6)]), 8, 2)
    );
    assert_eq!(
        layout("struct __attribute__((packed)) p { char a; int4 b __attribute__((aligned(2))); };", "p"),
        (at(&[("a", 0), ("b", 2)]), 6, 2)
    );
    assert_eq!(
        layout("typedef struct __attribute__((packed)) { char a; int4 b; } P;", "P").1,
        5
    );
}

#[test]
fn a_record_alignment_rounds_its_size_and_a_union_takes_it_too() {
    assert_eq!(layout("struct __attribute__((aligned(8))) r { int4 a; };", "r"), (at(&[("a", 0)]), 8, 8));
    assert_eq!(layout("union __attribute__((packed)) u { char c[5]; int4 i; };", "u").1, 5);
    assert_eq!(layout("union v { char c[5]; _Alignas(8) int4 i; };", "v"), (at(&[("c", 0), ("i", 0)]), 8, 8));
}

#[test]
fn an_alignment_can_name_a_type() {
    assert_eq!(
        layout(
            "struct m { char a; _Alignas(float8) char b; char c __attribute__((__aligned__(__alignof__(int4)))); };",
            "m"
        ),
        (at(&[("a", 0), ("b", 8), ("c", 12)]), 16, 8)
    );
}

#[test]
fn a_layout_without_a_reading_is_refused() {
    let f = factory();
    for (decl, error) in [
        ("struct a { int4 x __attribute__((aligned)); };", "aligned without a value"),
        ("struct b { int4 x __attribute__((aligned(3))); };", "power of two"),
        ("struct c { int4 x : 3; int4 y; } __attribute__((packed));", "bitfields"),
        ("enum __attribute__((packed)) e { A, B };", "enum"),
        ("struct d { int4 x __attribute__((deprecated)); };", "Unsupported attribute"),
        ("typedef int4 wide __attribute__((aligned(8)));", "not to this declaration"),
        ("extern int4 f(int4 a) __attribute__((aligned(8)));", "not to this declaration"),
        ("struct m { enum { A, B } __attribute__((packed)) kind; char c; };", "enum"),
        ("typedef struct { int4 a; } wide_t __attribute__((aligned(16)));", "not to this declaration"),
    ] {
        let got = parse(&f, decl).expect_err(decl);
        assert!(got.contains(error), "{decl}: {got}");
    }
    parse(&f, "typedef int4 word __attribute__((aligned(4)));").unwrap();
    assert!(f.find_by_name("word").unwrap().is_some());
    assert!(f.find_by_name("wide_t").unwrap().is_none());
}

#[test]
fn an_alignas_after_the_brace_aligns_the_member_not_the_record() {
    assert_eq!(
        layout("struct n { struct { int4 a; } _Alignas(16) in; char c; };", "n"),
        (at(&[("in", 0), ("c", 4)]), 16, 16)
    );
}

#[test]
fn a_decoration_that_sets_no_layout_is_dropped() {
    let f = factory();
    parse(&f, "extern void take(__attribute__((aligned(8))) int4 x);").unwrap();
    parse(&f, "struct after { int4 a; };").unwrap();
    parse(&f, "struct __attribute__((packed)) after;").unwrap();
    assert_eq!(f.find_by_name("after").unwrap().unwrap().get_size(), 4);
}

#[test]
fn a_decoration_before_the_definition_is_refused() {
    let f = factory();
    for decl in [
        "struct __attribute__((packed)) fwd;",
        "union __attribute__((aligned(8))) cell;",
        "struct holder { struct __attribute__((packed)) later *p; };",
    ] {
        let got = parse(&f, decl).expect_err(decl);
        assert!(got.contains("before its definition"), "{decl}: {got}");
    }
    assert!(f.find_by_name("holder").unwrap().is_none_or(|t| t.is_incomplete()));
}

#[test]
fn gcc_preferred_alignment_of_an_array_is_refused_where_a_record_differs() {
    let f = factory();
    f.decode_alignment_map(&[(1, 1), (2, 2), (4, 4), (8, 4)]).unwrap();
    f.set_core_type("int8", 8, meta::TYPE_INT, false).unwrap();
    f.cache_core_types().unwrap();
    for decl in [
        "struct a { char c; char x __attribute__((aligned(__alignof__(int8)))); };",
        "struct b { char c; char x __attribute__((aligned(__alignof__(int8[2])))); };",
    ] {
        let got = parse(&f, decl).expect_err(decl);
        assert!(got.contains("preferred alignment"), "{decl}: {got}");
    }
    parse(&f, "struct c { char c; char x __attribute__((aligned(_Alignof(int8[2])))); };").unwrap();
    let ct: Rc<Datatype> = f.find_by_name("c").unwrap().unwrap();
    assert_eq!((ct.get_field(1).unwrap().offset, ct.get_size()), (4, 8));
}

#[test]
fn a_record_too_large_for_a_type_size_is_refused() {
    let f = factory();
    let got = parse(&f, "struct big { char b[0x7ffffff0]; char d __attribute__((aligned(268435456))); };")
        .expect_err("2 GiB");
    assert!(got.contains("larger than 2 GiB"), "{got}");
}

#[test]
fn flexible_array_members_follow_c_layout_and_variable_length() {
    assert_eq!(layout("struct pkt { int4 len; char data[]; };", "pkt"), (at(&[("len", 0), ("data", 4)]), 4, 4));
    assert_eq!(
        layout("struct pad { int4 a; char b; char data[]; };", "pad"),
        (at(&[("a", 0), ("b", 4), ("data", 5)]), 8, 4)
    );
    assert_eq!(layout("struct tail_align { char tag; int4 data[]; };", "tail_align"), (at(&[("tag", 0), ("data", 4)]), 4, 4));
    assert_eq!(layout("struct MyThing { char data[]; };", "MyThing"), (at(&[("data", 0)]), 0, 1));
    assert_eq!(
        layout("struct __attribute__((packed)) pf { char tag; int4 data[]; };", "pf"),
        (at(&[("tag", 0), ("data", 1)]), 1, 1)
    );
    assert_eq!(
        layout("struct af { char tag; char data[] __attribute__((aligned(16))); };", "af"),
        (at(&[("tag", 0), ("data", 16)]), 16, 16)
    );
    assert_eq!(
        layout("struct md { int4 n; int4 rows[][4]; };", "md"),
        (at(&[("n", 0), ("rows", 4)]), 4, 4)
    );
    assert_eq!(
        layout("struct ptrs { int4 n; void *items[]; };", "ptrs"),
        (at(&[("n", 0), ("items", 4)]), 4, 4)
    );

    let f = factory();
    parse(&f, "typedef struct { int4 len; char data[]; } Packet;").unwrap();
    let pkt = f.find_by_name("Packet").unwrap().unwrap();
    assert!(!pkt.is_incomplete());
    assert!(pkt.is_variable_length());
    let (sub, off) = pkt.get_sub_type(4).unwrap();
    assert_eq!(off, 0);
    assert_eq!(sub.unwrap().get_metatype(), meta::TYPE_ARRAY);

    parse(&f, "struct MyThing { char data[]; };").unwrap();
    let mt = f.find_by_name("MyThing").unwrap().unwrap();
    assert!(!mt.is_incomplete());
    assert!(mt.is_variable_length());
    assert_eq!(mt.get_size(), 0);
    assert!(mt.get_sub_type(0).unwrap().0.is_some());

    parse(&f, "struct bf_flex { int4 flags : 3; char data[]; };").unwrap();
    let bf = f.find_by_name("bf_flex").unwrap().unwrap();
    assert!(bf.is_variable_length());
    assert!(bf.has_bitfields());
    assert_eq!(bf.get_field(0).unwrap().offset, 1);
    assert_eq!(bf.get_size(), 4);
}

#[test]
fn invalid_flexible_array_placements_are_refused() {
    let f = factory();
    parse(&f, "struct Fwd;").unwrap();
    for decl in [
        "struct bad1 { char data[]; int4 after; };",
        "union u { int4 a; char data[]; };",
        "typedef char buf[];",
        "struct bad2 { int4 n; int4 rows[4][]; };",
        "struct bad3 { int4 n; int4 rows[][]; };",
        "struct bad4 { int4 a[] : 3; };",
        "struct bad5 { int4 n; struct Fwd data[]; };",
        "struct bad6 { int4 n; void data[]; };",
        "struct bad7 { int4 n; char data[0]; };",
    ] {
        assert!(parse(&f, decl).is_err(), "expected error for {decl}");
    }
}
