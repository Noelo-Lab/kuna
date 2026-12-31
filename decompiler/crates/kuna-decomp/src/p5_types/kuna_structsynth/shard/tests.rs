//! Unit tests for the ledger as data: the replay takes the ledger's decisions,
//! a table rebuilds the same structures in another factory, the wire keeps
//! every field, and a forced hook notices a function that asks differently.

use std::rc::Rc;

use kuna_base::address::Address;

use super::*;
use crate::dtype::{type_metatype, TypeFactoryImpl};

/// A factory with the core types a real architecture mints.
fn factory() -> TypeFactoryImpl {
    let f = TypeFactoryImpl::new();
    set_core_types(&f);
    f
}

fn set_core_types(f: &TypeFactoryImpl) {
    f.set_default_alignment_map();
    f.set_max_basetype_size(8);
    for (name, size, meta, chartp) in [
        ("undefined", 1, type_metatype::TYPE_UNKNOWN, false),
        ("undefined4", 4, type_metatype::TYPE_UNKNOWN, false),
        ("undefined8", 8, type_metatype::TYPE_UNKNOWN, false),
        ("char", 1, type_metatype::TYPE_INT, true),
        ("uint4", 4, type_metatype::TYPE_UINT, false),
        ("int8", 8, type_metatype::TYPE_INT, false),
    ] {
        f.set_core_type(name, size, meta, chartp).unwrap();
    }
    f.cache_core_types().unwrap();
}

#[derive(Clone, Copy)]
enum Ty {
    CharPtr,
    Long,
    Uint,
    Bytes(int4),
}

fn ty(f: &TypeFactoryImpl, t: Ty) -> Rc<Datatype> {
    match t {
        Ty::CharPtr => {
            f.get_type_pointer(8, f.get_base(1, type_metatype::TYPE_INT).unwrap(), 1).unwrap()
        }
        Ty::Long => f.get_base(8, type_metatype::TYPE_INT).unwrap(),
        Ty::Uint => f.get_base(4, type_metatype::TYPE_UINT).unwrap(),
        Ty::Bytes(n) => {
            f.get_type_array(n, f.get_base(1, type_metatype::TYPE_UNKNOWN).unwrap()).unwrap()
        }
    }
}

/// The member list `fields_for` would build: every member named for its offset.
fn fields(f: &TypeFactoryImpl, spec: &[(int4, Ty)]) -> Vec<TypeField> {
    spec.iter()
        .enumerate()
        .map(|(i, &(off, t))| TypeField::new(i as int4, off, format!("field_0x{off:x}"), ty(f, t)))
        .collect()
}

/// A request as a worker records it, every core type held at load.
fn req(fs: &[TypeField], size: int4, unclaimed: &[(int4, int4)]) -> SynthRequest {
    SynthRequest::of(fs, size, unclaimed, &[], &AtLoad::of(&factory()))
}

fn at_load() -> Rc<AtLoad> {
    Rc::new(AtLoad::of(&factory()))
}

type Step = (Vec<(int4, Ty)>, int4, Vec<(int4, int4)>);

/// Six lookups that take every branch of the decision: a mint, an exact-shape
/// reuse, a larger layout that supersedes the first, a reader the survivor
/// answers, an unrelated shape, and a reader whose unclaimed bytes veto the
/// survivor and fall back to the superseded shape.
fn script() -> Vec<Step> {
    let pair = vec![(0, Ty::CharPtr), (8, Ty::Long)];
    let four = vec![(0, Ty::CharPtr), (8, Ty::Long), (0x10, Ty::Uint), (0x14, Ty::Uint)];
    let words = vec![(0, Ty::Long), (8, Ty::Long), (0x10, Ty::Long)];
    vec![
        (pair.clone(), 16, vec![]),
        (pair.clone(), 16, vec![]),
        (four, 24, vec![]),
        (pair.clone(), 16, vec![]),
        (words, 24, vec![]),
        (pair, 16, vec![(0x10, 4)]),
    ]
}

#[test]
fn a_replay_names_every_structure_as_the_ledger_does() {
    let live = factory();
    let mut replay = Replay::probe(&factory());
    let mut named = Vec::new();
    for (spec, size, unclaimed) in script() {
        let fs = fields(&live, &spec);
        let request = req(&fs, size, &unclaimed);
        let real =
            ledger::lookup_or_mint(&live, fs, size, &unclaimed, &[], crate::kuna_structmerge::StructMergeMode::Off).map(|t| t.get_name().to_string());
        assert_eq!(replay.lookup_or_mint(&request), real);
        named.push(real.unwrap());
    }
    assert_eq!(named, ["struct_0", "struct_0", "struct_1", "struct_1", "struct_2", "struct_0"]);
    assert_eq!(replay.superseded_names(), ledger::superseded_names(&live));
    assert_eq!(replay.superseded_names(), ["struct_0"]);
    let minted: Vec<&str> = replay.table().iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(minted, ["struct_0", "struct_1", "struct_2"]);

    let bytes = encode_table(replay.table());
    let allocation = replay.table().as_ptr();
    let minted = replay.into_table();
    assert_eq!(minted.as_ptr(), allocation);
    assert_eq!(encode_table(&minted), bytes);
    assert!(Replay::probe(&factory()).into_table().is_empty());
}

