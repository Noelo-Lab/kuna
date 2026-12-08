//! Tests for the GCC and Clang bitfield layout ([`super`]).

use std::rc::Rc;

use kuna_decomp::dtype::{
    type_metatype as meta, BitfieldConvention, Datatype, DatatypeKind, TypeBitField, TypeFactory, TypeFactoryImpl,
    TypeField,
};

use super::super::{parse_c, DataOrg};

/// An LP64 factory; `i386` aligns 8-byte scalars to 4 in a record.
fn factory(convention: BitfieldConvention, i386: bool) -> TypeFactoryImpl {
    let f = TypeFactoryImpl::new();
    if i386 {
        f.decode_alignment_map(&[(1, 1), (2, 2), (4, 4), (8, 4)]).unwrap();
    } else {
        f.set_default_alignment_map();
    }
    f.set_max_basetype_size(8);
    f.set_core_type("void", 0, meta::TYPE_VOID, false).unwrap();
    f.set_core_type("bool", 1, meta::TYPE_BOOL, false).unwrap();
    f.set_core_type("char", 1, meta::TYPE_INT, true).unwrap();
    for (name, size, metatype) in [
        ("int1", 1, meta::TYPE_INT),
        ("uint1", 1, meta::TYPE_UINT),
        ("int2", 2, meta::TYPE_INT),
        ("uint2", 2, meta::TYPE_UINT),
        ("int4", 4, meta::TYPE_INT),
        ("uint4", 4, meta::TYPE_UINT),
        ("int8", 8, meta::TYPE_INT),
        ("uint8", 8, meta::TYPE_UINT),
        ("float4", 4, meta::TYPE_FLOAT),
        ("float8", 8, meta::TYPE_FLOAT),
    ] {
        f.set_core_type(name, size, metatype, false).unwrap();
    }
    f.cache_core_types().unwrap();
    f.set_size_of_int(4);
    f.set_size_of_long(8);
    f.setup_sizes(Some(8), 8, 8);
    f.set_bitfield_convention(convention);
    f
}

fn parse(f: &TypeFactoryImpl, decl: &str) -> Result<(), String> {
    let org = DataOrg { addr_size: 8, word_size: 1 };
    parse_c(decl, f, org, &[], |_, _| Ok(())).map_err(|e| e.explain().to_string())
}

fn record(f: &TypeFactoryImpl, decl: &str, name: &str) -> Rc<Datatype> {
    parse(f, decl).unwrap_or_else(|e| panic!("{decl}: {e}"));
    f.find_by_name(name).unwrap().unwrap()
}

fn parts(ct: &Datatype) -> (Vec<TypeField>, Vec<TypeBitField>) {
    match &ct.kind {
        DatatypeKind::Struct { field, bitfield } => (field.clone(), bitfield.clone()),
        DatatypeKind::Union { field } => (field.clone(), Vec::new()),
        _ => panic!("not a record"),
    }
}

/// `sizeof`, alignment and each named member's bit offset, in declaration
/// order: a field's from its byte offset, a bitfield's from its container.
fn shape(ct: &Datatype, order: &[&str]) -> (i32, i32, Vec<(String, i64)>) {
    let (fields, bits) = parts(ct);
    let mut at: Vec<(String, i64)> = fields.iter().map(|f| (f.name.clone(), 8 * i64::from(f.offset))).collect();
    at.extend(bits.iter().map(|b| (b.name.clone(), 8 * i64::from(b.byte_offset) + i64::from(b.least_sig_bit))));
    let members = order.iter().map(|n| at.iter().find(|(m, _)| m == n).cloned().unwrap_or_else(|| panic!("no {n}"))).collect();
    (ct.get_align_size(), ct.get_alignment(), members)
}

fn bits_of(ct: &Datatype) -> Vec<(String, i32, i32, i32)> {
    parts(ct).1.iter().map(|b| (b.name.clone(), b.byte_offset, b.byte_size, b.least_sig_bit)).collect()
}

fn named(pairs: &[(&str, i64)]) -> Vec<(String, i64)> {
    pairs.iter().map(|(n, b)| (n.to_string(), *b)).collect()
}

fn refusal(f: &TypeFactoryImpl, decl: &str) -> String {
    parse(f, decl).expect_err(decl)
}

/// The issue's record: GCC and Clang put `b` in the byte after `a` and `c` at
/// 4, where upstream gave `b` 4 bytes of its own and the record 12.
#[test]
fn a_bitfield_takes_the_next_free_bit() {
    let f = factory(BitfieldConvention::Sysv, false);
    let ct = record(&f, "struct X { char a; int4 b : 3; int4 c; };", "X");
    assert_eq!(shape(&ct, &["a", "b", "c"]), (8, 4, named(&[("a", 0), ("b", 8), ("c", 32)])));
    assert_eq!(bits_of(&ct), vec![("b".to_string(), 1, 1, 0)]);
}

