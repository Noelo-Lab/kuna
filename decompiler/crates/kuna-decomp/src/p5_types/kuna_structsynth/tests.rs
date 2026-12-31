//! Unit tests for the `structsynth` option surface and the layout rules.

use super::*;
use std::collections::BTreeSet;

/// The sibling merge is a separate option; these tests hold it off.
const OFF: crate::kuna_structmerge::StructMergeMode = crate::kuna_structmerge::StructMergeMode::Off;

fn indexed_access_family(unit: u32, scales: &[Option<u64>], copies: u32) -> (Funcdata, VarnodeId) {
    use crate::context::ArchContext;
    use kuna_base::address::Address;
    use kuna_base::space::{spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};

    let mut manage = AddrSpaceManager::new();
    manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, unit, 2, 0, 1, 1));
    manage.insert_space(Rc::clone(&ram)).unwrap();
    let mut data = Funcdata::new("f", "f", Rc::new(ArchContext::new(manage)), Address::new(Rc::clone(&ram), 0x1000), 0x10000000, 0).unwrap();
    let base = data.new_varnode(8, &Address::new(Rc::clone(&ram), 0x2000), None);
    let base = data.set_input_varnode(base).unwrap();
    let index = data.new_varnode(8, &Address::new(Rc::clone(&ram), 0x3000), None);
    let index = data.set_input_varnode(index).unwrap();
    let root = data.bblocks_ref().root.unwrap();
    let block = data.bblocks_mut().new_block_basic(root);
    let mut address = base;
    for scale in scales {
        let op = data.new_op(3, Address::new(Rc::clone(&ram), 0x1000));
        data.op_set_opcode_code(op, OpCode::CPUI_PTRADD);
        data.op_set_input(op, address, 0).unwrap();
        data.op_set_input(op, index, 1).unwrap();
        let size = scale.map(|size| data.new_constant(8, size)).unwrap_or(index);
        data.op_set_input(op, size, 2).unwrap();
        address = data.new_unique_out(8, op).unwrap();
        data.op_insert_end(op, block);
    }
    for _ in 0..copies {
        let op = data.new_op(1, Address::new(Rc::clone(&ram), 0x1000));
        data.op_set_opcode_code(op, OpCode::CPUI_COPY);
        data.op_set_input(op, address, 0).unwrap();
        address = data.new_unique_out(8, op).unwrap();
        data.op_insert_end(op, block);
    }
    for pointer in [base, address] {
        let op = data.new_op(2, Address::new(Rc::clone(&ram), 0x1000));
        data.op_set_opcode_code(op, OpCode::CPUI_LOAD);
        let space = data.new_constant(4, ram.get_index() as u64);
        data.op_set_input(op, space, 0).unwrap();
        data.op_set_input(op, pointer, 1).unwrap();
        data.new_unique_out(8, op).unwrap();
        data.op_insert_end(op, block);
    }
    (data, base)
}

#[test]
fn float_pointee_requires_every_nested_stride_to_agree_without_truncation() {
    for (scales, admit) in [
        (vec![Some(8), Some(8)], true),
        (vec![Some(8), Some(4)], false),
        (vec![Some(4), Some(8)], false),
        (vec![Some(8), None], false),
        (vec![None, Some(8)], false),
        (vec![Some((1 << 32) + 8)], false),
    ] {
        let (data, base) = indexed_access_family(1, &scales, 0);
        assert_eq!(every_access_through(&data, base, 8), admit, "{scales:?}");
    }
}

#[test]
fn a_float_array_strides_in_addresses_not_bytes() {
    for (unit, stride, admit) in [(2, 4, true), (2, 8, false), (4, 2, true), (3, 2, false)] {
        let (data, base) = indexed_access_family(unit, &[Some(stride)], 0);
        assert_eq!(every_access_through(&data, base, 8), admit, "{unit} {stride}");
    }
}

#[test]
fn an_unproven_access_cannot_hide_beside_a_proven_access() {
    let (data, base) = indexed_access_family(1, &[], MAX_PEEL_DEPTH + 1);
    assert!(!every_access_through(&data, base, 8));
}

#[test]
fn option_parses_every_mode_and_rejects_anything_else() {
    assert_eq!(OptionStructSynth.apply("off").unwrap().0, StructSynthMode::Off);
    assert_eq!(OptionStructSynth.apply("param").unwrap().0, StructSynthMode::Param);
    assert_eq!(OptionStructSynth.apply("locals").unwrap().0, StructSynthMode::Locals);
    assert_eq!(OptionStructSynth.apply("all").unwrap().0, StructSynthMode::All);
    assert!(OptionStructSynth.apply("on").is_err());
    assert!(OptionStructSynth.apply("global").is_err());
}

#[test]
fn locals_and_all_measure_returned_pointers_and_only_all_also_nests() {
    assert!(StructSynthMode::Locals.fires() && StructSynthMode::Locals.locals());
    assert!(!StructSynthMode::Locals.nests());
    assert!(StructSynthMode::All.locals() && StructSynthMode::All.nests());
    for m in [StructSynthMode::Off, StructSynthMode::Param, StructSynthMode::Nest] {
        assert!(!m.locals(), "{m:?}");
    }
}

/// `tar`'s xattr buffer takes "SCHILY.xattr." as an 8-, a 4- and a 1-byte
/// store; a record's initializer stores small integers, a flag character, or
/// zero, and zero says nothing either way.
#[test]
fn a_stored_constant_reads_as_text_only_when_its_bytes_are_characters() {
    assert_eq!(bytes_text(b"SCHILY.x"), Some(true));
    assert_eq!(bytes_text(b"attr"), Some(true));
    assert_eq!(bytes_text(b"."), Some(true));
    assert_eq!(bytes_text(b".\0"), Some(true), "a character and its terminator");
    assert_eq!(bytes_text(&[0; 8]), None);
    assert_eq!(bytes_text(&[1, 0, 0, 0]), Some(false));
    assert_eq!(bytes_text(&[0xff; 4]), Some(false));
    assert_eq!(bytes_text(b"A\0\0\0\0\0\0\0"), Some(false), "one character in eight bytes is a number");
}

