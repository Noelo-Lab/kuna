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
    ] {
        assert!(parse(&f, decl).is_err(), "expected error for {decl}");
    }
    for (decl, error) in [
        ("struct bad7 { char data[0]; int4 after; };", "must be a struct's last member"),
        ("struct bad8 { int4 n; char data[]; char tail; };", "must be a struct's last member"),
        ("union bad9 { int4 a; char data[0]; };", "cannot be in a union"),
        ("struct __attribute__((packed)) bad10 { char data[0]; int4 after; };", "must be a struct's last member"),
    ] {
        let got = parse(&f, decl).expect_err(decl);
        assert!(got.contains(error), "{decl}: {got}");
    }
}

/// Sizes, alignments and offsets below are what gcc 11 and clang 14 print for
/// the same declarations on x86-64 (`int8` as `long long`, `float8` as
/// `double`, `__declspec` with `-fms-extensions`); the two agree on each.
#[test]
fn a_zero_length_array_is_a_flexible_array_member() {
    for (decl, name, fields, size, align) in [
        ("struct z0 { int4 n; char data[0]; };", "z0", &[("n", 0), ("data", 4)][..], 4, 4),
        ("struct z0d { char n; float8 data[0]; };", "z0d", &[("n", 0), ("data", 8)][..], 8, 8),
        ("struct z0a { char n; int4 data[0][3]; };", "z0a", &[("n", 0), ("data", 4)][..], 4, 4),
        ("struct __attribute__((packed)) z0p { char n; int4 data[0]; };", "z0p", &[("n", 0), ("data", 1)][..], 1, 1),
        ("struct z0al { char n; int2 data[0] __attribute__((aligned(8))); };", "z0al", &[("n", 0), ("data", 8)][..], 8, 8),
    ] {
        assert_eq!(layout(decl, name), (at(fields), size, align), "{decl}");
    }
    let f = factory();
    parse(&f, "typedef struct { int4 len; char data[0]; } Zero;").unwrap();
    let zero = f.find_by_name("Zero").unwrap().unwrap();
    assert!(zero.is_variable_length());
    assert_eq!(zero.get_size(), 4);
}

#[test]
fn a_pragma_pack_caps_member_alignment_as_gcc_and_clang_do() {
    for (decl, name, fields, size, align) in [
        ("_Pragma(\"pack(1)\") struct pp1 { char a; int4 b; int2 c; };", "pp1", &[("a", 0), ("b", 1), ("c", 5)][..], 7, 1),
        (
            "_Pragma(\"pack(2)\") struct pq2 { char a; int4 b; float8 c; char d; };",
            "pq2",
            &[("a", 0), ("b", 2), ("c", 6), ("d", 14)][..],
            16,
            2,
        ),
        (
            "_Pragma(\"pack(push, 4)\") struct pr4 { char a; float8 b; float8 c; char d; };",
            "pr4",
            &[("a", 0), ("b", 4), ("c", 12), ("d", 20)][..],
            24,
            4,
        ),
        ("_Pragma( \"pack( 8 )\" ) struct pe8 { char a; float8 b; };", "pe8", &[("a", 0), ("b", 8)][..], 16, 8),
        (
            "_Pragma(\"pack(2)\") struct __attribute__((aligned(16))) pb2 { char a; int4 b; };",
            "pb2",
            &[("a", 0), ("b", 2)][..],
            16,
            16,
        ),
        (
            "_Pragma(\"pack(2)\") struct pd2 { char a; struct pd2in { float8 x; } i; char z; };",
            "pd2",
            &[("a", 0), ("i", 2), ("z", 10)][..],
            12,
            2,
        ),
        (
            "_Pragma(\"pack(1)\") struct pn1 { char a; struct pn1in { char b; int4 c; } in; int2 d; };",
            "pn1",
            &[("a", 0), ("in", 1), ("d", 6)][..],
            8,
            1,
        ),
        ("_Pragma(\"pack(2)\") union pu2 { char a; float8 b; int4 c[3]; };", "pu2", &[("a", 0), ("b", 0), ("c", 0)][..], 12, 2),
        ("_Pragma(\"pack(2)\") struct pf2 { char a; float8 d[]; };", "pf2", &[("a", 0), ("d", 2)][..], 2, 2),
        ("_Pragma(\"pack(4)\") struct pz4 { char a; float8 d[0]; };", "pz4", &[("a", 0), ("d", 4)][..], 4, 4),
        ("_Pragma(\"pack(16)\") struct pk16 { char a; float8 b; int2 c; };", "pk16", &[("a", 0), ("b", 8), ("c", 16)][..], 24, 8),
        ("_Pragma(\"pack(1)\") _Pragma(\"pack()\") struct pnone { char a; int4 b; };", "pnone", &[("a", 0), ("b", 4)][..], 8, 4),
    ] {
        assert_eq!(layout(decl, name), (at(fields), size, align), "{decl}");
    }
    // The inner record a packed declaration defines is packed too.
    let f = factory();
    parse(&f, "_Pragma(\"pack(1)\") struct po { char a; struct pi { char b; int4 c; } in; };").unwrap();
    assert_eq!(f.find_by_name("pi").unwrap().unwrap().get_size(), 5);
    // A pack sets the declaration it opens, not the next one.
    parse(&f, "struct after_pack { char a; int4 b; };").unwrap();
    assert_eq!(f.find_by_name("after_pack").unwrap().unwrap().get_size(), 8);
}