/// The sweep's lookups read the final ledger, and a layout nothing answers is
/// reported rather than minted.
#[test]
fn a_lookup_after_the_batch_answers_without_minting() {
    let f = factory();
    let mut replay = Replay::probe(&factory());
    let pair = req(&fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]), 16, &[]);
    let four = req(
        &fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long), (0x10, Ty::Uint), (0x14, Ty::Uint)]),
        24,
        &[],
    );
    assert_eq!(replay.lookup_or_mint(&pair).as_deref(), Some("struct_0"));
    assert_eq!(replay.lookup_or_mint(&four).as_deref(), Some("struct_1"));
    assert_eq!(replay.lookup(&pair), Ok(Some("struct_1".to_string())));
    let other =
        req(&fields(&f, &[(0, Ty::Long), (8, Ty::Uint), (0xc, Ty::Uint)]), 16, &[]);
    assert_eq!(replay.lookup(&other), Err(WouldMint));
    assert_eq!(replay.table().len(), 2);
}

/// A name another type already holds is skipped, exactly as the ledger's scan
/// skips it, and a held synthesized shape answers like one the run minted.
#[test]
fn a_held_name_is_never_minted_over() {
    let live = factory();
    let foreign = live.get_type_struct("struct_0").unwrap();
    let named = vec![TypeField::new(0, 0, "flags", ty(&live, Ty::Long))];
    live.set_fields_struct_raw(&foreign, named, Vec::new(), 8, 1, 0).unwrap();
    let mut replay = Replay::probe(&live);
    let fs = fields(&live, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let request = req(&fs, 16, &[]);
    let real = ledger::lookup_or_mint(&live, fs, 16, &[], &[], crate::kuna_structmerge::StructMergeMode::Off).map(|t| t.get_name().to_string());
    assert_eq!(real.as_deref(), Some("struct_1"));
    assert_eq!(replay.lookup_or_mint(&request), real);
    let again = Replay::probe(&live);
    assert_eq!(again.lookup(&request), Ok(Some("struct_1".to_string())));
}

#[test]
fn a_table_rebuilds_the_same_structures_in_another_factory() {
    let live = factory();
    let mut replay = Replay::probe(&factory());
    for (spec, size, unclaimed) in script() {
        let fs = fields(&live, &spec);
        replay.lookup_or_mint(&req(&fs, size, &unclaimed));
        ledger::lookup_or_mint(&live, fs, size, &unclaimed, &[], crate::kuna_structmerge::StructMergeMode::Off);
    }
    let other = factory();
    let table = decode_table(&encode_table(replay.table())).unwrap();
    install_table(&other, &table).unwrap();
    for (name, _) in replay.table() {
        let a = live.find_by_name(name).unwrap().unwrap();
        let b = other.find_by_name(name).unwrap().unwrap();
        assert_eq!(ledger::layout_of(&a), ledger::layout_of(&b), "{name}");
        assert_eq!(ledger::members_of(&a), ledger::members_of(&b), "{name}");
        assert_eq!(a.get_size(), b.get_size());
    }
    // A second install finds its names taken.
    assert!(install_table(&other, &table).is_err());

    // A worker that minted its own structures forgets them, and only them,
    // before it takes the table.
    let worker = factory();
    let foreign = worker.get_type_struct("struct_0").unwrap();
    let named = vec![TypeField::new(0, 0, "flags", ty(&worker, Ty::Long))];
    worker.set_fields_struct_raw(&foreign, named, Vec::new(), 8, 1, 0).unwrap();
    let held = held_names(&worker);
    assert_eq!(held, ["struct_0"]);
    let words = fields(&worker, &[(0, Ty::Long), (8, Ty::Long), (0x10, Ty::Long)]);
    ledger::lookup_or_mint(&worker, words, 24, &[], &[], crate::kuna_structmerge::StructMergeMode::Off).unwrap();
    assert!(install_table(&worker, &table).is_err());
    forget_minted(&worker, &held).unwrap();
    assert_eq!(held_names(&worker), ["struct_0"]);
    let shifted: Vec<(String, SynthRequest)> =
        table.iter().map(|(n, q)| (n.replace("struct_", "struct_1"), q.clone())).collect();
    install_table(&worker, &shifted).unwrap();

    // The replayed names are the ones a worker mints first.
    let fresh = factory();
    let held = held_names(&fresh);
    for (spec, size, unclaimed) in script().into_iter().rev() {
        let st = ledger::lookup_or_mint(&fresh, fields(&fresh, &spec), size, &unclaimed, &[], crate::kuna_structmerge::StructMergeMode::Off).unwrap();
        // The parameter's pointer keeps the structure reachable.
        fresh.get_type_pointer(8, st, 1).unwrap();
    }
    assert!(install_table(&fresh, &table).is_err());
    forget_minted(&fresh, &held).unwrap();
    assert!(held_names(&fresh).is_empty());
    assert!(fresh.dependent_order().iter().all(|t| ledger::minted_number(t).is_none()));
    install_table(&fresh, &table).unwrap();
    let minted: Vec<String> = fresh
        .dependent_order()
        .iter()
        .filter(|t| ledger::minted_number(t).is_some())
        .map(|t| t.get_name().to_string())
        .collect();
    assert_eq!(minted.len(), 3, "each replayed name exactly once: {minted:?}");
}

#[test]
fn a_field_type_is_rebuilt_only_when_it_is_the_same_type() {
    let f = factory();
    let g = factory();
    for t in [Ty::CharPtr, Ty::Long, Ty::Uint, Ty::Bytes(8)] {
        let ct = ty(&f, t);
        let recipe = TypeRecipe::of(&ct).expect("core types, pointers and byte arrays travel");
        let rebuilt = recipe.build(&g).expect("rebuilds");
        assert_eq!(TypeRecipe::of(&rebuilt), Some(recipe));
    }
    // A structure the ledger minted is named by its process, so it never travels.
    let minted =
        ledger::lookup_or_mint(&f, fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]), 16, &[], &[], crate::kuna_structmerge::StructMergeMode::Off).unwrap();
    assert_eq!(TypeRecipe::of(&minted), None);
    let to_minted = f.get_type_pointer(8, minted, 1).unwrap();
    assert_eq!(TypeRecipe::of(&to_minted), None);
    // An opaque library shell has no members, and still travels by its name.
    let file = f.get_type_struct("FILE").unwrap();
    let file_ptr = f.get_type_pointer(8, file, 1).unwrap();
    let shell = TypeRecipe::of(&file_ptr).expect("a pointer to a named shell travels");
    g.get_type_struct("FILE").unwrap();
    assert!(shell.build(&g).is_some());
    // A name the other factory does not hold is not rebuilt as something else.
    let missing = TypeRecipe::Named {
        name: "DIR".into(),
        id: 7,
        meta: type_metatype::TYPE_STRUCT.as_i32(),
        size: 216,
    };
    assert!(missing.build(&g).is_none());
}