/// A text store marks the base; any other access, or a store of something
/// that is not text, keeps it a record candidate. Zero is neither.
#[test]
fn only_a_base_whose_every_access_is_text_is_a_string_buffer() {
    let mut buf = Evidence::default();
    buf.text_store = true;
    assert!(buf.text_store && !buf.other_access);
    let mut rec = Evidence::default();
    rec.text_store = true;
    rec.other_access = true;
    let mut merged = Evidence::default();
    merged.absorb(&buf);
    assert!(merged.text_store && !merged.other_access);
    merged.absorb(&rec);
    assert!(merged.other_access, "absorb carries the other base's accesses");
}

#[test]
fn off_does_not_fire_and_param_does() {
    assert!(!StructSynthMode::Off.fires());
    assert!(StructSynthMode::Param.fires());
    assert_eq!(StructSynthMode::default(), StructSynthMode::Off);
}

#[test]
fn nest_fires_and_is_the_only_mode_that_nests() {
    assert_eq!(OptionStructSynth.apply("nest").unwrap().0, StructSynthMode::Nest);
    assert!(StructSynthMode::Nest.fires());
    assert!(StructSynthMode::Nest.nests());
    assert!(!StructSynthMode::Param.nests());
    assert!(!StructSynthMode::Off.nests());
}

