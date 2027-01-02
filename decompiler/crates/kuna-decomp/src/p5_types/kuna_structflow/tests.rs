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

fn pointer_op(fd: &mut Funcdata, code: OpCode, inputs: &[VarnodeId]) -> VarnodeId {
    let op = fd.new_op(inputs.len() as int4, fd.get_address().clone());
    fd.op_set_opcode_code(op, code);
    for (slot, &input) in inputs.iter().enumerate() {
        fd.op_set_input(op, input, slot as int4).unwrap();
    }
    fd.new_unique_out(8, op).unwrap()
}

#[test]
fn shared_joins_keep_their_offset_and_respect_each_paths_depth() {
    use crate::p6_variables::funcdata_spacebase::spacebase_tests::{build_fd, make_sp_in};
    let mut fd = build_fd();
    let root = make_sp_in(&mut fd);
    let mut value = root;
    for _ in 0..MAX_COPIES / 2 {
        let a = fd.new_constant(8, 8);
        let b = fd.new_constant(8, 8);
        let left = pointer_op(&mut fd, OpCode::CPUI_INT_ADD, &[value, a]);
        let right = pointer_op(&mut fd, OpCode::CPUI_PTRSUB, &[value, b]);
        value = pointer_op(&mut fd, OpCode::CPUI_MULTIEQUAL, &[left, right]);
    }
    assert_eq!(interior_of(&fd, value, &[root], 0), Some(8 * (MAX_COPIES / 2) as intb));
    assert_eq!(interior_of(&fd, value, &[root], 1), None);

    // The short arm reaches the input at exactly the limit. Reusing its
    // answer for the longer arm in the same query would accept this join.
    let shared = pointer_op(&mut fd, OpCode::CPUI_MULTIEQUAL, &[root, root]);
    let longer = pointer_op(&mut fd, OpCode::CPUI_COPY, &[shared]);
    let join = pointer_op(&mut fd, OpCode::CPUI_MULTIEQUAL, &[shared, longer]);
    assert_eq!(interior_of(&fd, join, &[root], MAX_COPIES - 3), Some(0));
    assert_eq!(interior_of(&fd, join, &[root], MAX_COPIES - 2), None);
}

#[test]
fn shared_joins_use_the_roots_of_this_query() {
    use crate::p6_variables::funcdata_spacebase::spacebase_tests::{build_fd, make_sp_in, reg_addr};
    let mut fd = build_fd();
    let root = make_sp_in(&mut fd);
    let other = fd.new_varnode(8, &reg_addr(&fd, 0x40), None);
    let other = fd.set_input_varnode(other).unwrap();
    let join = pointer_op(&mut fd, OpCode::CPUI_MULTIEQUAL, &[root, other]);
    assert_eq!(interior_of(&fd, join, &[root], 0), None);
    assert_eq!(interior_of(&fd, join, &[root, other], 0), Some(0));
    assert_eq!(interior_of(&fd, join, &[other], 0), None);
}