/// A bitfield that would span more units of its type's alignment than its
/// type has starts at the next unit (gcc 11 and clang 14, x86-64).
#[test]
fn a_bitfield_that_would_straddle_its_unit_moves_to_the_next() {
    let f = factory(BitfieldConvention::Sysv, false);
    let ct = record(&f, "struct S { char a; int4 b : 30; char c; };", "S");
    assert_eq!(shape(&ct, &["a", "b", "c"]), (12, 4, named(&[("a", 0), ("b", 32), ("c", 64)])));
    let ct = record(&f, "struct H { int2 a : 12; int2 b : 6; };", "H");
    assert_eq!(shape(&ct, &["a", "b"]), (4, 2, named(&[("a", 0), ("b", 16)])));
    // i386 aligns long long to 4, so b may cross the 4-byte boundary.
    let ct = record(&f, "struct L { int4 a : 20; int8 b : 40; };", "L");
    assert_eq!(shape(&ct, &["a", "b"]), (8, 8, named(&[("a", 0), ("b", 20)])));
    let f = factory(BitfieldConvention::Sysv, true);
    let ct = record(&f, "struct L { int4 a : 20; int8 b : 40; };", "L");
    assert_eq!(shape(&ct, &["a", "b"]), (8, 4, named(&[("a", 0), ("b", 20)])));
}

/// An unnamed bitfield pads, and a zero-width one moves the next member to its
/// type's alignment; on AAPCS both also raise the record's alignment.
#[test]
fn unnamed_and_zero_width_bitfields_pad_and_aapcs_aligns_by_them() {
    for (convention, sizes) in [(BitfieldConvention::Sysv, [(3, 1), (5, 1)]), (BitfieldConvention::Aapcs, [(4, 4), (8, 4)])] {
        let f = factory(convention, false);
        let ct = record(&f, "struct U { char a; int4 : 3; char b; };", "U");
        assert_eq!(shape(&ct, &["a", "b"]), (sizes[0].0, sizes[0].1, named(&[("a", 0), ("b", 16)])), "{convention:?}");
        let ct = record(&f, "struct Z { char a; int4 : 0; char b; };", "Z");
        assert_eq!(shape(&ct, &["a", "b"]), (sizes[1].0, sizes[1].1, named(&[("a", 0), ("b", 32)])), "{convention:?}");
        assert!(!ct.has_bitfields());
    }
}

/// A run with no bits between its bitfields shares one container, as
/// upstream's does: the datatest's record gets the bitfields upstream gave it.
#[test]
fn a_record_upstream_laid_out_right_keeps_its_bitfields() {
    let decl = "struct myfoo { uint4 field3:3; int4 sfield4:4; bool fieldb:1; char a; char b; char c; int4 d; \
                uint4 field5:5; uint4 field2:2; uint4 field7:7; };";
    let gcc = record(&factory(BitfieldConvention::Sysv, false), decl, "myfoo");
    let upstream = record(&factory(BitfieldConvention::Msvc, false), decl, "myfoo");
    assert_eq!(bits_of(&gcc), bits_of(&upstream));
    assert_eq!(bits_of(&gcc)[3], ("field5".to_string(), 8, 2, 0));
    let offsets = |ct: &Datatype| parts(ct).0.iter().map(|f| f.offset).collect::<Vec<_>>();
    assert_eq!(offsets(&gcc), offsets(&upstream));
    assert_eq!((gcc.get_size(), gcc.get_alignment()), (upstream.get_size(), upstream.get_alignment()));
}

/// A run is cut where its container would pass 8 bytes, and at a gap.
#[test]
fn a_run_splits_past_eight_bytes_and_at_a_gap() {
    let f = factory(BitfieldConvention::Sysv, false);
    let ct = record(&f, "struct W { uint8 a : 60; uint8 b : 4; uint8 c : 60; };", "W");
    assert_eq!(ct.get_size(), 16);
    let expect = [("a", 0, 8, 0), ("b", 0, 8, 60), ("c", 8, 8, 0)];
    assert_eq!(bits_of(&ct), expect.map(|(n, o, s, l)| (n.to_string(), o, s, l)).to_vec());
    let ct = record(&f, "struct G { uint4 a : 3; uint4 : 2; uint4 b : 4; };", "G");
    let expect = [("a", 0, 1, 0), ("b", 0, 2, 5)];
    assert_eq!(bits_of(&ct), expect.map(|(n, o, s, l)| (n.to_string(), o, s, l)).to_vec());
}

#[test]
fn a_flexible_array_follows_the_bitfields() {
    let f = factory(BitfieldConvention::Sysv, false);
    let ct = record(&f, "struct F { int4 n : 3; char d[]; };", "F");
    assert_eq!(shape(&ct, &["n", "d"]), (4, 4, named(&[("n", 0), ("d", 8)])));
}

