//! Unit tests for the `structmerge flow` classes, their join rule and the cap.

use super::*;
use crate::dtype::{TypeFactory, TypeFactoryImpl, TypeField};
use crate::kuna_structmerge::StructMergeMode;

/// A factory with the core types a real architecture mints.
fn core_factory() -> TypeFactoryImpl {
    let f = TypeFactoryImpl::new();
    f.set_default_alignment_map();
    f.set_max_basetype_size(8);
    for (name, size, meta, chartp) in [
        ("undefined", 1, type_metatype::TYPE_UNKNOWN, false),
        ("undefined8", 8, type_metatype::TYPE_UNKNOWN, false),
        ("char", 1, type_metatype::TYPE_INT, true),
        ("int4", 4, type_metatype::TYPE_INT, false),
        ("uint4", 4, type_metatype::TYPE_UINT, false),
        ("int8", 8, type_metatype::TYPE_INT, false),
    ] {
        f.set_core_type(name, size, meta, chartp).unwrap();
    }
    f.cache_core_types().unwrap();
    f
}

#[derive(Clone, Copy)]
enum Ty {
    CharPtr,
    Int,
    Long,
    Double,
}

/// Mint the record claiming `spec` through the ledger, as `structsynth` does.
fn record(f: &TypeFactoryImpl, spec: &[(int4, Ty)]) -> Rc<Datatype> {
    let mut claims = BTreeMap::new();
    for &(off, ty) in spec {
        let ct = match ty {
            Ty::CharPtr => f.get_type_pointer(8, f.get_base(1, type_metatype::TYPE_INT).unwrap(), 1).unwrap(),
            Ty::Int => f.get_base(4, type_metatype::TYPE_INT).unwrap(),
            Ty::Long => f.get_base(8, type_metatype::TYPE_INT).unwrap(),
            Ty::Double => f.get_base(8, type_metatype::TYPE_FLOAT).unwrap(),
        };
        claims.insert(off, ct);
    }
    let (fields, size): (Vec<TypeField>, int4) = crate::kuna_structmerge::plan(f, &claims, 0).unwrap();
    ledger::lookup_or_mint(f, fields, size, &[], &[], StructMergeMode::Off).unwrap()
}

fn claimed(c: &Class) -> Vec<int4> {
    c.layout().fields.iter().map(|k| k.offset).collect()
}

fn node(f: u64, slot: usize) -> Node {
    ((0, f), Source::Param(slot))
}

#[test]
fn option_parses_flow_and_flow_is_not_the_sibling_rule() {
    let (mode, _) = crate::kuna_structmerge::OptionStructMerge.apply("flow").unwrap();
    assert_eq!(mode, StructMergeMode::Flow);
    assert!(mode.flows() && !mode.fires());
    assert!(!StructMergeMode::Siblings.flows() && !StructMergeMode::Off.flows());
}