/// The unnamed unknown a Varnode starts with is in no factory, so it travels as
/// itself: a structure whose field points at one (one function of
/// onnxruntime.dll, nine of dxcompiler.dll) is installed in another process with
/// the same layout and members, the pointer behind a pointer included. A
/// placeholder some factory has interned, or one with any other property, does
/// not pass for it.
#[test]
fn the_unknown_placeholder_travels_as_itself() {
    let f = factory();
    let g = factory();
    let stub = |n| Rc::new(Datatype::new(n, type_metatype::TYPE_UNKNOWN));
    let to_stub = f.get_type_pointer(8, stub(8), 1).unwrap();
    let twice = f.get_type_pointer(8, f.get_type_pointer(8, stub(2), 1).unwrap(), 1).unwrap();
    for ct in [Rc::clone(&to_stub), Rc::clone(&twice)] {
        let recipe = TypeRecipe::of(&ct).expect("a pointer to the placeholder travels");
        let rebuilt = recipe.build(&g).expect("rebuilds");
        assert_eq!(TypeRecipe::of(&rebuilt), Some(recipe));
        assert_eq!(rebuilt.get_ptr_to().map(|t| t.get_size()), ct.get_ptr_to().map(|t| t.get_size()));
    }
    let fs = vec![
        TypeField::new(0, 0, "field_0x0", Rc::clone(&to_stub)),
        TypeField::new(1, 8, "field_0x8", ty(&f, Ty::Long)),
    ];
    let request = SynthRequest::of(&fs, 16, &[], &[], &AtLoad::of(&f));
    assert!(request.portable());
    let mut replay = Replay::probe(&factory());
    assert_eq!(replay.lookup_or_mint(&request), Some("struct_0".to_string()));
    let minted = ledger::lookup_or_mint(&f, fs, 16, &[], &[], crate::kuna_structmerge::StructMergeMode::Off).unwrap();
    install_table(&g, &decode_table(&encode_table(replay.table())).unwrap()).unwrap();
    let installed = g.find_by_name("struct_0").unwrap().unwrap();
    assert_eq!(ledger::layout_of(&installed), ledger::layout_of(&minted));
    assert_eq!(ledger::members_of(&installed), ledger::members_of(&minted));

    let interned = f.get_base(8, type_metatype::TYPE_UNKNOWN).unwrap();
    assert!(!interned.is_unknown_placeholder(), "undefined8 is named and held");
    let mut aligned = Datatype::new(8, type_metatype::TYPE_UNKNOWN);
    aligned.alignment = 8;
    assert!(!aligned.is_unknown_placeholder());
    assert_eq!(TypeRecipe::of(&f.get_type_pointer(8, Rc::new(aligned), 1).unwrap()), None);
    assert!(stub(8).is_unknown_placeholder());
}