/// A factory with the core types a real architecture mints.
fn core_factory() -> crate::dtype::TypeFactoryImpl {
    let f = crate::dtype::TypeFactoryImpl::new();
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

/// Every load of one field is a value of the field's type, so their accesses
/// are merged exactly as if they had all been made through one base: widest
/// wins, a sign contest stays contested, and negative evidence carries over.
#[test]
fn absorbed_evidence_is_the_replay_of_every_access() {
    let f = core_factory();
    let long = f.get_base(8, type_metatype::TYPE_INT).unwrap();
    let int4 = f.get_base(4, type_metatype::TYPE_INT).unwrap();
    let uint4 = f.get_base(4, type_metatype::TYPE_UINT).unwrap();
    let mut first = Evidence::default();
    first.record(0, 8, Some(Rc::clone(&long)));
    first.record(8, 4, Some(Rc::clone(&int4)));
    let mut second = Evidence::default();
    second.record(8, 4, Some(Rc::clone(&uint4)));
    second.record(8, 2, None);
    second.record(0x10, 1, None);
    second.phi_reached = true;

    let mut merged = Evidence::default();
    merged.absorb(&first);
    merged.absorb(&second);
    let mut replay = Evidence::default();
    replay.record(0, 8, Some(Rc::clone(&long)));
    replay.record(8, 4, Some(Rc::clone(&int4)));
    replay.record(8, 4, Some(Rc::clone(&uint4)));
    replay.record(8, 2, None);
    replay.record(0x10, 1, None);

    assert_eq!(merged.slots.keys().collect::<Vec<_>>(), replay.slots.keys().collect::<Vec<_>>());
    for (off, slot) in merged.slots.iter() {
        let want = &replay.slots[off];
        assert_eq!(slot.width, want.width, "width at {off:#x}");
        assert_eq!(slot.committed().is_some(), want.committed().is_some(), "commitment at {off:#x}");
    }
    assert!(merged.slots[&8].committed().is_none(), "a signed and an unsigned load stay contested");
    assert!(merged.phi_reached, "one loop-carried load declines the whole field");

    // The first access of a width names its type, even when it has none.
    let mut untyped_first = Evidence::default();
    untyped_first.record(0, 8, None);
    let mut typed = Evidence::default();
    typed.record(0, 8, Some(Rc::clone(&long)));
    let mut replay_untyped = Evidence::default();
    replay_untyped.record(0, 8, None);
    replay_untyped.record(0, 8, Some(Rc::clone(&long)));
    let mut merged_untyped = Evidence::default();
    merged_untyped.absorb(&untyped_first);
    merged_untyped.absorb(&typed);
    assert_eq!(merged_untyped.slots[&0].ctype.is_some(), replay_untyped.slots[&0].ctype.is_some());
    assert!(!merged.dynamic_offset && !merged.integer_use);
}

/// grep's kwset `treenext`: a tree node's `llink` holds a node. The record is
/// minted around its own shell, its layout spells the field as a self pointer,
/// the same measurement is answered by it, and a reader that measured a plain
/// pointer at that offset is a different record.
#[test]
fn a_record_that_points_at_itself_is_minted_around_its_shell() {
    let f = core_factory();
    let long = f.get_base(8, type_metatype::TYPE_INT).unwrap();
    let ulong_ptr = f.get_type_pointer(8, f.get_base(8, type_metatype::TYPE_UINT).unwrap(), 1).unwrap();
    let fields = vec![
        TypeField::new(0, 0, "field_0x0", Rc::clone(&ulong_ptr)),
        TypeField::new(1, 8, "field_0x8", Rc::clone(&ulong_ptr)),
        TypeField::new(2, 0x10, "field_0x10", Rc::clone(&long)),
    ];
    let st = ledger::lookup_or_mint(&f, fields.clone(), 0x18, &[], &[0, 8], OFF).unwrap();
    assert!(!st.is_incomplete());
    for i in 0..2 {
        let pointee = st.get_field(i).unwrap().field_type.get_ptr_to().unwrap();
        assert_eq!(pointee.get_name(), st.get_name());
        assert!(pointee.is_incomplete(), "the self pointer names the shell");
    }
    let layout = ledger::layout_of(&st).unwrap();
    assert_eq!(layout.fields[0].ty, ledger::SELF_KEY);
    assert_eq!(layout.fields[1].ty, ledger::SELF_KEY);
    assert_eq!(layout, ledger::layout_of_fields(&fields, 0x18, &[0, 8]));

    let again = ledger::lookup_or_mint(&f, fields.clone(), 0x18, &[], &[0, 8], OFF).unwrap();
    assert!(Rc::ptr_eq(&again, &st));
    let plain = ledger::lookup_or_mint(&f, fields, 0x18, &[], &[], OFF).unwrap();
    assert_ne!(plain.get_name(), st.get_name());
}

/// A value loaded through the self pointer names the shell, which has no
/// members; the value type resolves to the completed record so the reads
/// through it render as fields. Nothing else resolves.
#[test]
fn only_a_records_own_shell_resolves_to_the_record() {
    let f = core_factory();
    let long = f.get_base(8, type_metatype::TYPE_INT).unwrap();
    let fields = vec![
        TypeField::new(0, 0, "field_0x0", f.get_type_pointer(8, Rc::clone(&long), 1).unwrap()),
        TypeField::new(1, 8, "field_0x8", Rc::clone(&long)),
    ];
    let st = ledger::lookup_or_mint(&f, fields, 0x10, &[], &[0], OFF).unwrap();
    let shell_ptr = Rc::clone(&st.get_field(0).unwrap().field_type);
    let resolved = resolve_self_pointer(&f, &shell_ptr).unwrap();
    assert!(Rc::ptr_eq(&resolved.get_ptr_to().unwrap(), &st));
    assert_eq!(resolved.get_size(), 8);

    let complete = f.get_type_pointer(8, Rc::clone(&st), 1).unwrap();
    assert!(resolve_self_pointer(&f, &complete).is_none(), "already the completed record");
    let orphan = f.get_type_struct("struct_7").unwrap();
    let orphan_ptr = f.get_type_pointer(8, orphan, 1).unwrap();
    assert!(resolve_self_pointer(&f, &orphan_ptr).is_none(), "a shell with no completed record");
    assert!(resolve_self_pointer(&f, &long).is_none());
}

#[test]
fn a_constant_offset_sign_extends_by_its_own_width() {
    assert_eq!(sign_extend(0xff, 1), -1);
    assert_eq!(sign_extend(0xfff8, 2), -8);
    assert_eq!(sign_extend(8, 8), 8);
    assert_eq!(sign_extend(0x7f, 1), 127);
}

/// The widest access at one offset wins: a narrower field would lose the field
/// name entirely at the wide access site, while a wider one only adds a cast.
#[test]
fn the_widest_access_wins_an_offset() {
    let mut e = Evidence::default();
    e.record(8, 4, None);
    e.record(8, 8, None);
    assert_eq!(e.slots[&8].width, 8);
    e.record(8, 1, None);
    assert_eq!(e.slots[&8].width, 8);
}

/// Howard NDSS'11 §4.5: one uniform width over a contiguous run reads as an
/// array, and the less common layout is the one to prefer.
#[test]
fn a_uniform_contiguous_run_reads_as_an_array() {
    let mut fill = Evidence::default();
    for off in [0, 8, 16, 24] {
        fill.record(off, 8, None);
    }
    assert!(is_array_shaped(&fill, 8));

    let mut layout = Evidence::default();
    layout.record(0, 8, None);
    layout.record(8, 4, None);
    layout.record(0xc, 4, None);
    assert!(!is_array_shaped(&layout, 8));

    // A pair of pointer-sized fields is a record far more often than a `long[2]`.
    let mut two_words = Evidence::default();
    two_words.record(0, 8, None);
    two_words.record(8, 8, None);
    assert!(!is_array_shaped(&two_words, 8));

    // `int pipefds[2]` and `arg[0]`/`arg[1]` over a `char *` are arrays.
    let mut two_ints = Evidence::default();
    two_ints.record(0, 4, None);
    two_ints.record(4, 4, None);
    assert!(is_array_shaped(&two_ints, 8));
    let mut two_chars = Evidence::default();
    two_chars.record(0, 1, None);
    two_chars.record(1, 1, None);
    assert!(is_array_shaped(&two_chars, 8));

    // Two sub-pointer offsets with a gap are weak evidence either way.
    let mut gapped = Evidence::default();
    gapped.record(0, 4, None);
    gapped.record(8, 4, None);
    assert!(!is_array_shaped(&gapped, 8));

    // A pair as wide as a pointer: two addresses of a word space, or two
    // pointers of a byte space.
    let mut pair = Evidence::default();
    pair.record(0, 2, None);
    pair.record(2, 2, None);
    for (unit, array) in [(1, false), (2, true)] {
        pair.unit = unit;
        assert_eq!(is_array_shaped(&pair, 2), array, "unit {unit}");
    }
}

/// (kuna `calleevote fields`) One field at a constant offset other than zero, a
/// word or wider, is a lone field; offset 0, a byte or halfword, a second field,
/// or an address derived from the base that a loop steps through (`argv[1]`
/// read, then `argv + 2` walked) is not.
#[test]
fn a_lone_field_is_one_wide_access_away_from_the_base() {
    let one = |off, width| {
        let mut e = Evidence::default();
        e.record(off, width, None);
        e
    };
    assert!(is_lone_field(&one(0x10, 8)));
    assert!(is_lone_field(&one(0x5c, 4)));
    assert!(!is_lone_field(&one(0, 8)));
    assert!(!is_lone_field(&one(0x3c, 1)));
    assert!(!is_lone_field(&one(0x3c, 2)));
    let mut two = one(0x10, 8);
    two.record(0x18, 8, None);
    assert!(!is_lone_field(&two));
    let mut walked = one(0x8, 8);
    walked.derived_walk = true;
    assert!(!is_lone_field(&walked));
}

/// A buffer the function does not write every byte of is still a buffer.
/// Demanding exact contiguity made a `char[5]` written at 0, 1, 3 and 4 a
/// four-field structure; three or more offsets on the grid is the array
/// evidence below pointer width, gap or no gap.
#[test]
fn one_untouched_byte_does_not_make_a_buffer_a_record() {
    let mut buf = Evidence::default();
    for off in [0, 1, 3, 4] {
        buf.record(off, 1, None);
    }
    assert!(is_array_shaped(&buf, 8));

    // At pointer width a gap does break the run: a record whose observed
    // members are pointer-sized with an untouched one between them is the
    // common case -- gnulib's `struct hash_table` read at 0, 0x10 and 0x28.
    let mut record = Evidence::default();
    for off in [0, 0x10, 0x28] {
        record.record(off, 8, None);
    }
    assert!(!is_array_shaped(&record, 8));

    // Off the grid entirely is not a run at all.
    let mut off_grid = Evidence::default();
    off_grid.record(0, 4, None);
    off_grid.record(4, 4, None);
    off_grid.record(0xa, 4, None);
    assert!(!is_array_shaped(&off_grid, 8));
}

/// An access inside a wider access's byte range cannot become its own field:
/// the C compiler would place it after the wider one and move every later
/// field. It is pruned to a hole and renders as the raw cast form instead.
#[test]
fn an_access_inside_a_wider_one_is_pruned_to_a_hole() {
    // `unsigned long lo = *(unsigned long *)p; int hi = *(int *)(p + 4);
    //  *(unsigned long *)(p + 8) = lo + hi;`
    let mut e = Evidence::default();
    e.record(0, 8, None);
    e.record(4, 4, None);
    e.record(8, 8, None);
    e.prune();
    assert_eq!(e.slots.keys().copied().collect::<Vec<_>>(), vec![0, 8]);
    // Two surviving 8-byte fields, no filler, and the structure ends at 16.
    assert_eq!(layout_plan(&e.slots).unwrap(), (vec![(0, 8, false), (8, 8, false)], 16));
}

/// A field whose offset its own alignment does not divide is padded forward by
/// the compiler, so it is pruned as well.
#[test]
fn a_misaligned_offset_is_not_a_field() {
    let mut e = Evidence::default();
    e.record(0, 4, None);
    e.record(0x18, 4, None);
    e.record(0x1c, 8, None);
    e.record(0x28, 8, None);
    e.prune();
    assert_eq!(e.slots.keys().copied().collect::<Vec<_>>(), vec![0, 0x18, 0x28]);
    // The pruned 0x1c access is inside the 0x4..0x18 filler, and the structure
    // ends at the last surviving field rather than at the pruned access.
    assert_eq!(
        layout_plan(&e.slots).unwrap(),
        (vec![(0, 4, false), (4, 0x14, true), (0x18, 4, false), (0x1c, 0xc, true), (0x28, 8, false)], 0x30)
    );
}

/// A 3-byte access cannot be a field: the exported header spells the
/// decompiler's 3-byte `undefined3` as a 4-byte `unsigned int`, which would move
/// every field after it.  Restricting the widths this way is also what makes the
/// surviving layout provably overlap-free -- two naturally aligned power-of-two
/// ranges either nest or are disjoint.
#[test]
fn an_access_the_header_cannot_spell_at_its_own_width_is_not_a_field() {
    let mut e = Evidence::default();
    e.record(0, 8, None);
    e.record(8, 3, None);
    e.record(0x10, 8, None);
    e.prune();
    assert_eq!(e.slots.keys().copied().collect::<Vec<_>>(), vec![0, 0x10]);
    // The 3-byte access is inside an 8-byte filler, so offset 8 still names a
    // declared member.
    assert_eq!(
        layout_plan(&e.slots).unwrap(),
        (vec![(0, 8, false), (8, 8, true), (0x10, 8, false)], 0x18)
    );
}

/// The misaligned half of an 8-byte pair overlapping an 8-byte field is pruned
/// by the alignment rule, leaving one field.
#[test]
fn a_misaligned_wide_access_over_a_field_leaves_one_field() {
    let mut e = Evidence::default();
    e.record(0, 8, None);
    e.record(4, 8, None);
    e.prune();
    assert_eq!(e.slots.keys().copied().collect::<Vec<_>>(), vec![0]);
}

/// The optimized `int fd[2]`: one 8-byte save/restore of the pair plus the two
/// 4-byte element accesses. The widths differ, so the uniform-run rule says
/// nothing -- the layout rule is what declines it, by leaving one field.
#[test]
fn a_saved_int_pair_collapses_to_one_field() {
    // sort O2 `rpl_pipe2`: `pipe(fd); close(fd[0]); close(fd[1]);` with the
    // pair saved and restored as one 8-byte word.
    let mut e = Evidence::default();
    e.record(0, 8, None);
    e.record(0, 4, None);
    e.record(4, 4, None);
    e.prune();
    assert_eq!(e.slots.keys().copied().collect::<Vec<_>>(), vec![0]);
    // One field is not a layout, so `accepts` declines on `slots.len() < 2`.
    assert!(e.slots.len() < 2);
}

/// A well-formed layout survives pruning untouched.
#[test]
fn a_disjoint_aligned_layout_is_left_alone() {
    let mut e = Evidence::default();
    e.record(0, 8, None);
    e.record(8, 4, None);
    e.record(0xc, 4, None);
    e.record(0x10, 8, None);
    e.prune();
    assert_eq!(e.slots.keys().copied().collect::<Vec<_>>(), vec![0, 8, 0xc, 0x10]);
}

/// The plateau flag `structsynth` gates on has to latch on a pass that changed
/// nothing even when it is the FIRST pass: a lattice that never needed to move
/// is still a decided one, and gating on "at least one pass changed something"
/// would decline such a function forever.
#[test]
fn the_plateau_latches_when_the_first_pass_changes_nothing() {
    use kuna_base::address::Address;
    use kuna_base::space::{
        addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
    };
    use std::rc::Rc;

    use crate::action::ActionContext;
    use crate::context::ArchContext;
    use crate::coreaction_render::ActionInferTypes;

    let mut manage = AddrSpaceManager::new();
    manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    manage
        .insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
    let glb = Rc::new(ArchContext::new(manage));
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let entry = Address::new(ram, 0x1000);
    let mut fd = Funcdata::new("settled", "settled", glb, entry, 0x1000_0000, 0x40).unwrap();
    fd.set_type_recovery(true);
    assert!(fd.start_type_recovery());
    assert!(!fd.kuna_infertypes_settled());

    // A function with nothing to propagate: the first pass changes nothing.
    let mut infer = ActionInferTypes::boxed("typerecovery");
    let mut ctx = ActionContext::new();
    infer.apply(&mut fd, &mut ctx);
    assert!(fd.kuna_infertypes_settled());
}

/// The structure ends at its last surviving field, not at the furthest byte any
/// access touched.  One misaligned far access used to carry the size with it:
/// `*(int *)(p + 0x10001)` alongside two 8-byte fields declared a 64 KB type for
/// a 16-byte object.
#[test]
fn a_pruned_far_access_does_not_carry_the_size() {
    let mut e = Evidence::default();
    e.record(0, 8, None);
    e.record(8, 8, None);
    e.record(0x10001, 4, None);
    e.prune();
    assert_eq!(e.slots.keys().copied().collect::<Vec<_>>(), vec![0, 8]);
    let (plan, size) = layout_plan(&e.slots).unwrap();
    assert_eq!(size, 16);
    assert!(plan.iter().all(|(_, _, filled)| !filled), "no filler in a dense layout");
}

/// Every byte of the structure belongs to a member, so every offset the printer
/// can name is one the exported header declares.  `printc` invents the name
/// `field_0x<hex>` for an offset inside the structure that no field covers
/// (`printc.cc:1015-1033`), while the header would render that gap as
/// `undefined1 _pad<hex>[N]`.
#[test]
fn a_hole_becomes_a_named_member_at_its_own_offset() {
    let mut e = Evidence::default();
    e.record(0, 4, None);
    e.record(4, 4, None);
    e.record(0x28, 8, None);
    e.record(0x30, 8, None);
    e.prune();
    let (plan, size) = layout_plan(&e.slots).unwrap();
    assert_eq!(size, 0x38);
    // The 8..0x28 gap -- which `&p->field_0x8` names in the body -- is a member.
    assert!(plan.contains(&(8, 0x20, true)), "the hole at 8 is a member: {plan:?}");
    // No byte is left over.
    let mut next = 0;
    for (off, width, _) in &plan {
        assert_eq!(*off, next, "layout is dense: {plan:?}");
        next = off + width;
    }
    assert_eq!(next, size);
}


/// The structure's size is a multiple of its own alignment, as a C compiler
/// would make it.  `chibios`'s `chPipeReset` indexes its parameter, and a
/// structure the decompiler sizes 0x15 while the compiler sizes 0x18 puts
/// `a0[1]` at two different addresses.
#[test]
fn the_size_is_rounded_up_to_the_widest_field() {
    let mut e = Evidence::default();
    e.record(0, 4, None);
    e.record(8, 4, None);
    e.record(0x14, 1, None);
    e.prune();
    let (plan, size) = layout_plan(&e.slots).unwrap();
    assert_eq!(size, 0x18);
    assert_eq!(plan.last(), Some(&(0x15, 3, true)), "the tail is filler too: {plan:?}");
}

/// A field commits to a signedness only when every access of its width does.
/// `find`'s `consider_visiting` reads `fts_info` (offset 0x68) into signed
/// comparisons and, with `movzwl`, into a call whose extension the call
/// absorbed; a `short` field would make that argument sign-extend.
#[test]
fn accesses_that_disagree_on_sign_leave_the_field_undefined() {
    use crate::dtype::TypeFactoryImpl;
    let f = TypeFactoryImpl::new();
    f.set_default_alignment_map();
    f.set_max_basetype_size(8);
    let short = f.get_base(2, type_metatype::TYPE_INT).unwrap();
    let ushort = f.get_base(2, type_metatype::TYPE_UINT).unwrap();
    let undef2 = f.get_base(2, type_metatype::TYPE_UNKNOWN).unwrap();
    let int4 = f.get_base(4, type_metatype::TYPE_INT).unwrap();
    let ptr = f.get_type_pointer(8, f.get_base(1, type_metatype::TYPE_INT).unwrap(), 1).unwrap();
    let void_ptr = f.get_type_pointer(8, f.get_base(1, type_metatype::TYPE_UNKNOWN).unwrap(), 1).unwrap();

    for (first, second) in [(&short, &undef2), (&undef2, &short), (&short, &ushort)] {
        let mut e = Evidence::default();
        e.record(0x68, 2, Some(Rc::clone(first)));
        e.record(0x68, 2, Some(Rc::clone(second)));
        e.record(0x68, 2, Some(Rc::clone(&short)));
        assert!(e.slots[&0x68].committed().is_none(), "a contested sign stays contested");
    }

    let mut agree = Evidence::default();
    agree.record(8, 4, Some(Rc::clone(&int4)));
    agree.record(8, 4, Some(Rc::clone(&int4)));
    assert!(agree.slots[&8].committed().is_some(), "agreeing accesses keep their type");

    let mut pointers = Evidence::default();
    pointers.record(0, 8, Some(Rc::clone(&ptr)));
    pointers.record(0, 8, Some(Rc::clone(&void_ptr)));
    assert!(pointers.slots[&0].committed().is_some(), "pointer spellings are not sign evidence");

    // `find`'s `sub_f620`: a pointer field also read as `long` and `unsigned long`
    // has no sign to get wrong, so it stays a pointer.
    let long = f.get_base(8, type_metatype::TYPE_INT).unwrap();
    let ulong = f.get_base(8, type_metatype::TYPE_UINT).unwrap();
    let mut ptr_first = Evidence::default();
    for t in [&ptr, &long, &ulong] {
        ptr_first.record(8, 8, Some(Rc::clone(t)));
    }
    assert!(ptr_first.slots[&8].committed().is_some_and(|t| t.get_metatype() == type_metatype::TYPE_PTR));

    let mut widened = Evidence::default();
    widened.record(0x68, 2, Some(Rc::clone(&short)));
    widened.record(0x68, 2, Some(Rc::clone(&undef2)));
    widened.record(0x68, 4, Some(Rc::clone(&int4)));
    assert!(widened.slots[&0x68].committed().is_some(), "a wider access starts a new contest");
}

/// A float and a non-float of one width are a union member read two ways, so the
/// field is raw bytes: a `long` or `undefined8` field read as `double` prints a
/// value conversion of bits the binary reinterprets, and a byte array makes the
/// read cast the address instead.
#[test]
fn a_float_and_an_integer_of_one_width_make_the_field_raw_bytes() {
    use crate::dtype::TypeFactoryImpl;
    let f = TypeFactoryImpl::new();
    f.set_default_alignment_map();
    f.set_max_basetype_size(8);
    let double = f.get_base(8, type_metatype::TYPE_FLOAT).unwrap();
    let long = f.get_base(8, type_metatype::TYPE_INT).unwrap();
    let ulong = f.get_base(8, type_metatype::TYPE_UINT).unwrap();
    let undef8 = f.get_base(8, type_metatype::TYPE_UNKNOWN).unwrap();
    let int4 = f.get_base(4, type_metatype::TYPE_INT).unwrap();
    let ptr = f.get_type_pointer(8, f.get_base(1, type_metatype::TYPE_INT).unwrap(), 1).unwrap();

    for other in [&long, &undef8, &ptr] {
        for (first, second) in [(&double, other), (other, &double)] {
            let mut e = Evidence::default();
            e.record(0, 4, Some(Rc::clone(&int4)));
            e.record(8, 8, Some(Rc::clone(first)));
            e.record(8, 8, Some(Rc::clone(second)));
            let slot = &e.slots[&8];
            assert!(slot.reinterpreted() && slot.committed().is_none(), "{} beside {}", first.get_name(), second.get_name());
            let (plan, size) = layout_plan(&e.slots).unwrap();
            assert_eq!(size, 0x10);
            assert!(plan.contains(&(8, 8, true)), "the union member is filler: {plan:?}");
        }
    }

    // A sign contest that already cleared the type does not hide a later float.
    let mut late = Evidence::default();
    late.record(8, 8, Some(Rc::clone(&long)));
    late.record(8, 8, Some(Rc::clone(&ulong)));
    late.record(8, 8, Some(Rc::clone(&double)));
    assert!(late.slots[&8].reinterpreted());

    let mut floats = Evidence::default();
    floats.record(8, 8, Some(Rc::clone(&double)));
    floats.record(8, 8, Some(Rc::clone(&double)));
    floats.record(8, 4, Some(Rc::clone(&int4)));
    assert!(!floats.slots[&8].reinterpreted(), "a narrower access is not this field's evidence");
    assert!(floats.slots[&8].committed().is_some(), "agreeing float accesses keep their type");
}

/// Bytes a function dereferenced without a typed field of its own are what the
/// ledger keeps a container's members off: the accesses the prune dropped (an
/// unaligned word) and a field read as raw bytes (a union member read as a
/// `double` and as a `long`, which a container's `long` field would print as a
/// value conversion).
#[test]
fn unclaimed_ranges_cover_pruned_accesses_and_raw_byte_fields() {
    use crate::dtype::TypeFactoryImpl;
    let f = TypeFactoryImpl::new();
    f.set_default_alignment_map();
    f.set_max_basetype_size(8);
    let double = f.get_base(8, type_metatype::TYPE_FLOAT).unwrap();
    let long = f.get_base(8, type_metatype::TYPE_INT).unwrap();
    let uint = f.get_base(4, type_metatype::TYPE_UINT).unwrap();
    let mut e = Evidence::default();
    e.record(0, 4, Some(Rc::clone(&uint)));
    e.record(7, 4, Some(Rc::clone(&uint)));
    e.record(0x10, 8, Some(Rc::clone(&double)));
    e.record(0x10, 8, Some(Rc::clone(&long)));
    e.record(0x18, 8, Some(Rc::clone(&long)));
    e.prune();
    let mut got = e.unclaimed_ranges();
    got.sort();
    assert_eq!(got, vec![(7, 4), (0x10, 8)]);
}

/// The `rax` a call returns overlaps the `eax` an `int` function returns, so
/// storage is matched by its bytes, not by an exact size.
#[test]
fn storage_overlaps_by_bytes_not_by_exact_size() {
    assert!(overlaps(0, 8, 0, 4));
    assert!(overlaps(0, 4, 0, 8));
    assert!(overlaps(4, 4, 0, 8));
    assert!(!overlaps(8, 8, 0, 8));
    assert!(!overlaps(0x10, 8, 0, 8));
}

/// `sortlines` reads a queue node up to its byte at 0x54 and takes the mutex
/// at 0x58: an address formed at or past the extent is past every access, a
/// dropped access included.
#[test]
fn extent_is_where_the_last_access_ends_dropped_or_not() {
    let mut e = Evidence::default();
    e.record(0, 8, None);
    e.record(0x50, 4, None);
    e.record(0x54, 1, None);
    assert_eq!(e.extent(), 0x55);
    e.unclaimed.push((0x60, 8));
    assert_eq!(e.extent(), 0x68);
}

/// (kuna `structheadless`) `ls`'s `sub_53e7` reads `struct fileinfo` at 0x30,
/// 0xac and 0xb9 and never at 0: a record only when the headless rule admits
/// it, and still held to every other condition -- an index, or a uniform run of
/// one width, declines it as it declines any record.
#[test]
fn a_record_read_only_past_its_start_needs_the_headless_rule() {
    use kuna_base::address::Address;
    use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};
    use std::rc::Rc;

    use crate::context::ArchContext;
    use crate::dtype::TypeFactory;

    let mut manage = AddrSpaceManager::new();
    manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    manage
        .insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
    let glb = Rc::new(ArchContext::new(manage));
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let fd = Funcdata::new("headless", "headless", glb, Address::new(ram, 0x53e7), 0x1000_0000, 0x40).unwrap();

    let f = core_factory();
    let voidp = f.get_type_pointer(8, f.get_type_void().unwrap(), 1).unwrap();
    let mut e = Evidence::default();
    e.record(0x30, 4, None);
    e.record(0xac, 4, None);
    e.record(0xb9, 1, None);
    assert!(!accepts_record(&fd, &voidp, &e, true, false), "no access at offset 0");
    assert!(accepts_record(&fd, &voidp, &e, true, true));

    let mut indexed = e.clone();
    indexed.dynamic_offset = true;
    assert!(!accepts_record(&fd, &voidp, &indexed, true, true));

    let mut run = Evidence::default();
    for off in [8, 0x10, 0x18] {
        run.record(off, 8, None);
    }
    assert!(!accepts_record(&fd, &voidp, &run, true, true), "a uniform run is an array");

    let mut one = Evidence::default();
    one.record(0x3c, 1, None);
    assert!(!accepts_record(&fd, &voidp, &one, true, true), "one narrow field is no record");
}