#[test]
fn interior_joins_reject_disagreement_and_follow_only_nonself_inputs() {
    use crate::p6_variables::funcdata_spacebase::spacebase_tests::{build_fd, make_sp_in};
    let mut fd = build_fd();
    let root = make_sp_in(&mut fd);
    let minus_one = fd.new_constant(1, 0xff);
    let left = pointer_op(&mut fd, OpCode::CPUI_INT_ADD, &[root, minus_one]);
    let join = pointer_op(&mut fd, OpCode::CPUI_MULTIEQUAL, &[left, root]);
    assert_eq!(interior_of(&fd, join, &[root], 0), None);
    let def = fd.vbank().get(join).unwrap().get_def().unwrap();
    fd.op_set_input(def, join, 1).unwrap();
    assert_eq!(interior_of(&fd, join, &[root], 0), Some(-1));
    let cycle = pointer_op(&mut fd, OpCode::CPUI_COPY, &[join]);
    fd.op_set_input(def, cycle, 1).unwrap();
    assert_eq!(interior_of(&fd, join, &[root], 0), None);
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
    assert!(capped(&eight, eight.size, &thin, Spare::default()));
    let spec: Vec<(int4, Ty)> = (0..9).map(|i| (i * 8, if i == 0 { Ty::CharPtr } else { Ty::Long })).collect();
    let nine = ledger::layout_of(&record(&f, &spec)).unwrap();
    assert!(!capped(&nine, nine.size, &thin, Spare::default()));
    // The size bound: two claims spread over more than eight times the bytes.
    let far = ledger::layout_of(&record(&f, &[(0, Ty::CharPtr), (0x80, Ty::Long)])).unwrap();
    assert!(!capped(&far, far.size, &thin, Spare::default()));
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

fn value(f: u64, id: u32) -> Node {
    ((0, f), Source::Value(id))
}

/// The member a record's pointer field holds, typed as `struct_N *` in the
/// union of `class`, if any.
fn member_record(f: &TypeFactoryImpl, classes: &mut Classes, at: Node, off: int4) -> Option<String> {
    let root = classes.find(at);
    let u = minter(f, classes).resolve(root)?;
    let field = (0..u.num_depend()).filter_map(|i| u.get_field(i)).find(|fl| fl.offset == off)?;
    field.field_type.get_ptr_to().map(|p| p.get_name().to_string())
}

/// `main` stores an owner in member 0x10 of the job it hands to `job_score`
/// and hands the same owner to `owner_score`: the member's pointee is the
/// owner's record, and `job_score`'s union types the word it read there as a
/// pointer to it.
#[test]
fn a_pointer_stored_in_a_member_types_the_member_as_its_record() {
    let f = core_factory();
    let job = record(&f, &[(0, Ty::CharPtr), (8, Ty::Int), (0x10, Ty::Long)]);
    let owner = record(&f, &[(0, Ty::CharPtr), (8, Ty::Long), (0x10, Ty::Int)]);
    let (j, o) = (value(0x1060, 1), value(0x1060, 2));
    let mut classes = Classes::default();
    assert!(classes.add(j, None) && classes.add(o, None));
    assert!(classes.add(node(0x1200, 0), Some(&job)) && classes.add(node(0x11e0, 0), Some(&owner)));
    assert!(classes.union(j, node(0x1200, 0)));
    assert!(classes.union(o, node(0x11e0, 0)));
    classes.link(j, 0x10, o);
    assert_eq!(member_record(&f, &mut classes, node(0x1200, 0), 0x10).as_deref(), Some(owner.get_name()));
}

/// The pointees of one member must lie in one class: a member two readers
/// load pointers of two different classes from is not typed, while a pointee
/// with no record of its own does not stand in the way.
#[test]
fn a_member_whose_pointees_lie_in_two_classes_is_not_typed() {
    let f = core_factory();
    let a = record(&f, &[(0, Ty::CharPtr), (8, Ty::Long), (0x10, Ty::Long)]);
    let b = record(&f, &[(0, Ty::CharPtr), (0x10, Ty::Long)]);
    let left = record(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let right = record(&f, &[(0, Ty::Double), (0x18, Ty::Long)]);
    let mut classes = Classes::default();
    for (n, r) in [(node(0x1000, 0), &a), (node(0x2000, 0), &b), (node(0x3000, 0), &left), (node(0x4000, 0), &right)] {
        assert!(classes.add(n, Some(r)));
    }
    assert!(classes.union(node(0x1000, 0), node(0x2000, 0)));
    let (va, vb, bare) = (value(0x1000, 5), value(0x2000, 5), value(0x2000, 6));
    assert!(classes.add(va, None) && classes.add(vb, None) && classes.add(bare, None));
    assert!(classes.union(va, node(0x3000, 0)) && classes.union(vb, node(0x4000, 0)));
    classes.link(node(0x1000, 0), 0x10, va);
    classes.link(node(0x2000, 0), 0x10, vb);
    assert_eq!(member_record(&f, &mut classes, node(0x1000, 0), 0x10), None, "two classes at one member");
    classes.link(node(0x1000, 0), 8, va);
    classes.link(node(0x2000, 0), 8, bare);
    assert_eq!(member_record(&f, &mut classes, node(0x1000, 0), 8).as_deref(), Some(left.get_name()));
}

/// A member some reader indexes holds an array, and is not typed.
#[test]
fn an_indexed_member_is_not_typed() {
    let f = core_factory();
    let owner = record(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let holder = record(&f, &[(0, Ty::Int), (8, Ty::Long)]);
    let mut classes = Classes::default();
    assert!(classes.add(node(0x1000, 0), Some(&holder)) && classes.add(node(0x2000, 0), Some(&owner)));
    let v = value(0x1000, 3);
    assert!(classes.add(v, None) && classes.union(v, node(0x2000, 0)));
    classes.link(node(0x1000, 0), 8, v);
    classes.mark_indexed(node(0x1000, 0), 8);
    assert_eq!(member_record(&f, &mut classes, node(0x1000, 0), 8), None);
}

/// A member typed at bytes no reader claimed is one more claim: it is kept
/// only while every reader that takes the union without it still does.
#[test]
fn a_new_member_claim_is_dropped_where_it_would_cost_a_reader_the_union() {
    let f = core_factory();
    // Eight claims between them, with a hole at 0x38; a thin reader of two
    // takes a union of at most eight.
    let thin = record(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let spec: Vec<(int4, Ty)> =
        (0..9).filter(|&i| i != 7).map(|i| (i * 8, if i == 0 { Ty::CharPtr } else { Ty::Long })).collect();
    let wide = record(&f, &spec);
    let target = record(&f, &[(0, Ty::CharPtr), (8, Ty::Int), (0xc, Ty::Int)]);
    let mut classes = Classes::default();
    assert!(classes.add(node(0x1000, 0), Some(&thin)) && classes.add(node(0x2000, 0), Some(&wide)));
    assert!(classes.union(node(0x1000, 0), node(0x2000, 0)));
    let v = value(0x1000, 3);
    assert!(classes.add(v, None) && classes.add(node(0x3000, 0), Some(&target)));
    assert!(classes.union(v, node(0x3000, 0)));
    // Member 0x38 lies in the hole: a ninth claim would put the union out of
    // the thin reader's reach, so it is not added.
    classes.link(node(0x1000, 0), 0x38, v);
    assert_eq!(member_record(&f, &mut classes, node(0x1000, 0), 0x38), None);
    // Member 8 is claimed as a `long`: retyping it costs no reader anything.
    classes.link(node(0x2000, 0), 8, v);
    assert_eq!(member_record(&f, &mut classes, node(0x1000, 0), 8).as_deref(), Some(target.get_name()));
}

/// Mint the record claiming `spec` and the typed claims `more` through the ledger.
fn record_with(f: &TypeFactoryImpl, spec: &[(int4, Ty)], more: &[(int4, Rc<Datatype>)]) -> Rc<Datatype> {
    let mut claims = crate::kuna_structmerge::claims_of(&record(f, spec)).unwrap().0;
    for (off, ct) in more {
        claims.insert(*off, Rc::clone(ct));
    }
    let (fields, size): (Vec<TypeField>, int4) = crate::kuna_structmerge::plan(f, &claims, 0).unwrap();
    ledger::lookup_or_mint(f, fields, size, &[], &[], StructMergeMode::Off).unwrap()
}

fn minter<'a>(f: &'a TypeFactoryImpl, classes: &'a mut Classes) -> Minter<'a> {
    Minter {
        classes,
        types: f,
        ptr_size: 8,
        unit: 1,
        trace: false,
        done: BTreeMap::new(),
        open: BTreeSet::new(),
        taken: BTreeMap::new(),
        typed: 0,
    }
}

/// `job_owner` typed the job's `own` member as a pointer to the record
/// `owner_name` had; the owner's readers then share a union. The member is
/// retyped to the union, and `job_owner`'s record still takes the job's.
#[test]
fn a_member_typed_with_a_record_the_merge_renames_follows_the_rename() {
    for unit in [1, 2] {
        let f = core_factory();
        let name = record(&f, &[(0, Ty::CharPtr), (0x10, Ty::Int)]);
        let uid = record(&f, &[(8, Ty::Long), (0x10, Ty::Int)]);
        let to_name = f.get_type_pointer(8, Rc::clone(&name), unit).unwrap();
        let owner_of = record_with(&f, &[(8, Ty::Int)], &[(0x18, to_name)]);
        let due = record(&f, &[(0, Ty::CharPtr), (0x10, Ty::Long)]);
        let mut classes = Classes::default();
        for (n, r) in [(node(0x1240, 0), &name), (node(0x1250, 0), &uid), (node(0x1260, 0), &owner_of), (node(0x1270, 0), &due)] {
            assert!(classes.add(n, Some(r)));
        }
        assert!(classes.union(node(0x1240, 0), node(0x1250, 0)));
        assert!(classes.union(node(0x1260, 0), node(0x1270, 0)));
        let own = value(0x1260, 5);
        assert!(classes.add(own, Some(&name)) && classes.union(own, node(0x1240, 0)));
        classes.link(node(0x1260, 0), 0x18, own);
        let job = classes.find(node(0x1260, 0));
        let owner = classes.find(node(0x1240, 0));
        let mut m = minter(&f, &mut classes);
        m.unit = unit;
        let owner_union = m.resolve(owner).unwrap();
        let job_union = m.resolve(job).unwrap();
        let field = (0..job_union.num_depend()).filter_map(|i| job_union.get_field(i)).find(|fl| fl.offset == 0x18).unwrap();
        assert_eq!(field.field_type.get_ptr_to().unwrap().get_name(), owner_union.get_name());
        assert_eq!(field.field_type.get_word_size(), Some(unit));
        assert!(m.taken[&job].records.contains(owner_of.get_name()), "the reader that named the old record takes the union");
    }
}

/// `parent_key` typed a node's `parent` as a pointer to the record `node_key`
/// had, and hands it to `node_key`: the member is the node union's own
/// pointer, and both readers take that union.
#[test]
fn a_member_whose_pointee_is_its_own_class_is_a_self_pointer_every_reader_takes() {
    let f = core_factory();
    let key = record(&f, &[(0, Ty::Long), (8, Ty::CharPtr), (0x10, Ty::Int)]);
    let to_key = f.get_type_pointer(8, Rc::clone(&key), 1).unwrap();
    let parent = record_with(&f, &[(0, Ty::Long), (0x10, Ty::Int)], &[(0x18, to_key)]);
    let mut classes = Classes::default();
    assert!(classes.add(node(0x1290, 0), Some(&key)) && classes.add(node(0x12b0, 0), Some(&parent)));
    assert!(classes.union(node(0x1290, 0), node(0x12b0, 0)));
    let up = value(0x12b0, 7);
    assert!(classes.add(up, Some(&key)) && classes.union(up, node(0x1290, 0)));
    classes.link(node(0x12b0, 0), 0x18, up);
    let root = classes.find(node(0x1290, 0));
    let mut m = minter(&f, &mut classes);
    let u = m.resolve(root).unwrap();
    let field = (0..u.num_depend()).filter_map(|i| u.get_field(i)).find(|fl| fl.offset == 0x18).unwrap();
    assert_eq!(field.field_type.get_ptr_to().unwrap().get_name(), u.get_name());
    let takers = &m.taken[&root].records;
    assert!(takers.contains(key.get_name()) && takers.contains(parent.get_name()));
}

/// A record whose only claims are two links back into its own class is the
/// `{next, prev}` block an intrusive list embeds in a larger node: its links
/// are not typed as pointers to the block's own record.
#[test]
fn the_links_of_a_record_that_is_nothing_but_links_are_not_self_pointers() {
    let f = core_factory();
    let ends = record(&f, &[(0, Ty::Long), (8, Ty::Long)]);
    let mut classes = Classes::default();
    assert!(classes.add(node(0x10820, 0), Some(&ends)));
    let (next, prev) = (value(0x10820, 1), value(0x10820, 2));
    for v in [next, prev] {
        assert!(classes.add(v, None) && classes.union(v, node(0x10820, 0)));
    }
    classes.link(node(0x10820, 0), 0, next);
    classes.link(node(0x10820, 0), 8, prev);
    assert_eq!(member_record(&f, &mut classes, node(0x10820, 0), 0), None);
    assert_eq!(member_record(&f, &mut classes, node(0x10820, 0), 8), None);
}

/// `main` stores `t` in `t[1].parent` and `t[2].parent` of the array of nodes
/// it hands to `tn_key`, which reads the key at 0x18 of a 32-byte node. Those
/// stores land past every record of the class, in the next elements: they are
/// not members of the node, while the node's own parent link at 0 is its self
/// pointer.
#[test]
fn a_member_past_every_record_of_its_class_is_not_typed() {
    let f = core_factory();
    let key = record(&f, &[(0x18, Ty::Long)]);
    let owner = record(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let mut classes = Classes::default();
    assert!(classes.add(node(0x1000, 0), Some(&key)) && classes.add(node(0x2000, 0), Some(&owner)));
    let (t, o) = (value(0x3000, 1), value(0x3000, 2));
    assert!(classes.add(t, None) && classes.union(t, node(0x1000, 0)));
    assert!(classes.add(o, None) && classes.union(o, node(0x2000, 0)));
    classes.link(t, 0x20, t);
    classes.link(t, 0x28, o);
    classes.link(t, 0x40, t);
    for off in [0x20, 0x28, 0x40] {
        assert_eq!(member_record(&f, &mut classes, node(0x1000, 0), off), None, "member {off:#x}");
    }
    classes.link(t, 0, t);
    let root = classes.find(node(0x1000, 0));
    let u = minter(&f, &mut classes).resolve(root).unwrap();
    assert_eq!(u.get_size(), 0x20, "the union stays one node");
    let field = (0..u.num_depend()).filter_map(|i| u.get_field(i)).find(|fl| fl.offset == 0).unwrap();
    assert_eq!(field.field_type.get_ptr_to().unwrap().get_name(), u.get_name());
}

fn returns(f: u64) -> Node {
    ((0, f), Source::Return)
}

/// What a function measured of the record it returns and did not type.
fn measured(f: &TypeFactoryImpl, spec: &[(int4, Ty)], record_alone: bool) -> Claims {
    let r = record(f, spec);
    let claims = crate::kuna_structmerge::claims_of(&r).unwrap().0;
    let (fields, size) = crate::kuna_structmerge::plan(f, &claims, 0).unwrap();
    Claims { fields, size, record: record_alone }
}

/// A constructor measured `{0: char *, 8: int}` of the object it returns or a
/// null, its caller reads the long at 0x18 of the result and hands it to a
/// reader of `{0: char *, 0x10: long}`: one record, which the constructor
/// takes as its return.
#[test]
fn a_returned_object_joins_what_its_callers_read_of_it() {
    let f = core_factory();
    let (new, got) = (returns(0x1000), value(0x2000, 4));
    let made = measured(&f, &[(0, Ty::CharPtr), (8, Ty::Int)], true);
    let reads = measured(&f, &[(0x18, Ty::Long)], false);
    let due = record(&f, &[(0, Ty::CharPtr), (0x10, Ty::Long)]);
    let mut classes = Classes::default();
    assert!(classes.add(node(0x3000, 0), Some(&due)));
    assert!(classes.add_measured(got, None, Some(&reads)) && classes.union(got, node(0x3000, 0)));
    assert!(classes.add_measured(new, None, Some(&made)));
    assert!(classes.agree(new, &[got]) && classes.union(new, got));
    let root = classes.find(new);
    assert_eq!(claimed(&classes.class[&root]), vec![0, 8, 0x10, 0x18]);
    let mut m = minter(&f, &mut classes);
    let u = m.resolve(root).unwrap();
    let t = &m.taken[&root];
    assert_eq!(t.union.get_name(), u.get_name());
    assert!(t.returns.contains(&new) && !t.returns.contains(&got) && t.records.contains(due.get_name()));
}

/// An allocator puts a tag in front of whatever its callers keep in the block:
/// two callers that read two records say it returns neither.
#[test]
fn callers_that_read_two_records_of_one_result_disagree() {
    let f = core_factory();
    let tag = measured(&f, &[(0, Ty::Int), (4, Ty::Int)], false);
    let point = record(&f, &[(0, Ty::Int), (8, Ty::Double)]);
    let text = record(&f, &[(0, Ty::Int), (8, Ty::CharPtr)]);
    let (new, p, t) = (returns(0x1000), value(0x2000, 1), value(0x3000, 1));
    let mut classes = Classes::default();
    assert!(classes.add_measured(new, None, Some(&tag)));
    assert!(classes.add(p, Some(&point)) && classes.add(t, Some(&text)));
    assert!(classes.agree(new, &[p]) && classes.agree(new, &[t]));
    assert!(!classes.agree(new, &[p, t]));
}

/// What a function measured is a record on its own only when it says so: one
/// that is not gives no union unless a parameter holds the object too.
#[test]
fn a_measured_return_that_is_no_record_alone_mints_nothing() {
    let f = core_factory();
    let mut classes = Classes::default();
    let weak = measured(&f, &[(0, Ty::Long), (8, Ty::Long)], false);
    assert!(classes.add_measured(returns(0x1000), None, Some(&weak)));
    let strong = measured(&f, &[(0, Ty::CharPtr), (8, Ty::Int)], true);
    assert!(classes.add_measured(returns(0x2000), None, Some(&strong)));
    let mut m = minter(&f, &mut classes);
    assert!(m.resolve(returns(0x1000)).is_none() && m.taken.is_empty());
    assert!(m.resolve(returns(0x2000)).is_some());
    assert!(m.taken[&returns(0x2000)].returns.contains(&returns(0x2000)));
}

/// The cap bounds what the arguments of one reader brought to its record. The
/// claims only a returned object adds are not counted against it: a reader of
/// two fields that took a union of eight still takes it when the constructor
/// adds a ninth.
#[test]
fn what_a_returned_object_adds_does_not_cost_a_reader_the_union() {
    let f = core_factory();
    let thin = record(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let spec: Vec<(int4, Ty)> = (0..8).map(|i| (i * 8, if i == 0 { Ty::CharPtr } else { Ty::Long })).collect();
    let wide = record(&f, &spec);
    let mut classes = Classes::default();
    assert!(classes.add(node(0x1000, 0), Some(&thin)) && classes.add(node(0x2000, 0), Some(&wide)));
    assert!(classes.union(node(0x1000, 0), node(0x2000, 0)));
    classes.count_arguments();
    let made = measured(&f, &[(0, Ty::CharPtr), (0x40, Ty::Int)], true);
    assert!(classes.add_measured(returns(0x3000), None, Some(&made)));
    assert!(classes.union(returns(0x3000), node(0x1000, 0)));
    let root = classes.find(node(0x1000, 0));
    assert_eq!(classes.class[&root].spare(thin.get_name()).claims, 1);
    let mut m = minter(&f, &mut classes);
    assert!(m.resolve(root).is_some());
    assert!(m.taken[&root].records.contains(thin.get_name()));
}

/// A function hands on what the functions it calls return; it speaks for its
/// result only when every one of them does.
#[test]
fn a_function_that_forwards_a_result_speaks_when_its_callees_do() {
    let f = core_factory();
    let made = measured(&f, &[(0, Ty::CharPtr), (8, Ty::Int)], true);
    let forward = |to: &[u64]| Summary {
        returned: Some(Returned { forwards: to.iter().map(|&k| (0, k)).collect(), ..Default::default() }),
        ..Default::default()
    };
    let constructor = Summary {
        returned: Some(Returned::default()),
        measured: BTreeMap::from([(Source::Return, made)]),
        ..Default::default()
    };
    let summaries = BTreeMap::from([
        ((0, 0x1000), constructor),
        ((0, 0x2000), forward(&[0x1000])),
        ((0, 0x3000), forward(&[0x2000, 0x1000])),
        ((0, 0x4000), forward(&[0x1000, 0x5000])),
        ((0, 0x5000), Summary::default()),
    ]);
    let speaks: Vec<u64> = speaking(&summaries).into_iter().map(|k| k.1).collect();
    assert_eq!(speaks, vec![0x1000, 0x2000, 0x3000]);
}