#[test]
fn a_record_survives_the_wire() {
    let f = factory();
    let record = FunctionRecord {
        requests: script()
            .into_iter()
            .map(|(spec, size, unclaimed)| req(&fields(&f, &spec), size, &unclaimed))
            .collect(),
        answers: vec![
            None,
            Some(("struct_3".into(), None)),
            Some(("struct_4".into(), Some(req(&fields(&f, &[(0, Ty::Long)]), 8, &[])))),
        ],
        off_script: true,
    };
    let mut bytes = vec![];
    record.encode(&mut bytes);
    bytes.extend_from_slice(b"trailing frame bytes");
    let (back, used) = FunctionRecord::decode(&bytes).unwrap();
    assert_eq!(back, record);
    assert_eq!(&bytes[used..], b"trailing frame bytes");
    assert!(FunctionRecord::decode(&bytes[..used - 1]).is_none());
}

#[test]
fn a_forced_hook_answers_in_order_and_notices_a_changed_script() {
    let f = factory();
    let first = fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let minted = ledger::lookup_or_mint(&f, first.clone(), 16, &[], &[], crate::kuna_structmerge::StructMergeMode::Off).unwrap();
    let hook = ShardHook::forcing(at_load());

    let second = fields(&f, &[(0, Ty::Long), (8, Ty::Long), (0x10, Ty::Long)]);
    hook.borrow_mut().begin(&[Some(minted.get_name().to_string()), None]);
    let a = lookup(&hook, &f, first.clone(), 16, &[], &[]);
    assert!(a.is_some_and(|t| Rc::ptr_eq(&t, &minted)));
    assert!(lookup(&hook, &f, second, 24, &[], &[]).is_none());
    let record = hook.borrow_mut().take();
    assert_eq!(record.requests.len(), 2);
    assert!(!record.off_script);

    // A repeated lookup is answered as the first one was and takes no answer.
    hook.borrow_mut().begin(&[Some(minted.get_name().to_string())]);
    assert!(lookup(&hook, &f, first.clone(), 16, &[], &[]).is_some());
    assert!(lookup(&hook, &f, first.clone(), 16, &[], &[]).is_some_and(|t| Rc::ptr_eq(&t, &minted)));
    let record = hook.borrow_mut().take();
    assert!(!record.off_script);
    assert_eq!(record.requests.len(), 2);
    assert_eq!(distinct(&record.requests).len(), 1);

    // One answer too few, one too many, and a name nobody minted.
    hook.borrow_mut().begin(&[]);
    assert!(lookup(&hook, &f, first.clone(), 16, &[], &[]).is_none());
    assert!(hook.borrow_mut().take().off_script);
    hook.borrow_mut().begin(&[None, None]);
    lookup(&hook, &f, first.clone(), 16, &[], &[]);
    lookup(&hook, &f, first.clone(), 16, &[], &[]);
    assert!(hook.borrow_mut().take().off_script);
    hook.borrow_mut().begin(&[Some("struct_9".into())]);
    assert!(lookup(&hook, &f, first, 16, &[], &[]).is_none());
    assert!(hook.borrow_mut().take().off_script);
}

#[test]
fn a_recording_hook_lets_the_ledger_answer() {
    let f = factory();
    let hook = ShardHook::recording(at_load());
    hook.borrow_mut().begin(&[]);
    let fs = fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let a = lookup(&hook, &f, fs.clone(), 16, &[], &[]).unwrap();
    let b = lookup(&hook, &f, fs.clone(), 16, &[], &[]).unwrap();
    assert!(Rc::ptr_eq(&a, &b));
    assert_eq!(a.get_name(), "struct_0");
    let record = hook.borrow_mut().take();
    assert_eq!(record.requests, vec![req(&fs, 16, &[]); 2]);
    assert!(record.requests.iter().all(SynthRequest::portable));
}