#[test]
fn bases_ask_in_the_order_their_varnodes_were_created() {
    use crate::context::ArchContext;
    use kuna_base::address::Address;
    use kuna_base::space::{spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};

    let mut manage = AddrSpaceManager::new();
    manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, 0, 1, 1));
    manage.insert_space(Rc::clone(&ram)).unwrap();
    let mut data = Funcdata::new("f", "f", Rc::new(ArchContext::new(manage)), Address::new(Rc::clone(&ram), 0x1000), 0x10000000, 0).unwrap();
    let freed = data.new_varnode(8, &Address::new(Rc::clone(&ram), 0x2000), None);
    let older = data.new_varnode(8, &Address::new(Rc::clone(&ram), 0x2008), None);
    data.delete_varnode(freed).unwrap();
    let newer = data.new_varnode(8, &Address::new(Rc::clone(&ram), 0x2010), None);
    assert!(newer < older, "the newer Varnode reuses the freed, lower slot");
    let raw: BTreeMap<VarnodeId, Evidence> =
        [(older, Evidence::default()), (newer, Evidence::default())].into_iter().collect();
    let order: Vec<VarnodeId> = by_creation(&data, &raw).into_iter().map(|(vn, _)| *vn).collect();
    assert_eq!(order, vec![older, newer]);
}