#[test]
fn msvc_declspec_align_aligns_as_aligned_does() {
    for (decl, name, fields, size, align) in [
        ("struct __declspec(align(32)) ds32 { int4 x; char y; };", "ds32", &[("x", 0), ("y", 4)][..], 32, 32),
        ("__declspec(align(32)) struct ds32b { int4 x; char y; };", "ds32b", &[("x", 0), ("y", 4)][..], 32, 32),
        (
            "struct dsm { char c; __declspec(align(16)) int4 x; char d; };",
            "dsm",
            &[("c", 0), ("x", 16), ("d", 20)][..],
            32,
            16,
        ),
        (
            "struct dsn { char c; __declspec(align(16)) struct dsin { int4 q; } in; char d; };",
            "dsn",
            &[("c", 0), ("in", 16), ("d", 32)][..],
            48,
            16,
        ),
        (
            "_Pragma(\"pack(2)\") struct __declspec(align(16)) dsp { char c; int4 x; };",
            "dsp",
            &[("c", 0), ("x", 2)][..],
            16,
            16,
        ),
    ] {
        assert_eq!(layout(decl, name), (at(fields), size, align), "{decl}");
    }
    let f = factory();
    parse(&f, "typedef __declspec(align(16)) struct { int4 q; } DsT;").unwrap();
    assert_eq!(f.find_by_name("DsT").unwrap().unwrap().get_size(), 16);
}

#[test]
fn a_pragma_or_declspec_without_one_reading_is_refused() {
    let f = factory();
    parse(&f, "struct __declspec(align(16)) t16 { int4 a; };").unwrap();
    for (decl, error) in [
        ("_Pragma(\"pack(pop)\") struct e1 { char a; int4 b; };", "pack stack"),
        ("_Pragma(\"pack(push, r, 1)\") struct e2 { char a; int4 b; };", "pack stack"),
        ("_Pragma(\"pack(3)\") struct e3 { char a; int4 b; };", "1, 2, 4, 8 or 16"),
        ("_Pragma(\"once\") struct e4 { char a; int4 b; };", "Unsupported pragma"),
        ("struct e5 { char a; _Pragma(\"pack(1)\") int4 b; };", "inside a declaration"),
        ("_Pragma(\"pack(1)\") struct e6 { char a; int4 b : 3; int4 c; };", "bitfields under #pragma pack"),
        // GCC and Clang drop the straddle padding under any pack: sizes 8, 8,
        // 8 and 4 where the record without one is 12, 12, 12 and 6.
        ("_Pragma(\"pack(4)\") struct e6b { char a; int4 b : 30; char c; };", "bitfields under #pragma pack"),
        ("_Pragma(\"pack(16)\") struct e6c { char a; int4 b : 30; char c; };", "bitfields under #pragma pack"),
        ("_Pragma(\"pack(push, 8)\") struct e6d { char a; int4 b : 30; char c; };", "bitfields under #pragma pack"),
        ("_Pragma(\"pack(8)\") struct e6e { char a; int2 b : 12; char c; };", "bitfields under #pragma pack"),
        ("_Pragma(\"pack(0|8) open\") struct e6f { char a; int2 b : 12; char c; };", "open, and this record's bitfields"),
        ("_Pragma(\"pack(2)\") struct e7 { char a; int4 b __attribute__((aligned(8))); };", "MSVC keeps it"),
        ("_Pragma(\"pack(2)\") struct e8 { char a; _Alignas(8) int4 b; };", "MSVC keeps it"),
        ("_Pragma(\"pack(2)\") struct e9 { char a; __declspec(align(8)) int4 b; };", "MSVC keeps it"),
        ("_Pragma(\"pack(8)\") struct e10 { char a; struct t16 t; };", "MSVC keeps it"),
        ("_Pragma(\"pack(4)\") struct e11 { char a; struct t16 t[2]; };", "MSVC keeps it"),
        ("struct e12 { int4 x; } __declspec(dllimport) v;", "Unsupported declspec: dllimport"),
        ("struct __declspec(novtable) e13 { int4 x; };", "Unsupported declspec: novtable"),
        ("int4 \"text\";", "Illegal string constant"),
        ("_Pragma(\"pack(0|1) the header leaves it open\") struct e14 { char a; int4 b; };", "the header leaves it open, and this record's layout depends on which pack applies"),
        ("_Pragma(\"pack(2|4) either\") struct e15 { char a; int4 b; };", "depends on which pack applies"),
        ("_Pragma(\"pack(1|3) bad\") struct e16 { char a; };", "Unsupported pragma"),
        ("_Pragma(\"pack(1) tail\") struct e17 { char a; };", "Unsupported pragma"),
    ] {
        let got = parse(&f, decl).expect_err(decl);
        assert!(got.contains(error), "{decl}: {got}");
    }
    // Packs the header leaves open that all give one layout lay it out.
    assert_eq!(
        layout("_Pragma(\"pack(0|8) open\") struct either8 { char a; int4 b; float8 c; };", "either8"),
        (at(&[("a", 0), ("b", 4), ("c", 8)]), 16, 8)
    );
    assert_eq!(
        layout("_Pragma(\"pack(4|8) open\") struct either4 { char a; int4 b; int2 c; };", "either4"),
        (at(&[("a", 0), ("b", 4), ("c", 8)]), 12, 4)
    );
    // `pack()` is no pack, and bitfields keep the grammar's own layout there.
    assert_eq!(
        layout("_Pragma(\"pack()\") struct pbits { char a; int2 b : 12; char c; };", "pbits"),
        layout("struct pbits0 { char a; int2 b : 12; char c; };", "pbits0")
    );
    // A stated alignment the pack does not lower has one reading.
    assert_eq!(
        layout("_Pragma(\"pack(8)\") struct ok8 { char a; int4 b __attribute__((aligned(8))); int2 c; };", "ok8"),
        (at(&[("a", 0), ("b", 8), ("c", 12)]), 16, 8)
    );
}