/// The header lists minted structures in the same order every run: after every
/// other type, by number.
#[test]
fn minted_structures_are_rendered_by_number() {
    let f = factory();
    let minted: Vec<Rc<Datatype>> = [
        (vec![(0, Ty::CharPtr), (8, Ty::Long)], 16),
        (vec![(0, Ty::Long), (8, Ty::Long), (0x10, Ty::Long)], 24),
        (vec![(0, Ty::Uint), (4, Ty::Uint), (8, Ty::Long)], 16),
    ]
    .into_iter()
    .map(|(spec, size)| ledger::lookup_or_mint(&f, fields(&f, &spec), size, &[], &[], crate::kuna_structmerge::StructMergeMode::Off).unwrap())
    .collect();
    let long = ty(&f, Ty::Long);
    let order = vec![
        Rc::clone(&minted[2]),
        Rc::clone(&long),
        Rc::clone(&minted[0]),
        Rc::clone(&minted[1]),
    ];
    let names: Vec<String> =
        ledger::in_name_order(order).iter().map(|t| t.get_name().to_string()).collect();
    assert_eq!(names, ["int8", "struct_0", "struct_1", "struct_2"]);
}

/// A named type the worker's load did not create is interned by some worker
/// and not by another (`pebnames` makes `PEB` the first time a function reads
/// it), so a field typed by one has no recipe and its structure cannot travel.
#[test]
fn a_type_interned_after_the_load_does_not_travel() {
    let f = factory();
    let loaded = AtLoad::of(&f);
    let peb = f.get_type_struct("PEB").unwrap();
    let named = vec![TypeField::new(0, 2, "BeingDebugged", ty(&f, Ty::Uint))];
    let peb = f.set_fields_struct_raw(&peb, named, Vec::new(), 8, 1, 0).unwrap();
    let peb_ptr = f.get_type_pointer(8, peb, 1).unwrap();
    let fs = vec![
        TypeField::new(0, 0, "field_0x0", ty(&f, Ty::Uint)),
        TypeField::new(1, 8, "field_0x8", peb_ptr),
    ];
    assert!(!SynthRequest::of(&fs, 16, &[], &[], &loaded).portable());
    assert!(SynthRequest::of(&fs, 16, &[], &[], &AtLoad::of(&f)).portable());
    assert!(req(&fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]), 16, &[]).portable());
}

/// A recording worker reports its own ledger's answer to every lookup, with
/// the lookup that minted the structure, and a name held at load stands alone.
#[test]
fn a_recording_hook_reports_its_own_answers() {
    let f = factory();
    let flags = fields(&f, &[(0, Ty::Long)]);
    ledger::lookup_or_mint(&f, flags.clone(), 8, &[], &[], crate::kuna_structmerge::StructMergeMode::Off).unwrap();
    let hook = ShardHook::recording(Rc::new(AtLoad::of(&f)));
    let pair = fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let minting = req(&pair, 16, &[]);

    hook.borrow_mut().begin(&[]);
    lookup(&hook, &f, pair.clone(), 16, &[], &[]).unwrap();
    lookup(&hook, &f, pair.clone(), 16, &[], &[]).unwrap();
    let first = hook.borrow_mut().take();
    let own = Some(("struct_1".to_string(), Some(minting.clone())));
    assert_eq!(first.answers, vec![own.clone(), own.clone()]);
    assert_eq!(first.own_answers(), Some(vec![own.clone()]));

    // A later function that reuses the structure reports the lookup that
    // minted it, not its own.
    hook.borrow_mut().begin(&[]);
    lookup(&hook, &f, pair, 16, &[(0x10, 8)], &[]);
    lookup(&hook, &f, flags, 8, &[], &[]).unwrap();
    let second = hook.borrow_mut().take();
    assert_eq!(second.answers[0], own);
    assert_eq!(second.answers[1], Some(("struct_0".to_string(), None)));

    // A repeat answered differently leaves nothing to rename by.
    let mut split = first.clone();
    split.answers[1] = None;
    assert_eq!(split.own_answers(), None);
    split.answers.pop();
    assert_eq!(split.own_answers(), None);
}