/// A caller that reads bytes a callee's headless record leaves as filler -- its
/// first member, most often -- reads what that record never claimed.
#[test]
fn a_read_of_a_headless_records_filler_is_a_read_it_never_claimed() {
    use crate::context::ArchContext;
    use crate::kuna_structheadless::{reads_filler, StructHeadlessMode};
    use kuna_base::address::Address;
    use kuna_base::space::{spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};

    let f = core_factory();
    let byte = f.get_base(1, type_metatype::TYPE_UNKNOWN).unwrap();
    let long = f.get_base(8, type_metatype::TYPE_INT).unwrap();
    let uint4 = f.get_base(4, type_metatype::TYPE_UINT).unwrap();
    let fields = vec![
        TypeField::new(0, 0, "field_0x0", f.get_type_array(8, Rc::clone(&byte)).unwrap()),
        TypeField::new(1, 8, "field_0x8", Rc::clone(&long)),
        TypeField::new(2, 0x10, "field_0x10", Rc::clone(&uint4)),
    ];
    let st = ledger::lookup_or_mint(&f, fields, 0x18, &[], &[], OFF).unwrap();
    let vote = f.get_type_pointer(8, st, 1).unwrap();
    for (mode, fires) in [(StructHeadlessMode::Any, true), (StructHeadlessMode::Closed, true), (StructHeadlessMode::Off, false)] {
        let mut manage = AddrSpaceManager::new();
        manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, 0, 1, 1));
        manage.insert_space(Rc::clone(&ram)).unwrap();
        let mut glb = ArchContext::new(manage);
        glb.struct_headless = mode;
        let fd = Funcdata::new("f", "f", Rc::new(glb), Address::new(Rc::clone(&ram), 0x1000), 0x10000000, 0).unwrap();
        assert_eq!(reads_filler(&fd, &vote, 0, 1), fires, "{mode:?}: the first byte");
        assert_eq!(reads_filler(&fd, &vote, 4, 8), fires, "{mode:?}: a read straddling filler and a field");
        assert!(!reads_filler(&fd, &vote, 8, 8), "{mode:?}: a claimed field");
        assert!(!reads_filler(&fd, &vote, 0x10, 4), "{mode:?}: a claimed field");
    }
}