/// `process_file` reads `{0: char *, 8: long}` of the record `du` passes it and
/// the gnulib reader it passes the record to reads `{0: char *, 0x10: int}`: one
/// object, one record carrying all three fields.
#[test]
fn a_caller_and_its_callee_that_agree_share_the_union_of_their_records() {
    let f = core_factory();
    let mine = record(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let theirs = record(&f, &[(0, Ty::CharPtr), (0x10, Ty::Int)]);
    let mut classes = Classes::default();
    assert!(classes.add(node(0x1000, 0), Some(&mine)));
    assert!(classes.add(node(0x2000, 1), Some(&theirs)));
    assert!(classes.union(node(0x1000, 0), node(0x2000, 1)));
    let root = classes.find(node(0x2000, 1));
    assert_eq!(root, classes.find(node(0x1000, 0)));
    let class = &classes.class[&root];
    assert_eq!(claimed(class), vec![0, 8, 0x10]);
    assert_eq!((class.records.len(), class.params.len()), (2, 2));
}

/// `job_name` dereferences member 0 as `char *` and `job_due` only adds to it as
/// a `long`: one member, which the union keeps as the pointer. A float and an
/// integer over the same bytes are different members.
#[test]
fn a_pointer_and_an_integer_of_one_width_agree_and_the_pointer_is_kept() {
    let f = core_factory();
    let name = Class::of(Some(&record(&f, &[(0, Ty::CharPtr), (8, Ty::Long)])), true).unwrap();
    let due = Class::of(Some(&record(&f, &[(0, Ty::Long), (0x18, Ty::Long)])), true).unwrap();
    for (a, b) in [(&name, &due), (&due, &name)] {
        let u = a.join(b).unwrap();
        assert_eq!(claimed(&u), vec![0, 8, 0x18]);
        assert!(u.claims[&0].0.pointer);
        assert!(covers(&u.layout(), &due.layout()) && covers(&u.layout(), &name.layout()));
    }
    let real = Class::of(Some(&record(&f, &[(0, Ty::Double), (8, Ty::Long)])), true).unwrap();
    assert!(real.join(&due).is_none() && due.join(&real).is_none());
}

/// A dispatcher hands one value to the handler of each variant: the variants
/// disagree at offset 8, so the second edge is refused and they stay apart.
#[test]
fn an_edge_whose_records_disagree_is_refused() {
    let f = core_factory();
    let a = record(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let b = record(&f, &[(0, Ty::CharPtr), (8, Ty::Int), (0xc, Ty::Int)]);
    let value = ((0, 0x3000), Source::Value(7));
    let mut classes = Classes::default();
    assert!(classes.add(value, None));
    assert!(classes.add(node(0x1000, 0), Some(&a)));
    assert!(classes.add(node(0x2000, 0), Some(&b)));
    assert!(classes.union(value, node(0x1000, 0)));
    assert!(!classes.union(value, node(0x2000, 0)));
    assert_ne!(classes.find(node(0x1000, 0)), classes.find(node(0x2000, 0)));
    // Two fields over the same bytes at different offsets disagree too.
    let wide = record(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let inside = record(&f, &[(0, Ty::CharPtr), (0xc, Ty::Int), (0x10, Ty::Long)]);
    let (cw, ci) = (Class::of(Some(&wide), true).unwrap(), Class::of(Some(&inside), true).unwrap());
    assert!(cw.join(&ci).is_none());
}

/// A value with no record of its own joins the records of every callee it is
/// handed to, which is what makes `v = fts_open(); fts_read(v); process_file(v)`
/// one object.
#[test]
fn a_value_without_a_record_joins_the_records_it_is_passed_as() {
    let f = core_factory();
    let a = record(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let b = record(&f, &[(0, Ty::CharPtr), (0x18, Ty::Long)]);
    let value = ((0, 0x3000), Source::Value(3));
    let mut classes = Classes::default();
    for (n, r) in [(node(0x1000, 0), &a), (node(0x2000, 2), &b)] {
        assert!(classes.add(n, Some(r)));
    }
    assert!(classes.add(value, None));
    assert!(classes.union(value, node(0x1000, 0)));
    assert!(classes.union(value, node(0x2000, 2)));
    let root = classes.find(value);
    assert_eq!(claimed(&classes.class[&root]), vec![0, 8, 0x18]);
    // The value carries no record, so only the two parameters' records are taken.
    assert_eq!(classes.class[&root].params.len(), 2);
}

/// The cap bounds what a reader is declared to hold: at most four times its
/// record's claims and eight times its size.
#[test]
fn the_cap_keeps_a_thin_reader_off_a_far_larger_union() {
    let f = core_factory();
    let thin = ledger::layout_of(&record(&f, &[(0, Ty::CharPtr), (8, Ty::Long)])).unwrap();
    let spec: Vec<(int4, Ty)> = (0..8).map(|i| (i * 8, if i == 0 { Ty::CharPtr } else { Ty::Long })).collect();
    let eight = ledger::layout_of(&record(&f, &spec)).unwrap();
    assert!(capped(&eight, eight.size, &thin));
    let spec: Vec<(int4, Ty)> = (0..9).map(|i| (i * 8, if i == 0 { Ty::CharPtr } else { Ty::Long })).collect();
    let nine = ledger::layout_of(&record(&f, &spec)).unwrap();
    assert!(!capped(&nine, nine.size, &thin));
    // The size bound: two claims spread over more than eight times the bytes.
    let far = ledger::layout_of(&record(&f, &[(0, Ty::CharPtr), (0x80, Ty::Long)])).unwrap();
    assert!(!capped(&far, far.size, &thin));
}

/// gnulib `fts_stat` hands `&p->fts_stat` (offset 0x70) to `fstatat` and
/// claims nothing there itself: a union claiming a `long` over those bytes is
/// refused and the reader keeps its own record. A reader that claims the
/// member itself, or hands on nothing, takes the union.
#[test]
fn a_union_claiming_bytes_whose_address_the_reader_hands_on_is_refused() {
    let f = core_factory();
    let had = record(&f, &[(0, Ty::CharPtr), (0x30, Ty::CharPtr)]);
    let reader = ledger::layout_of(&had).unwrap();
    let union = ledger::layout_of(&record(&f, &[(0, Ty::CharPtr), (0x30, Ty::CharPtr), (0x70, Ty::Long)])).unwrap();
    let at = |o: intb| BTreeSet::from([o]);
    assert!(!keeps_handed_on(&at(0x70), &union, &reader));
    assert!(!keeps_handed_on(&at(0x74), &union, &reader));
    assert!(keeps_handed_on(&at(0x80), &union, &reader));
    assert!(keeps_handed_on(&BTreeSet::new(), &union, &reader));
    assert!(keeps_handed_on(&at(0x70), &union, &union));
    assert!(own_record(&had, &reader, &[], &[]).is_some_and(|r| Rc::ptr_eq(&r, &had)));
}