#[test]
fn a_renaming_pairs_structures_with_the_same_members() {
    let f = factory();
    let pair = req(&fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]), 16, &[]);
    let wide = req(&fields(&f, &[(0, Ty::CharPtr), (8, Ty::Uint)]), 16, &[]);
    let a = |name: &str, def: &SynthRequest| Some((name.to_string(), Some(def.clone())));
    let base = Some(("struct_0".to_string(), None));
    assert_eq!(
        renaming(&[a("struct_1", &pair), base.clone(), None], &[a("struct_7", &pair), base.clone(), None]),
        Some(vec![("struct_1".into(), "struct_7".into()), ("struct_0".into(), "struct_0".into())])
    );
    // The same name for one structure twice is one pair.
    assert!(renaming(&[a("struct_1", &pair), a("struct_1", &pair)], &[a("struct_7", &pair), a("struct_7", &pair)])
        .is_some());
    // Other members, a mint against a held name, an answer against none, a
    // held name against another, and one name for two.
    assert_eq!(renaming(&[a("struct_1", &pair)], &[a("struct_7", &wide)]), None);
    assert_eq!(renaming(&[a("struct_1", &pair)], &[base.clone()]), None);
    assert_eq!(renaming(&[a("struct_1", &pair)], &[None]), None);
    assert_eq!(renaming(&[base], &[Some(("struct_2".to_string(), None))]), None);
    assert_eq!(renaming(&[a("struct_1", &pair), a("struct_2", &pair)], &[a("struct_7", &pair), a("struct_7", &pair)]), None);
    assert_eq!(renaming(&[a("struct_1", &pair)], &[]), None);
    // A request without a recipe could be any type, so it pairs with nothing.
    let mut opaque = pair.clone();
    opaque.fields[0].ty = None;
    assert_eq!(renaming(&[a("struct_1", &opaque)], &[a("struct_7", &opaque)]), None);
}

#[test]
fn a_rename_touches_whole_identifiers_outside_literals() {
    let map = vec![("struct_1".to_string(), "struct_10".to_string()), ("struct_10".to_string(), "struct_2".to_string())];
    let keep = vec!["struct_0".to_string()];
    let r = |t: &str| rename_identifiers(t, &map, &keep);
    assert_eq!(
        r("void f(struct_1 *a0,struct_10 *a1,struct_0 *a2) // can't\n{ a0->my_struct_1 = struct_1x; }").as_deref(),
        Some("void f(struct_10 *a0,struct_2 *a1,struct_0 *a2) // can't\n{ a0->my_struct_1 = struct_1x; }")
    );
    assert_eq!(r("typedef struct struct_1 struct_1;").as_deref(), Some("typedef struct struct_10 struct_10;"));
    assert_eq!(r("/* struct_1 */ struct_1").as_deref(), Some("/* struct_10 */ struct_10"));
    assert_eq!(r("struct_").as_deref(), Some("struct_"));
    assert_eq!(r("").as_deref(), Some(""));
    // A name the renaming does not cover, and one spelled inside a literal.
    assert_eq!(r("struct_3 *p;"), None);
    assert_eq!(r("puts(\"struct_1\");"), None);
    assert_eq!(r("c = '\\''; struct_1 *p;").as_deref(), Some("c = '\\''; struct_10 *p;"));
    assert_eq!(r("s = \"a\\\"b\"; struct_1 *p;").as_deref(), Some("s = \"a\\\"b\"; struct_10 *p;"));
}

#[test]
fn the_replay_knows_the_names_held_before_the_run() {
    let live = factory();
    let foreign = live.get_type_struct("struct_1").unwrap();
    let named = vec![TypeField::new(0, 0, "flags", ty(&live, Ty::Long))];
    live.set_fields_struct_raw(&foreign, named, Vec::new(), 8, 1, 0).unwrap();
    let mut replay = Replay::probe(&live);
    assert_eq!(replay.held(), ["struct_1"]);
    replay.lookup_or_mint(&req(&fields(&live, &[(0, Ty::CharPtr), (8, Ty::Long)]), 16, &[]));
    assert_eq!(replay.table()[0].0, "struct_0");
    assert_eq!(replay.held(), ["struct_1"]);
}

/// A field that points at its own structure names a type only the minting
/// process can number, so the request is not portable and its layout spells
/// the field as a self pointer.
#[test]
fn a_self_pointing_request_is_not_portable() {
    let f = factory();
    let fs = fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let plain = SynthRequest::of(&fs, 16, &[], &[], &AtLoad::of(&f));
    assert!(plain.portable());
    let selfish = SynthRequest::of(&fs, 16, &[], &[0], &AtLoad::of(&f));
    assert!(!selfish.portable());
    assert_eq!(selfish.want.fields[0].ty, ledger::SELF_KEY);
    assert_eq!(selfish.own[0].claim.as_ref().map(|k| k.ty.as_str()), Some(ledger::SELF_KEY));
    assert!(!selfish.defines_same(&selfish.clone()));
}