/// Two `long *`, `long` fields, and a third `long` when `wide`.
fn pointer_and_long(f: &crate::dtype::TypeFactoryImpl, wide: bool) -> (Vec<TypeField>, int4) {
    let long = f.get_base(8, type_metatype::TYPE_INT).unwrap();
    let mut fields = vec![
        TypeField::new(0, 0, "field_0x0", f.get_type_pointer(8, Rc::clone(&long), 1).unwrap()),
        TypeField::new(1, 8, "field_0x8", Rc::clone(&long)),
    ];
    if wide {
        fields.push(TypeField::new(2, 0x10, "field_0x10", long));
    }
    let size = if wide { 0x18 } else { 0x10 };
    (fields, size)
}

/// A host deciding functions one after another, each as the only one since the
/// load, hides what the earlier ones minted. The same layout is then minted
/// again under the next free name, the hidden structure keeps its own, what was
/// minted while hidden answers then, and once the guard drops the first
/// structure answers again. A structure the caller keeps stays in sight.
#[test]
fn a_hidden_structure_answers_no_lookup_until_its_guard_drops() {
    let f = core_factory();
    let mint = || {
        let (fields, size) = pointer_and_long(&f, false);
        ledger::lookup_or_mint(&f, fields, size, &[], &[], OFF).unwrap()
    };
    let first = mint();
    {
        let _hidden = ledger::hide_minted(&f, &[]);
        let alone = mint();
        assert_ne!(alone.get_name(), first.get_name(), "the hidden structure answers nothing");
        assert!(f.find_by_name(first.get_name()).unwrap().is_some(), "and keeps its name");
        assert!(Rc::ptr_eq(&mint(), &alone), "a structure minted while hidden answers then");
    }
    assert!(Rc::ptr_eq(&mint(), &first), "the first answers again once the guard drops");
    let kept = ledger::hide_minted(&f, &[first.get_name().to_string()]);
    assert!(Rc::ptr_eq(&mint(), &first), "a structure the caller keeps stays in sight");
    drop(kept);
}