/// MSVC, 32-bit ARM APCS and big-endian targets keep upstream's layout, which
/// has no reading of an unnamed or zero-width bitfield.
#[test]
fn msvc_apcs_and_big_endian_targets_keep_upstream_layout() {
    let msvc = factory(BitfieldConvention::Msvc, false);
    let apcs = factory(BitfieldConvention::Apcs, false);
    let big = factory(BitfieldConvention::Sysv, false);
    big.set_truncate_big_endian(true);
    for f in [&msvc, &apcs, &big] {
        let ct = record(f, "struct X { char a; int4 b : 3; int4 c; };", "X");
        assert_eq!((ct.get_size(), parts(&ct).0[1].offset), (12, 8));
        for decl in ["struct U { char a; int4 : 3; char b; };", "struct Z { char a; int4 : 0; char b; };"] {
            assert!(refusal(f, decl).starts_with("An unnamed or zero-width bitfield is not supported"), "{decl}");
        }
    }
    // APCS does not align a bitfield by its type: clang's armv7-apple-ios puts
    // `b` at bit 7, as upstream's run does, where GCC's rule would start it at 8.
    let ct = record(&apcs, "struct S { char a : 7; char b : 2; char c; };", "S");
    assert_eq!(bits_of(&ct)[1], ("b".to_string(), 0, 2, 7));
    let ct = record(&factory(BitfieldConvention::Aapcs, false), "struct S { char a : 7; char b : 2; char c; };", "S");
    assert_eq!(bits_of(&ct)[1], ("b".to_string(), 1, 1, 0));
}

/// What C does not allow is refused on every target, where upstream read it.
#[test]
fn bitfields_c_does_not_allow_are_refused() {
    for convention in [BitfieldConvention::Sysv, BitfieldConvention::Msvc, BitfieldConvention::Apcs] {
        let f = factory(convention, false);
        for (decl, reason) in [
            ("struct A { float4 f : 3; };", "A bitfield must have an integer, bool or enum type"),
            ("struct B { char c : 9; };", "A bitfield is wider than its type"),
            ("struct C { bool b : 2; };", "A bitfield is wider than its type"),
            ("struct D { int4 z : 0; int4 y; };", "A named bitfield must have a nonzero width"),
            ("union E { int4 z : 0; char c; };", "A named bitfield must have a nonzero width"),
            ("union F { int4 : 3; char c; };", "An unnamed bitfield in a union is not supported"),
        ] {
            assert!(refusal(&f, decl).starts_with(reason), "{convention:?} {decl}: {}", refusal(&f, decl));
        }
    }
    let f = factory(BitfieldConvention::Sysv, false);
    assert!(refusal(&f, "struct N { int4 : 3; };").starts_with("A struct with no named members"));
}

/// A union holds a bitfield as its full type, so one GCC and Clang store in
/// fewer bytes is refused: `long long b : 3` is 4 bytes on i386.
#[test]
fn a_union_bitfield_stored_narrower_than_its_type_is_refused() {
    let f = factory(BitfieldConvention::Sysv, true);
    assert!(refusal(&f, "union U { int8 b : 3; char c; };").starts_with("A union bitfield that GCC and Clang store"));
    let ct = record(&f, "union V { int8 b : 40; char c; };", "V");
    assert_eq!((ct.get_align_size(), ct.get_alignment()), (8, 4));
    let f = factory(BitfieldConvention::Sysv, false);
    let ct = record(&f, "union U { int8 b : 3; char c; };", "U");
    assert_eq!((ct.get_align_size(), ct.get_alignment()), (8, 8));
}

/// Records generated with mixed widths, unnamed and zero-width bitfields of
/// every integer width, bool and enum, arrays, nested records and unions, laid
/// out by gcc and clang on x86-64, i386 and AArch64 (`corpus.txt`).
#[test]
fn generated_records_match_gcc_and_clang() {
    let corpus = include_str!("corpus.txt");
    for (target, convention, i386) in
        [("x86_64", BitfieldConvention::Sysv, false), ("i386", BitfieldConvention::Sysv, true), ("aarch64", BitfieldConvention::Aapcs, false)]
    {
        let f = factory(convention, i386);
        parse(&f, "enum E { E0, E1 = 100 };").unwrap();
        let mut current = None;
        let mut checked = 0;
        for line in corpus.lines() {
            if let Some(decl) = line.strip_prefix("typedef ") {
                let name = decl.split_whitespace().nth(1).unwrap().to_string();
                current = Some((record(&f, line, &name), line));
                continue;
            }
            let Some(rest) = line.trim_start().strip_prefix(target).and_then(|r| r.strip_prefix(' ')) else {
                continue;
            };
            let (ct, decl) = current.as_ref().unwrap();
            let mut words = rest.split_whitespace();
            let size: i32 = words.next().unwrap().parse().unwrap();
            let align: i32 = words.next().unwrap().parse().unwrap();
            let members: Vec<(String, i64)> = words
                .map(|w| {
                    let (n, b) = w.split_once('@').unwrap();
                    (n.to_string(), b.parse().unwrap())
                })
                .collect();
            let order: Vec<&str> = members.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(shape(ct, &order), (size, align, members), "{target}: {decl}");
            checked += 1;
        }
        assert_eq!(checked, corpus.lines().filter(|l| l.starts_with("typedef ")).count(), "{target}");
    }
}