/// A drive that replaces a discarded one starts from the structures the
/// discarded one found: what it minted goes, so the next mint takes the same
/// name, and a drive that minted nothing new keeps what was held. Nothing goes
/// when a callee statement was made since the mark, which may name one.
#[test]
fn a_discarded_drives_structures_go_unless_a_callee_statement_was_made_since() {
    let f = factory();
    let off = crate::kuna_structmerge::StructMergeMode::Off;
    let held = ledger::lookup_or_mint(&f, fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]), 16, &[], &[], off).unwrap();
    assert_eq!(held.get_name(), "struct_0");
    let mark = MintMark::at(&f, 0, None);

    let discarded = ledger::lookup_or_mint(&f, fields(&f, &[(0, Ty::Long), (8, Ty::Long), (0x10, Ty::Long)]), 24, &[], &[], off).unwrap();
    assert_eq!(discarded.get_name(), "struct_1");
    assert!(discard_held(&f, &mark, 0, &[], None));
    assert_eq!(held_names(&f), ["struct_0"], "the discarded drive's structure is gone, the held one stays");
    let again = ledger::lookup_or_mint(&f, fields(&f, &[(0, Ty::Uint), (8, Ty::Long)]), 16, &[], &[], off).unwrap();
    assert_eq!(again.get_name(), "struct_1", "the replacing drive mints under the discarded name");
    let after = MintMark::at(&f, 0, None);
    assert!(!discard_held(&f, &after, 0, &[], None), "a drive that minted nothing can be kept");

    assert!(!discard_held(&f, &mark, 1, &[], None), "a statement made since the mark keeps every structure");
    assert_eq!(held_names(&f), ["struct_0", "struct_1"]);
}

/// A recovered return, or a statement that replaced an earlier one, holds a
/// type and leaves the number of statements as it was. Where that type is
/// built on a structure minted since the mark, nothing goes: a later drive
/// reads the type, and the structure must still be there. A type built on a
/// structure held at the mark lets the discard go on.
#[test]
fn a_discarded_drives_structures_stay_while_a_held_type_names_one() {
    let f = factory();
    let off = crate::kuna_structmerge::StructMergeMode::Off;
    let held = ledger::lookup_or_mint(&f, fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]), 16, &[], &[], off).unwrap();
    let mark = MintMark::at(&f, 0, None);
    let minted = ledger::lookup_or_mint(&f, fields(&f, &[(0, Ty::Long), (8, Ty::Long), (0x10, Ty::Long)]), 24, &[], &[], off).unwrap();
    assert_eq!(minted.get_name(), "struct_1");
    let returned = f.get_type_pointer(8, Rc::clone(&minted), 1).unwrap();
    assert!(!discard_held(&f, &mark, 0, &[&returned], None), "a held pointer to struct_1 keeps it");
    assert_eq!(held_names(&f), ["struct_0", "struct_1"]);
    let older = f.get_type_pointer(8, Rc::clone(&held), 1).unwrap();
    assert!(discard_held(&f, &mark, 0, &[&older], None), "a pointer to struct_0, held at the mark, lets struct_1 go");
    assert_eq!(held_names(&f), ["struct_0"]);
}

struct NoImage;
impl kuna_sleigh::loadimage::LoadImage for NoImage {
    fn get_file_name(&self) -> &str {
        "none"
    }
    fn load_fill(&mut self, _ptr: &mut [u8], _addr: &Address) -> kuna_base::error::KunaResult<()> {
        Err(kuna_base::error::KunaError::data_unavail("none"))
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _adjust: i64) {}
}

/// What a variadic callee stated holds its types as another callee's statement
/// does: a structure it names stays, and one filed since the mark keeps them all.
#[test]
fn a_variadic_callees_statement_is_a_statement() {
    let context = kuna_sleigh::globalcontext::ContextInternal::new();
    let sleigh = kuna_sleigh::sleigh::Sleigh::new(Box::new(NoImage), Box::new(context));
    let mut arch = crate::architecture::Architecture::new("test:LE:64", sleigh);
    set_core_types(arch.types_impl());
    let named = |ct: &Rc<Datatype>| {
        let params = vec![(Address::new_invalid(), 8, Rc::clone(ct))];
        Rc::new(crate::kuna_protoorder::NamedParams { params, named_general: None, named_vector: None, stack_named: false, output: None })
    };
    let long = arch.types_impl().find_by_name("int8").unwrap().unwrap();
    arch.kuna_protoorder_variadic.insert((1, 0x1000), named(&long));
    let mark = MintMark::take(&arch);
    let factory = arch.types_rc();
    let types: &TypeFactoryImpl = &factory;
    let off = crate::kuna_structmerge::StructMergeMode::Off;
    let minted = ledger::lookup_or_mint(types, fields(types, &[(0, Ty::CharPtr), (8, Ty::Long)]), 16, &[], &[], off).unwrap();
    let pointer = types.get_type_pointer(8, Rc::clone(&minted), 1).unwrap();

    arch.kuna_protoorder_variadic.insert((1, 0x1000), named(&pointer));
    assert!(!discard_since(&arch, &mark), "the statement that replaced the one at the mark names struct_0");
    arch.kuna_protoorder_variadic.insert((1, 0x1000), named(&long));
    arch.kuna_protoorder_variadic.insert((1, 0x2000), named(&long));
    assert!(!discard_since(&arch, &mark), "a statement was made since the mark");
    assert_eq!(held_names(types), ["struct_0"]);

    arch.kuna_protoorder_variadic.remove(&(1, 0x2000));
    assert!(discard_since(&arch, &mark), "no statement names struct_0 any more");
    assert!(held_names(types).is_empty());
}