/// A hidden structure takes no part in supersession: a larger layout minted
/// while it is hidden supersedes it only once the guard drops.
#[test]
fn a_hidden_structure_is_superseded_only_once_its_guard_drops() {
    let f = core_factory();
    let (fields, size) = pointer_and_long(&f, false);
    let small = ledger::lookup_or_mint(&f, fields, size, &[], &[], OFF).unwrap();
    let hidden = ledger::hide_minted(&f, &[]);
    let (fields, size) = pointer_and_long(&f, true);
    let wide = ledger::lookup_or_mint(&f, fields, size, &[], &[], OFF).unwrap();
    assert_ne!(wide.get_name(), small.get_name());
    assert!(ledger::superseded_names(&f).is_empty(), "the hidden structure is not superseded");
    drop(hidden);
    assert_eq!(ledger::superseded_names(&f), vec![small.get_name().to_string()]);
}

/// Load `width` bytes at two offsets from one input. The second load may
/// address a different space.
fn loads_at(units: [u32; 2], offsets: [u64; 2], width: int4) -> (Funcdata, VarnodeId) {
    use crate::context::ArchContext;
    use kuna_base::address::Address;
    use kuna_base::space::{AddrSpaceManager, ConstantSpace, UniqueSpace};

    let mut manage = AddrSpaceManager::new();
    manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 4, units[0], 2, 0, 1, 1));
    manage.insert_space(Rc::clone(&ram)).unwrap();
    let second = if units[0] == units[1] {
        ram.get_index()
    } else {
        let other = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "aux", false, 4, units[1], 3, 0, 1, 1));
        manage.insert_space(Rc::clone(&other)).unwrap();
        other.get_index()
    };
    let entry = Address::new(Rc::clone(&ram), 0x1000);
    let mut data = Funcdata::new("f", "f", Rc::new(ArchContext::new(manage)), entry.clone(), 0x10000000, 0).unwrap();
    let base = data.new_varnode(4, &Address::new(Rc::clone(&ram), 0x2000), None);
    let base = data.set_input_varnode(base).unwrap();
    let root = data.bblocks_ref().root.unwrap();
    let block = data.bblocks_mut().new_block_basic(root);
    for (offset, space) in offsets.into_iter().zip([ram.get_index(), second]) {
        let add = data.new_op(2, entry.clone());
        data.op_set_opcode_code(add, OpCode::CPUI_INT_ADD);
        data.op_set_input(add, base, 0).unwrap();
        let offset = data.new_constant(4, offset);
        data.op_set_input(add, offset, 1).unwrap();
        let address = data.new_unique_out(4, add).unwrap();
        data.op_insert_end(add, block);
        let load = data.new_op(2, entry.clone());
        data.op_set_opcode_code(load, OpCode::CPUI_LOAD);
        let space = data.new_constant(4, space as u64);
        data.op_set_input(load, space, 0).unwrap();
        data.op_set_input(load, address, 1).unwrap();
        data.new_unique_out(width, load).unwrap();
        data.op_insert_end(load, block);
    }
    (data, base)
}

#[test]
fn member_offsets_count_bytes_whatever_an_address_counts() {
    for (unit, bytes) in [(1, [0xc, 0xe]), (2, [0x18, 0x1c])] {
        let (mut data, base) = loads_at([unit; 2], [0xc, 0xe], 2);
        let ev = collect(&mut data).remove(&base).unwrap();
        assert_eq!(ev.slots.keys().copied().collect::<Vec<_>>(), bytes, "unit {unit}");
        let (accesses, places, _) = crate::kuna_protoorder::accesses_through(&data, &[base]).unwrap();
        assert_eq!(accesses.iter().map(|a| a.at).collect::<BTreeSet<_>>(), bytes.into(), "unit {unit}");
        assert!(bytes.iter().all(|&at| places.contains(&(at, 0))), "unit {unit}: {places:?}");

        // The bytes before the first member are counted in the target's `char`.
        let f = core_factory();
        f.set_size_of_char(unit as int4);
        let (fields, size) = fields_for(&f, &ev).unwrap();
        let filler = fields[0].field_type.get_array_base().unwrap();
        assert_eq!((filler.get_size(), fields[0].field_type.get_size()), (unit as int4, bytes[0] as int4));
        assert_eq!(size, bytes[1] as int4 + 2);
        assert!(fields.iter().any(|m| m.name == format!("field_0x{:x}", bytes[1])), "unit {unit}");
    }
}

#[test]
fn an_access_narrower_than_an_address_is_not_a_field() {
    let (mut data, base) = loads_at([2; 2], [0, 4], 1);
    let mut ev = collect(&mut data).remove(&base).unwrap();
    ev.prune();
    assert!(ev.slots.is_empty());
}

#[test]
fn one_parameter_cannot_have_two_different_address_units() {
    for units in [[1, 2], [2, 1]] {
        let (mut data, base) = loads_at(units, [0, 4], 2);
        let evidence = collect(&mut data).remove(&base).unwrap();
        let types = core_factory();
        let word = types.get_base(2, type_metatype::TYPE_INT).unwrap();
        let ptr = types.get_type_pointer(4, word, units[0]).unwrap();
        assert!(!accepts_record(&data, &ptr, &evidence, false, false));
        assert!(crate::kuna_protoorder::accesses_through(&data, &[base]).is_none());
    }
}