/// A `--jobs` worker's record keeps no lookup of a discarded drive, as the
/// factory keeps none of its structures, so the parent replays the function as
/// one process decides it: the name the discarded drive minted is minted again
/// by the replacing drive's lookup, and records that lookup as its recipe.
#[test]
fn a_recording_hook_drops_a_discarded_drives_lookups() {
    let f = factory();
    let off = crate::kuna_structmerge::StructMergeMode::Off;
    let hook = ShardHook::recording(at_load());
    hook.borrow_mut().begin(&[]);
    let kept = fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    assert_eq!(lookup(&hook, &f, kept.clone(), 16, &[], &[]).unwrap().get_name(), "struct_0");
    let mark = MintMark::at(&f, 0, Some(&hook));

    let discarded = fields(&f, &[(0, Ty::Long), (8, Ty::Long), (0x10, Ty::Long)]);
    assert_eq!(lookup(&hook, &f, discarded, 24, &[], &[]).unwrap().get_name(), "struct_1");
    assert!(discard_held(&f, &mark, 0, &[], Some(&hook)));
    let again = fields(&f, &[(0, Ty::Uint), (8, Ty::Long)]);
    assert_eq!(lookup(&hook, &f, again.clone(), 16, &[], &[]).unwrap().get_name(), "struct_1");

    let record = hook.borrow_mut().take();
    assert_eq!(record.requests, vec![req(&kept, 16, &[]), req(&again, 16, &[])]);
    assert_eq!(
        record.answers,
        vec![
            Some(("struct_0".to_string(), Some(req(&kept, 16, &[])))),
            Some(("struct_1".to_string(), Some(req(&again, 16, &[])))),
        ],
        "struct_1's recipe is the lookup that minted it again"
    );

    // When the structures stay, so does the record.
    hook.borrow_mut().begin(&[]);
    let mark = MintMark::at(&f, 0, Some(&hook));
    let stays = fields(&f, &[(0, Ty::Long), (8, Ty::Uint)]);
    assert_eq!(ledger::lookup_or_mint(&f, stays.clone(), 16, &[], &[], off).map(|t| t.get_name().to_string()), Some("struct_2".into()));
    assert!(lookup(&hook, &f, stays.clone(), 16, &[], &[]).is_some());
    assert!(!discard_held(&f, &mark, 1, &[], Some(&hook)));
    assert_eq!(hook.borrow_mut().take().requests, vec![req(&stays, 16, &[])]);
}

/// A forced worker's discarded drive hands back the answers it was given, so
/// the replacing drive's lookups take them in order and the run stays on its
/// script.
#[test]
fn a_forcing_hook_takes_back_a_discarded_drives_answers() {
    let f = factory();
    let off = crate::kuna_structmerge::StructMergeMode::Off;
    let first = fields(&f, &[(0, Ty::CharPtr), (8, Ty::Long)]);
    let second = fields(&f, &[(0, Ty::Long), (8, Ty::Long), (0x10, Ty::Long)]);
    let a = ledger::lookup_or_mint(&f, first.clone(), 16, &[], &[], off).unwrap();
    let b = ledger::lookup_or_mint(&f, second.clone(), 24, &[], &[], off).unwrap();
    let hook = ShardHook::forcing(at_load());
    hook.borrow_mut().begin(&[Some(a.get_name().to_string()), Some(b.get_name().to_string())]);
    let mark = MintMark::at(&f, 0, Some(&hook));

    // The discarded drive asks the first lookup twice and takes one answer.
    assert!(lookup(&hook, &f, first.clone(), 16, &[], &[]).is_some_and(|t| Rc::ptr_eq(&t, &a)));
    assert!(lookup(&hook, &f, first.clone(), 16, &[], &[]).is_some_and(|t| Rc::ptr_eq(&t, &a)));
    assert!(discard_held(&f, &mark, 0, &[], Some(&hook)));
    assert_eq!(held_names(&f), ["struct_0", "struct_1"], "a forced worker mints nothing, so nothing goes");

    assert!(lookup(&hook, &f, first.clone(), 16, &[], &[]).is_some_and(|t| Rc::ptr_eq(&t, &a)));
    assert!(lookup(&hook, &f, second.clone(), 24, &[], &[]).is_some_and(|t| Rc::ptr_eq(&t, &b)));
    let record = hook.borrow_mut().take();
    assert!(!record.off_script, "every answer was taken, by the replacing drive");
    assert_eq!(record.requests, vec![req(&first, 16, &[]), req(&second, 24, &[])]);
}
