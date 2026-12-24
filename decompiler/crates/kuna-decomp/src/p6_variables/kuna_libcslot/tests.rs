//! Tests for which hints may share a frame slot with a laid-out libc record
//! (kuna `libctypes`, `kuna_libcslot`). The restructure itself is covered end to
//! end by `tests/stages/kuna-libctypes.xml`.

use super::*;

use crate::dtype::{TypeFactory, TypeFactoryImpl, TypeField};

fn factory() -> TypeFactoryImpl {
    let f = TypeFactoryImpl::new();
    f.set_default_alignment_map();
    f.set_max_basetype_size(8);
    f.set_core_type("undefined", 1, type_metatype::TYPE_UNKNOWN, false).unwrap();
    f.set_core_type("undefined8", 8, type_metatype::TYPE_UNKNOWN, false).unwrap();
    f.set_core_type("int4", 4, type_metatype::TYPE_INT, false).unwrap();
    f.cache_core_types().unwrap();
    f
}

fn base(f: &TypeFactoryImpl, size: i32, meta: type_metatype) -> Rc<Datatype> {
    f.get_base(size, meta).unwrap()
}

/// A record `libctypes glibc` laid out from its own table.
fn record(f: &TypeFactoryImpl, name: &str, size: i32, fields: Vec<TypeField>) -> Rc<Datatype> {
    f.kuna_mark_libc_layout(name);
    program_record(f, name, size, fields)
}

/// A record of the same shape the image's DWARF or the program defined.
fn program_record(f: &TypeFactoryImpl, name: &str, size: i32, fields: Vec<TypeField>) -> Rc<Datatype> {
    let shell = f.get_type_struct(name).unwrap();
    f.set_fields_struct_raw(&shell, fields, Vec::new(), size, 8, 0).unwrap()
}

/// The first 32 bytes of `struct stat`: three words, then two four-byte ids.
fn stat(f: &TypeFactoryImpl) -> Rc<Datatype> {
    let word = base(f, 8, type_metatype::TYPE_UINT);
    let id = base(f, 4, type_metatype::TYPE_UINT);
    record(
        f,
        "stat",
        32,
        vec![
            TypeField::new(0, 0, "st_dev", Rc::clone(&word)),
            TypeField::new(1, 8, "st_ino", Rc::clone(&word)),
            TypeField::new(2, 16, "st_nlink", word),
            TypeField::new(3, 24, "st_mode", Rc::clone(&id)),
            TypeField::new(4, 28, "st_uid", id),
        ],
    )
}

fn charptr(f: &TypeFactoryImpl) -> Rc<Datatype> {
    f.get_type_pointer(8, base(f, 1, type_metatype::TYPE_INT), 1).unwrap()
}

#[test]
fn a_pointer_does_not_share_a_slot_with_an_integer_member() {
    let f = factory();
    let st = stat(&f);
    assert_eq!(fits(&st, -0x40, &charptr(&f), -0x38, &f), Some(false), "man2html: a char * where st_ino is");
    assert_eq!(fits(&charptr(&f), -0x38, &st, -0x40, &f), Some(false), "whichever hint is the record");
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    assert_eq!(fits(&st, -0x40, &word, -0x38, &f), Some(true), "st_ino itself");
}

#[test]
fn an_integer_starts_on_a_member_and_may_span_several() {
    let f = factory();
    let st = stat(&f);
    let four = base(&f, 4, type_metatype::TYPE_INT);
    let eight = base(&f, 8, type_metatype::TYPE_UINT);
    assert_eq!(fits(&st, 0, &four, 24, &f), Some(true), "st_mode");
    assert_eq!(fits(&st, 0, &four, 0, &f), Some(true), "the low half of st_dev");
    assert_eq!(fits(&st, 0, &four, 12, &f), Some(false), "the high half of st_ino: e2fsck's inode words in a stat's slot");
    let byte = base(&f, 1, type_metatype::TYPE_UINT);
    let two = base(&f, 2, type_metatype::TYPE_UINT);
    assert_eq!(fits(&st, 0, &byte, 25, &f), Some(true), "a byte test of st_mode, `testb $0x8, st_mode+1`");
    assert_eq!(fits(&st, 0, &two, 26, &f), Some(false), "two bytes from inside st_mode");
    assert_eq!(fits(&st, 0, &eight, 4, &f), Some(false), "a word straddling st_dev and st_ino");
    assert_eq!(fits(&st, 0, &charptr(&f), 12, &f), Some(false), "a pointer inside st_ino");
    assert_eq!(fits(&st, 0, &eight, 24, &f), Some(true), "a copy of st_mode and st_uid together");
    assert_eq!(fits(&st, 0, &eight, 28, &f), Some(false), "past the record's end");
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    assert_eq!(fits(&st, 0, &unknown, 5, &f), Some(true), "an untyped byte proves nothing");
    let unknown4 = base(&f, 4, type_metatype::TYPE_UNKNOWN);
    assert_eq!(fits(&st, 0, &unknown4, 4, &f), Some(false), "four untyped bytes from inside st_dev");
    assert_eq!(fits(&st, 0, &unknown4, 24, &f), Some(true), "four untyped bytes at st_mode");
    let unknown16 = base(&f, 16, type_metatype::TYPE_UNKNOWN);
    assert_eq!(fits(&st, 0, &unknown16, 16, &f), Some(true), "a sixteen-byte copy from st_nlink");
}

#[test]
fn an_integer_on_a_pointer_member_is_another_object() {
    let f = factory();
    let ptr = charptr(&f);
    let group = record(
        &f,
        "group",
        32,
        vec![
            TypeField::new(0, 0, "gr_name", Rc::clone(&ptr)),
            TypeField::new(1, 8, "gr_passwd", Rc::clone(&ptr)),
            TypeField::new(2, 16, "gr_gid", base(&f, 4, type_metatype::TYPE_UINT)),
            TypeField::new(3, 24, "gr_mem", Rc::clone(&ptr)),
        ],
    );
    let int = base(&f, 4, type_metatype::TYPE_INT);
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    assert_eq!(fits(&group, 0, &int, 0, &f), Some(false), "rsyslog nvlstGetParams: an int where gr_name is");
    assert_eq!(fits(&group, 0, &word, 8, &f), Some(false), "a masked word stored where gr_passwd is");
    assert_eq!(fits(&group, 0, &int, 16, &f), Some(true), "gr_gid");
    assert_eq!(fits(&group, 0, &ptr, 24, &f), Some(true), "gr_mem");
}

#[test]
fn a_float_or_an_unrelated_record_does_not_share_a_libc_record_slot() {
    let f = factory();
    let short = base(&f, 2, type_metatype::TYPE_INT);
    let pollfd = record(
        &f,
        "pollfd",
        8,
        vec![
            TypeField::new(0, 0, "fd", base(&f, 4, type_metatype::TYPE_INT)),
            TypeField::new(1, 4, "events", Rc::clone(&short)),
            TypeField::new(2, 6, "revents", short),
        ],
    );
    let double = base(&f, 8, type_metatype::TYPE_FLOAT);
    assert_eq!(fits(&pollfd, 0, &double, 0, &f), Some(false), "tail: a double in the pollfd's slot");
    assert_eq!(fits(&stat(&f), 0, &pollfd, 0, &f), Some(false), "dd: two libc records in one slot");
    assert_eq!(fits(&pollfd, 0, &pollfd, 0, &f), None);
    assert_eq!(fits(&double, 0, &charptr(&f), 0, &f), None, "not this rule's business");
}

#[test]
fn a_pointer_member_takes_a_pointer() {
    let f = factory();
    let sigaction = record(&f, "sigaction", 16, vec![TypeField::new(0, 0, "sa_handler", charptr(&f))]);
    assert_eq!(fits(&sigaction, 0, &charptr(&f), 0, &f), Some(true));
}

#[test]
fn an_array_of_the_record_is_measured_per_element() {
    let f = factory();
    let st = stat(&f);
    let pair = f.get_type_array(2, Rc::clone(&st)).unwrap();
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    assert_eq!(fits(&pair, 0, &word, 32 + 8, &f), Some(true), "st_ino of the second element");
    assert_eq!(fits(&pair, 0, &charptr(&f), 32 + 8, &f), Some(false));
}

#[test]
fn a_fieldless_shell_is_left_to_the_upstream_rule() {
    let f = factory();
    let shell = record(&f, "stat", 32, Vec::new());
    assert_eq!(fits(&shell, 0, &charptr(&f), 8, &f), None);
}

#[test]
fn a_record_shares_a_slot_with_the_record_it_is_a_member_of() {
    let f = factory();
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    let set = record(&f, "sigset_t", 16, vec![TypeField::new(0, 0, "__val", f.get_type_array(2, Rc::clone(&word)).unwrap())]);
    let act = record(
        &f,
        "sigaction",
        32,
        vec![
            TypeField::new(0, 0, "sa_handler", charptr(&f)),
            TypeField::new(1, 8, "sa_mask", Rc::clone(&set)),
            TypeField::new(2, 24, "sa_flags", base(&f, 4, type_metatype::TYPE_INT)),
        ],
    );
    assert_eq!(fits(&act, -0xb8, &set, -0xb0, &f), Some(true), "sigemptyset(&act.sa_mask)");
    assert_eq!(fits(&set, -0xb0, &act, -0xb8, &f), Some(true), "whichever hint comes first");
    assert_eq!(fits(&act, -0xb8, &set, -0xb8, &f), Some(false), "a sigset_t where sa_handler is");
    let four = base(&f, 4, type_metatype::TYPE_UINT);
    assert_eq!(fits(&act, 0, &word, 16, &f), Some(true), "a zeroing store of sa_mask.__val[1]");
    assert_eq!(fits(&act, 0, &four, 16, &f), Some(true), "the low half of sa_mask.__val[1]");
    assert_eq!(fits(&act, 0, &four, 20, &f), Some(false), "four bytes from inside sa_mask.__val[1]");
    assert_eq!(fits(&act, 0, &word, 0, &f), Some(false), "e2fsck main: a masked word stored where sa_handler is");
}

#[test]
fn a_record_the_image_defined_is_not_asked_about() {
    let f = factory();
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    let dwarf = program_record(&f, "stat", 16, vec![TypeField::new(0, 0, "st_dev", Rc::clone(&word))]);
    assert_eq!(fits(&dwarf, 0, &charptr(&f), 8, &f), None, "cp copy_internal: DWARF's own struct stat");
}

/// Did `h` keep `width` bytes and lose its record's members? A name the
/// tables carried takes back the fieldless shell they declared under it; a
/// name they gained keeps the width as unknown bytes.
fn released(h: &RangeHint, width: i32) -> bool {
    let held = match h.type_.get_array_base() {
        Some(element) => element,
        None => Rc::clone(&h.type_),
    };
    let shell = held.kuna_is_record_shell() && held.is_incomplete();
    (shell || held.get_metatype() == type_metatype::TYPE_UNKNOWN) && h.type_.get_size() == width && h.size == width
}

/// The shell `h` took for the record `name`.
fn shell_of(h: &RangeHint, name: &str) -> bool {
    h.type_.kuna_is_record_shell() && h.type_.get_name() == name && h.type_.num_depend() == 0
}

fn hint(at: i64, ct: &Rc<Datatype>, rt: RangeType) -> RangeHint {
    RangeHint::new(at as u64, ct.get_size(), at, Rc::clone(ct), 0, rt, -1)
}

fn sigaction(f: &TypeFactoryImpl) -> (Rc<Datatype>, Rc<Datatype>) {
    let word = base(f, 8, type_metatype::TYPE_UINT);
    let set = record(f, "sigset_t", 16, vec![TypeField::new(0, 0, "__val", f.get_type_array(2, word).unwrap())]);
    let act = record(
        f,
        "sigaction",
        32,
        vec![
            TypeField::new(0, 0, "sa_handler", charptr(f)),
            TypeField::new(1, 8, "sa_mask", Rc::clone(&set)),
            TypeField::new(2, 24, "sa_flags", base(f, 4, type_metatype::TYPE_INT)),
        ],
    );
    (act, set)
}

#[test]
fn a_slot_a_hint_contradicts_gives_up_its_record() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    let mut hints = vec![hint(-0x40, &st, RangeType::Open), hint(-0x38, &charptr(&f), RangeType::Fixed)];
    release_shared(&mut hints, &given(&[]), &mut Vec::new(), &unknown, &f);
    assert!(released(&hints[0], 32), "man2html: the argv array's slot loses the record's members");
    assert!(shell_of(&hints[0], "stat") && !Rc::ptr_eq(&hints[0].type_, &st), "the fieldless stat the tables declared before");
    assert_eq!(f.find_by_name("stat").unwrap().map(|t| t.num_depend()), Some(5), "the name still finds the laid-out record");
    assert_eq!(hints[1].type_.get_metatype(), type_metatype::TYPE_PTR, "the pointer is untouched");

    let word = base(&f, 8, type_metatype::TYPE_UINT);
    let mut agree = vec![hint(-0x40, &st, RangeType::Open), hint(-0x38, &word, RangeType::Fixed)];
    release_shared(&mut agree, &given(&[]), &mut Vec::new(), &unknown, &f);
    assert_eq!(agree[0].type_.get_name(), "stat", "st_ino itself agrees with the record");
}

#[test]
fn a_call_taking_the_slot_as_another_struct_releases_it() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let (act, set) = sigaction(&f);
    let other = program_record(&f, "struct_9", 32, vec![TypeField::new(0, 0, "a", base(&f, 8, type_metatype::TYPE_INT))]);
    let mut hints = vec![hint(-0xd8, &act, RangeType::Open), hint(-0xd0, &set, RangeType::Open)];
    release_shared(&mut hints, &given(&[(-0xd8, Rc::clone(&other), false)]), &mut Vec::new(), &unknown, &f);
    assert!(
        released(&hints[0], 32) && released(&hints[1], 16),
        "dd: ifstat(1, &act) takes the sigaction's slot as a struct stat, and the member record goes too"
    );

    let mut own = vec![hint(-0xd8, &act, RangeType::Open)];
    release_shared(&mut own, &given(&[(-0xd8, Rc::clone(&act), false), (-0xd0, set, false)]), &mut Vec::new(), &unknown, &f);
    assert_eq!(own[0].type_.get_name(), "sigaction", "sigaction(2, &act, 0) and sigemptyset(&act.sa_mask)");

    let mut beside = vec![hint(-0xd8, &act, RangeType::Open)];
    release_shared(&mut beside, &given(&[(-0xb8, other, false)]), &mut Vec::new(), &unknown, &f);
    assert_eq!(beside[0].type_.get_name(), "sigaction", "a claim past the record's end is a neighbour's");
}

/// The claims calls make, all in block 0, for a test with no hand-off.
fn given(claims: &[(i64, Rc<Datatype>, bool)]) -> Evidence {
    Evidence { claims: claims.iter().map(|(at, p, g)| (*at, Rc::clone(p), *g, (0, 0))).collect(), ..Default::default() }
}

/// `if (which) { fstat(fd, &st); ... } else { build; hand off; }`: block 0
/// branches to block 1, where `fstat` takes the record by name, and to block
/// 2, where the function writes `writes` and hands the slot over at order 5.
fn branches(handoff: Option<bool>, writes: &[(i64, i64)], st: &Rc<Datatype>) -> Evidence {
    Evidence {
        claims: vec![(-0xd8, Rc::clone(st), false, (1, 10))],
        handoffs: handoff.map(|declared| (-0xd8, (2, 5), declared)).into_iter().collect(),
        writes: writes.iter().enumerate().map(|(i, &(lo, hi))| (lo, hi, (2, i as u32 + 1))).collect(),
        pred: vec![vec![], vec![0], vec![0]],
        ..Default::default()
    }
}

#[test]
fn an_object_the_program_builds_for_a_hand_off_releases_the_slot() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    let shared = || vec![hint(-0xd8, &st, RangeType::Open), hint(-0xd0, &word, RangeType::Fixed)];
    let writes = [(-0xd8, -0xd0), (-0xd0, -0xc8)];
    let mut built = shared();
    release_shared(&mut built, &branches(Some(false), &writes, &st), &mut Vec::new(), &unknown, &f);
    assert!(
        released(&built[0], 32) && shell_of(&built[0], "stat"),
        "tar set_stat: the timespec pair written into fstat's slot for fdutimensat is no st_dev/st_ino"
    );

    let mut sent = shared();
    release_shared(&mut sent, &branches(Some(true), &writes, &st), &mut Vec::new(), &unknown, &f);
    assert!(released(&sent[0], 32), "write(fd, pair, 16): a declared void * takes the pair the function wrote");

    let mut filled = shared();
    let mut after = branches(Some(false), &[], &st);
    after.handoffs[0].1 = (1, 12);
    release_shared(&mut filled, &after, &mut Vec::new(), &unknown, &f);
    assert_eq!(filled[0].type_.get_name(), "stat", "fstat(fd, &st) then a helper reading it keeps the record");
    assert_eq!(filled[0].type_.num_depend(), 5);

    let mut apart = shared();
    release_shared(&mut apart, &branches(Some(false), &[], &st), &mut Vec::new(), &unknown, &f);
    assert!(released(&apart[0], 32), "a helper handed the slot on the branch fstat is not on takes another object");

    let mut beside = shared();
    let mut past = branches(Some(false), &writes, &st);
    past.handoffs[0].0 = -0xb8;
    release_shared(&mut beside, &past, &mut Vec::new(), &unknown, &f);
    assert_eq!(beside[0].type_.num_depend(), 5, "an address handed over past the record's end is a neighbour's");
}

#[test]
fn a_struct_of_the_program_on_the_members_is_a_hand_off_too() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    let pair = program_record(
        &f,
        "struct_1",
        16,
        vec![TypeField::new(0, 0, "field_0x0", Rc::clone(&word)), TypeField::new(1, 8, "field_0x8", word)],
    );
    let mut longs = branches(None, &[(-0xd8, -0xd0), (-0xd0, -0xc8)], &st);
    longs.claims.push((-0xd8, Rc::clone(&pair), false, (2, 5)));
    let mut hints = vec![hint(-0xd8, &st, RangeType::Open)];
    release_shared(&mut hints, &longs, &mut Vec::new(), &unknown, &f);
    assert!(released(&hints[0], 32), "use_longs(v) reads two words the function wrote, not st_dev and st_ino");

    // mktime_z: the function copies the record, `mktime` takes it by name,
    // and `save_abbr` states it as a struct of its own afterwards.
    let tm = Evidence {
        claims: vec![(-0xd8, Rc::clone(&st), false, (0, 5)), (-0xd8, pair, false, (1, 3))],
        writes: vec![(-0xd8, -0xd0, (0, 1)), (-0xd0, -0xc8, (0, 2))],
        pred: vec![vec![], vec![0]],
        ..Default::default()
    };
    let mut copied = vec![hint(-0xd8, &st, RangeType::Open)];
    release_shared(&mut copied, &tm, &mut Vec::new(), &unknown, &f);
    assert_eq!(copied[0].type_.num_depend(), 5, "the writes reach save_abbr only through mktime, which takes the record");
}

#[test]
fn a_write_reaches_a_hand_off_only_past_no_call_taking_the_record() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    // memset(&st, 0, n), then member writes, then a call taking the record:
    // block 1 is a loop body, so the writes reach the memset again only
    // through that call.
    let looped = |stop: (u32, u32)| Evidence {
        claims: vec![(-0xd8, Rc::clone(&st), false, stop)],
        handoffs: vec![(-0xd8, (1, 1), true)],
        writes: vec![(-0xc0, -0xbc, (1, 3))],
        pred: vec![vec![], vec![0, 1], vec![0]],
        ..Default::default()
    };
    let mut cleared = vec![hint(-0xd8, &st, RangeType::Open)];
    release_shared(&mut cleared, &looped((1, 6)), &mut Vec::new(), &unknown, &f);
    assert_eq!(cleared[0].type_.num_depend(), 5, "memset before the writes clears the record the call then takes");

    let mut elsewhere = vec![hint(-0xd8, &st, RangeType::Open)];
    release_shared(&mut elsewhere, &looped((2, 6)), &mut Vec::new(), &unknown, &f);
    assert!(released(&elsewhere[0], 32), "with that call off the loop, the writes reach the memset round the loop");
}

#[test]
fn a_hand_off_to_the_call_that_takes_the_record_is_the_record() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    // The function clears the members, then one call takes the slot both as
    // the record and as a `void *`: `VirtualQuery(&mbi, &mbi, sizeof mbi)`.
    let cleared = |handoff: At| Evidence {
        claims: vec![(-0xd8, Rc::clone(&st), false, (0, 6))],
        handoffs: vec![(-0xd8, handoff, true)],
        writes: vec![(-0xd8, -0xd0, (0, 1)), (-0xd0, -0xc8, (0, 2))],
        pred: vec![vec![]],
        ..Default::default()
    };
    let mut same = vec![hint(-0xd8, &st, RangeType::Open)];
    release_shared(&mut same, &cleared((0, 6)), &mut Vec::new(), &unknown, &f);
    assert_eq!(same[0].type_.num_depend(), 5, "the call's other parameter is handed the record it takes");

    let mut before = vec![hint(-0xd8, &st, RangeType::Open)];
    release_shared(&mut before, &cleared((0, 4)), &mut Vec::new(), &unknown, &f);
    assert!(released(&before[0], 32), "a call before it is handed what the writes built");
}

#[test]
fn a_byte_pointer_on_a_string_or_struct_member_is_that_member() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let uts = utsname(&f, true);
    let at = |off: i64| Evidence {
        claims: vec![(-0x40, Rc::clone(&uts), false, (0, 9))],
        handoffs: vec![(-0x40 + off, (0, 5), true)],
        writes: vec![(-0x30, -0x28, (0, 1))],
        ..Default::default()
    };
    for off in [8, 10] {
        let mut copied = vec![hint(-0x40, &uts, RangeType::Open)];
        release_shared(&mut copied, &at(off), &mut Vec::new(), &unknown, &f);
        assert_eq!(copied[0].type_.num_depend(), 3, "strncpy(uts.release + {off}, ...) copies the string member");
    }
    let mut word = vec![hint(-0x40, &uts, RangeType::Open)];
    release_shared(&mut word, &at(16), &mut Vec::new(), &unknown, &f);
    assert_eq!(
        word[0].type_.get_metatype(),
        type_metatype::TYPE_UNKNOWN,
        "a byte pointer on a word member takes another object's bytes, and a name new to the tables leaves them untyped"
    );

    let (act, _) = sigaction(&f);
    let mask = Evidence {
        handoffs: vec![(-0xd0, (0, 5), true)],
        writes: vec![(-0xc0, -0xbc, (0, 1))],
        ..Default::default()
    };
    let mut hints = vec![hint(-0xd8, &act, RangeType::Open)];
    release_shared(&mut hints, &mask, &mut Vec::new(), &unknown, &f);
    assert_eq!(hints[0].type_.get_name(), "sigaction", "memcpy(&act.sa_mask, &set, n) copies the struct member");

    // A parameter nothing types says nothing of what it copies, so on a
    // member it is a hand-off like anywhere else.
    let untyped = Evidence {
        handoffs: vec![(-0xd0, (0, 5), false)],
        writes: vec![(-0xc0, -0xbc, (0, 1))],
        ..Default::default()
    };
    let mut member = vec![hint(-0xd8, &act, RangeType::Open)];
    release_shared(&mut member, &untyped, &mut Vec::new(), &unknown, &f);
    assert!(released(&member[0], 32), "an untyped helper handed &act.sa_mask after the writes takes the slot");
}

#[test]
fn a_pair_no_type_names_gives_the_slot_back() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    let mut hints = vec![hint(-0xd8, &st, RangeType::Open)];
    release_shared(&mut hints, &Evidence { pairs: vec![-0xd8], ..Default::default() }, &mut Vec::new(), &unknown, &f);
    assert!(released(&hints[0], 32), "dpkg tarobject: utimes takes the slot as a timeval pair the image never names");

    let mut beside = vec![hint(-0xd8, &st, RangeType::Open)];
    let past = Evidence { pairs: vec![-0xb8], ..given(&[(-0xd8, Rc::clone(&st), false)]) };
    release_shared(&mut beside, &past, &mut Vec::new(), &unknown, &f);
    assert_eq!(beside[0].type_.num_depend(), 5, "a pair past the record's end is a neighbour's");
}

/// A `struct utsname` cut to 32 bytes: two eight-byte strings, then a word.
fn utsname(f: &TypeFactoryImpl, table: bool) -> Rc<Datatype> {
    let string = f.get_type_array(8, base(f, 1, type_metatype::TYPE_INT)).unwrap();
    let fields = vec![
        TypeField::new(0, 0, "sysname", Rc::clone(&string)),
        TypeField::new(1, 8, "release", string),
        TypeField::new(2, 16, "machine", base(f, 8, type_metatype::TYPE_UINT)),
    ];
    if table {
        record(f, "utsname", 32, fields)
    } else {
        program_record(f, "utsname", 32, fields)
    }
}

#[test]
fn an_integer_inside_a_string_member_is_another_objects() {
    let f = factory();
    let uts = utsname(&f, true);
    let four = base(&f, 4, type_metatype::TYPE_UINT);
    let one = base(&f, 1, type_metatype::TYPE_INT);
    assert_eq!(fits(&uts, 0, &four, 4, &f), Some(false), "e2fsck: st_mode read at sysname[4]");
    assert_eq!(fits(&uts, 0, &four, 8, &f), Some(true), "a word at the start of release, an inlined compare");
    assert_eq!(fits(&uts, 0, &one, 10, &f), Some(true), "release[2] itself");
}

#[test]
fn a_record_of_an_older_name_the_image_defined_keeps_its_slot() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    let dwarf = program_record(&f, "stat", 32, vec![TypeField::new(0, 0, "st_dev", Rc::clone(&word))]);
    let program = program_record(&f, "struct_9", 32, vec![TypeField::new(0, 0, "a", Rc::clone(&word))]);
    let mut hints = vec![hint(-0x11d8, &dwarf, RangeType::Open), hint(-0x11d0, &charptr(&f), RangeType::Fixed)];
    release_shared(&mut hints, &given(&[(-0x11d8, program, false)]), &mut Vec::new(), &unknown, &f);
    assert_eq!(hints[0].type_.get_name(), "stat", "cp: a pointer or a program struct beside DWARF's stat changes nothing");

    let uts = utsname(&f, true);
    let mut shared = vec![hint(-0x11d8, &dwarf, RangeType::Open), hint(-0x11d8, &uts, RangeType::Open)];
    release_shared(&mut shared, &given(&[(-0x11d8, Rc::clone(&uts), false)]), &mut Vec::new(), &unknown, &f);
    assert!(Rc::ptr_eq(&shared[0].type_, &dwarf), "kmod do_modinfo: stat(modname, &buf) keeps DWARF's stat, as before");
    assert!(
        Rc::ptr_eq(&shared[1].type_, &unknown) && shared[1].size == 1,
        "and the address uname(&buf) takes is untyped, as when uname took a void *"
    );

    let rusage = program_record(&f, "rusage", 144, vec![TypeField::new(0, 0, "ru_utime", Rc::clone(&dwarf))]);
    let mut filled = vec![hint(-0x398, &dwarf, RangeType::Open)];
    release_shared(&mut filled, &given(&[(-0x398, rusage, false)]), &mut Vec::new(), &unknown, &f);
    assert!(Rc::ptr_eq(&filled[0].type_, &dwarf), "bash time_command: getrusage(0, &v29) leaves DWARF's record");

    let spwd = program_record(&f, "spwd", 72, vec![TypeField::new(0, 0, "sp_namp", charptr(&f))]);
    let passwd = program_record(&f, "passwd", 48, vec![TypeField::new(0, 0, "pw_name", charptr(&f))]);
    let mut met_before = vec![hint(-0x20e8, &spwd, RangeType::Open)];
    release_shared(&mut met_before, &given(&[(-0x20e8, passwd, false)]), &mut Vec::new(), &unknown, &f);
    assert_eq!(met_before[0].type_.get_name(), "spwd", "newusers main: two names the tables had before");
}

#[test]
fn a_record_only_a_parameter_gained_with_the_layouts_hands_over_is_asked_about() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    let timeval = program_record(
        &f,
        "timeval",
        16,
        vec![TypeField::new(0, 0, "tv_sec", Rc::clone(&word)), TypeField::new(1, 8, "tv_usec", Rc::clone(&word))],
    );
    let rlimit = program_record(
        &f,
        "rlimit",
        16,
        vec![TypeField::new(0, 0, "rlim_cur", Rc::clone(&word)), TypeField::new(1, 8, "rlim_max", Rc::clone(&word))],
    );
    let select = (-0xb8, Rc::clone(&timeval), true);
    let setrlimit = (-0xb8, Rc::clone(&rlimit), false);
    let mut hints = vec![hint(-0xb8, &timeval, RangeType::Open), hint(-0xb8, &rlimit, RangeType::Open)];
    release_shared(&mut hints, &given(&[select.clone(), setrlimit.clone()]), &mut Vec::new(), &unknown, &f);
    assert!(
        hints.iter().all(|h| Rc::ptr_eq(&h.type_, &unknown) && h.size == 1),
        "init segv_handler: select(.., &timeout) and setrlimit(4, &timeout) share it, and both took a void * before"
    );

    let mut alone = vec![hint(-0xb8, &timeval, RangeType::Open), hint(-0xb8, &word, RangeType::Fixed)];
    release_shared(&mut alone, &given(&[select.clone()]), &mut Vec::new(), &unknown, &f);
    assert!(Rc::ptr_eq(&alone[0].type_, &timeval), "a slot select alone takes keeps the record");

    let gettimeofday = (-0xb8, Rc::clone(&timeval), false);
    let mut before = vec![hint(-0xb8, &timeval, RangeType::Open), hint(-0xb8, &rlimit, RangeType::Open)];
    release_shared(&mut before, &given(&[select, gettimeofday, setrlimit]), &mut Vec::new(), &unknown, &f);
    assert!(Rc::ptr_eq(&before[0].type_, &timeval), "a call that declared it before still hands DWARF's record over");
    assert!(Rc::ptr_eq(&before[1].type_, &unknown), "and the new name gives it up");
}

#[test]
fn a_declared_scalar_pointer_claims_only_a_member_of_its_kind_and_width() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let int = base(&f, 4, type_metatype::TYPE_INT);
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    let stat64 = program_record(
        &f,
        "stat64",
        32,
        vec![TypeField::new(0, 0, "st_dev", Rc::clone(&word)), TypeField::new(1, 8, "st_ino", Rc::clone(&word))],
    );
    let mut hints =
        vec![hint(-0xd8, &stat64, RangeType::Open), hint(-0xd8, &int, RangeType::Fixed), hint(-0xd4, &int, RangeType::Fixed)];
    release_shared(&mut hints, &given(&[(-0xd8, Rc::clone(&int), false)]), &mut Vec::new(), &unknown, &f);
    assert!(
        Rc::ptr_eq(&hints[0].type_, &unknown),
        "dash redirect: pipe(&buf) takes the stat64's bytes as two ints, not as st_dev"
    );
    assert_eq!(hints[2].type_.get_metatype(), type_metatype::TYPE_INT, "the second descriptor is untouched");

    let mut own = vec![hint(-0xd8, &stat64, RangeType::Open)];
    let ino = given(&[(-0xd8, Rc::clone(&stat64), false), (-0xd0, Rc::clone(&word), false)]);
    release_shared(&mut own, &ino, &mut Vec::new(), &unknown, &f);
    assert_eq!(own[0].type_.get_name(), "stat64", "a call handed &st.st_ino as a word takes the member itself");
}

#[test]
fn a_program_struct_a_callee_states_keeps_the_record_only_on_its_members() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    let id = base(&f, 4, type_metatype::TYPE_UINT);
    let same = program_record(
        &f,
        "struct_6",
        32,
        vec![TypeField::new(0, 0, "field_0x0", Rc::clone(&word)), TypeField::new(1, 24, "field_0x18", Rc::clone(&id))],
    );
    let mut hints = vec![hint(-0x68, &st, RangeType::Open)];
    let abbr = given(&[(-0x68, Rc::clone(&st), false), (-0x68, Rc::clone(&same), false)]);
    release_shared(&mut hints, &abbr, &mut Vec::new(), &unknown, &f);
    assert!(Rc::ptr_eq(&hints[0].type_, &st), "diffutils mktime_z: save_abbr states the same record as struct_6");

    let half = base(&f, 2, type_metatype::TYPE_UINT);
    let inode = program_record(
        &f,
        "struct_44",
        16,
        vec![TypeField::new(0, 0, "field_0x0", Rc::clone(&half)), TypeField::new(1, 2, "field_0x2", half)],
    );
    let mut shared = vec![hint(-0x68, &st, RangeType::Open)];
    release_shared(&mut shared, &given(&[(-0x68, inode, false)]), &mut Vec::new(), &unknown, &f);
    assert!(shell_of(&shared[0], "stat"), "e2fsck: an inode with a uint16_t two bytes into st_dev");
}

#[test]
fn a_slot_an_earlier_pass_gave_back_stays_given_back() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    let four = base(&f, 4, type_metatype::TYPE_UNKNOWN);
    let mut first = vec![hint(-0xa8, &st, RangeType::Open), hint(-0xa4, &four, RangeType::Fixed)];
    let mut released = Vec::new();
    release_shared(&mut first, &given(&[]), &mut released, &unknown, &f);
    assert!(shell_of(&first[0], "stat"), "journal: an inode word four bytes into st_dev");
    assert_eq!(released, vec![(-0xa8, "stat".to_string())]);
    // Mapped to the shell, the inode's words are its pieces and no longer hints.
    let mut later = vec![hint(-0xa8, &st, RangeType::Open)];
    release_shared(&mut later, &given(&[]), &mut released, &unknown, &f);
    assert!(shell_of(&later[0], "stat"), "the next pass gives the slot back again");
    let mut elsewhere = vec![hint(-0x40, &st, RangeType::Open)];
    release_shared(&mut elsewhere, &given(&[(-0x40, Rc::clone(&st), false)]), &mut released, &unknown, &f);
    assert!(Rc::ptr_eq(&elsewhere[0].type_, &st), "another slot keeps its record");
}

#[test]
fn a_record_under_a_new_name_is_asked_about_wherever_it_came_from() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let four = base(&f, 4, type_metatype::TYPE_UINT);
    let mut hints = vec![hint(-0x1c8, &utsname(&f, false), RangeType::Open), hint(-0x1c4, &four, RangeType::Fixed)];
    release_shared(&mut hints, &given(&[]), &mut Vec::new(), &unknown, &f);
    assert!(
        Rc::ptr_eq(&hints[0].type_, &unknown) && hints[0].size == 1,
        "e2fsck ext2fs_get_device_size2: DWARF's utsname gives up the slot, and the address uname takes is untyped again"
    );
    assert_eq!(hints[1].type_.get_metatype(), type_metatype::TYPE_UINT, "st_mode is untouched");
}

#[test]
fn a_fixed_or_locked_record_hint_is_released_to_its_width_or_kept() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let short = base(&f, 2, type_metatype::TYPE_INT);
    let pollfd = record(
        &f,
        "pollfd",
        8,
        vec![
            TypeField::new(0, 0, "fd", base(&f, 4, type_metatype::TYPE_INT)),
            TypeField::new(1, 4, "events", Rc::clone(&short)),
            TypeField::new(2, 6, "revents", short),
        ],
    );
    let double = base(&f, 8, type_metatype::TYPE_FLOAT);
    let mut hints = vec![hint(0x10, &pollfd, RangeType::Fixed), hint(0x10, &double, RangeType::Fixed)];
    release_shared(&mut hints, &given(&[]), &mut Vec::new(), &unknown, &f);
    assert!(released(&hints[0], 8), "tail: the double's word");
    assert_eq!(hints[0].type_.get_metatype(), type_metatype::TYPE_UNKNOWN, "pollfd is a name the tables gained");

    let mut locked = vec![hint(0x10, &pollfd, RangeType::Fixed), hint(0x10, &double, RangeType::Fixed)];
    locked[0].flags = crate::varmap::TYPELOCK;
    release_shared(&mut locked, &given(&[]), &mut Vec::new(), &unknown, &f);
    assert_eq!(locked[0].type_.get_name(), "pollfd", "a type lock is the user's");
}

#[test]
fn only_unlocked_libc_records_and_arrays_can_need_frame_values() {
    let f = factory();
    let st = stat(&f);
    let pair = f.get_type_array(2, Rc::clone(&st)).unwrap();
    let shell = f.kuna_record_shell(&st).unwrap();
    let mut locked = hint(0, &st, RangeType::Fixed);
    locked.flags = crate::varmap::TYPELOCK;
    for h in [
        locked,
        hint(0, &shell, RangeType::Fixed),
        hint(0, &st, RangeType::Endpoint),
        hint(0, &charptr(&f), RangeType::Open),
    ] {
        assert!(!needs_flow(&[h], &[]));
    }
    for h in [hint(0, &st, RangeType::Fixed), hint(0, &pair, RangeType::Open)] {
        let hints = &[h];
        assert!(needs_flow(hints, &[]));
        assert!(needs_flow(hints, &[(1, "stat".into()), (0, "pollfd".into())]));
        assert!(!needs_flow(hints, &[(0, "stat".into())]));
    }
}

#[test]
fn the_shell_passes_where_its_record_is_asked_for() {
    let f = factory();
    let st = stat(&f);
    let shell = f.kuna_record_shell(&st).unwrap();
    assert!(Rc::ptr_eq(&shell, &f.kuna_record_shell(&st).unwrap()), "one shell for each name");
    assert_eq!((shell.get_size(), shell.get_name(), shell.num_depend()), (32, "stat", 0));
    let p = |t: &Rc<Datatype>| f.get_type_pointer(8, Rc::clone(t), 1).unwrap();
    assert!(passes_as_its_record(&p(&st), &p(&shell)), "pathchk: lstat(arg,&buf), as before the layouts");
    assert!(!passes_as_its_record(&p(&shell), &p(&st)), "the record's own address is no shell");
    let (act, _) = sigaction(&f);
    assert!(!passes_as_its_record(&p(&act), &p(&shell)), "another record still takes its cast");
}

#[test]
fn a_slot_no_call_takes_by_the_records_name_gives_it_back() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    let mut alone = vec![hint(-0xd8, &st, RangeType::Open)];
    release_shared(&mut alone, &given(&[]), &mut Vec::new(), &unknown, &f);
    assert!(released(&alone[0], 32), "no call ties the bytes to a struct stat");

    let mut taken = vec![hint(-0xd8, &st, RangeType::Open)];
    release_shared(&mut taken, &given(&[(-0xd8, Rc::clone(&st), false)]), &mut Vec::new(), &unknown, &f);
    assert_eq!(taken[0].type_.num_depend(), 5, "fstat(fd, &st) takes the record by its name");

    // gnulib make_dir_parents: savewd_chdir states its int open_result[2].
    let int = base(&f, 4, type_metatype::TYPE_INT);
    let mut pair = vec![hint(-0xd8, &st, RangeType::Open)];
    let chdir = given(&[(-0xd8, Rc::clone(&st), false), (-0xd8, int, false)]);
    release_shared(&mut pair, &chdir, &mut Vec::new(), &unknown, &f);
    assert!(released(&pair[0], 32), "a callee's own int * at the slot is another object, not st_dev");
}

#[test]
fn a_record_a_call_takes_as_a_member_of_its_own_record_is_tied_to_it() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let word = base(&f, 8, type_metatype::TYPE_INT);
    let ts = record(
        &f,
        "timespec",
        16,
        vec![TypeField::new(0, 0, "tv_sec", Rc::clone(&word)), TypeField::new(1, 8, "tv_nsec", Rc::clone(&word))],
    );
    let st = record(
        &f,
        "stat",
        0x90,
        vec![TypeField::new(0, 0, "st_dev", Rc::clone(&word)), TypeField::new(1, 0x58, "st_mtim", Rc::clone(&ts))],
    );
    let own = program_record(
        &f,
        "struct_0",
        16,
        vec![TypeField::new(0, 0, "field_0x0", Rc::clone(&word)), TypeField::new(1, 8, "field_0x8", word)],
    );
    // stat(p, &st); show_ts(&st.st_mtim) with show_ts stating struct_0 *.
    let seen = Evidence {
        claims: vec![(-0xa8, Rc::clone(&st), false, (0, 2)), (-0x50, own, false, (0, 6))],
        pred: vec![vec![]],
        ..Default::default()
    };
    let mut hints = vec![hint(-0xa8, &st, RangeType::Open), hint(-0x50, &ts, RangeType::Open)];
    release_shared(&mut hints, &seen, &mut Vec::new(), &unknown, &f);
    assert_eq!(hints[0].type_.get_name(), "stat");
    assert_eq!(hints[1].type_.num_depend(), 2, "stat takes the timespec as its st_mtim");
}

/// `if (which) { fstat(fd, &st); ... } else { ... }` as in [`branches`], with
/// a hand-off of the slot to a parameter nothing types and an escape of its
/// address at `handoff` and `escape`.
fn on_paths(handoff: Option<At>, escape: Option<At>, st: &Rc<Datatype>) -> Evidence {
    Evidence {
        claims: vec![(-0xd8, Rc::clone(st), false, (1, 10))],
        handoffs: handoff.map(|at| (-0xd8, at, false)).into_iter().collect(),
        escapes: escape.map(|at| (-0xd8, at)).into_iter().collect(),
        pred: vec![vec![], vec![0], vec![0], vec![1, 2]],
        ..Default::default()
    }
}

#[test]
fn a_hand_off_or_escape_on_no_path_through_the_call_gives_the_slot_back() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    let decide = |seen: &Evidence| {
        let mut hints = vec![hint(-0xd8, &st, RangeType::Open)];
        release_shared(&mut hints, seen, &mut Vec::new(), &unknown, &f);
        !released(&hints[0], 32)
    };
    assert!(!decide(&on_paths(Some((2, 5)), None, &st)), "o_fill: fill2(v) on the other branch fills another object");
    assert!(decide(&on_paths(Some((1, 12)), None, &st)), "a helper handed the record after fstat");
    assert!(decide(&on_paths(Some((3, 1)), None, &st)), "a helper handed the slot past the join, after fstat");
    assert!(!decide(&on_paths(None, Some((2, 3)), &st)), "p_phi: the address joins another on the other branch");
    assert!(decide(&on_paths(None, Some((1, 3)), &st)), "an escape before fstat reaches it");
}

/// The frame values of one slot, with their users as `set_libc_flow` links them.
fn with_nodes(mut seen: Evidence, nodes: Vec<(i64, i64, Def)>, reads: Vec<(u32, At)>) -> Evidence {
    let mut users = vec![Users::new(); nodes.len()];
    for (i, (_, _, def)) in nodes.iter().enumerate() {
        let from = match def {
            Def::Call(_, Some(b)) | Def::Store(Some(b)) => vec![*b],
            Def::Join(values) | Def::Write(_, _, values) => values.clone(),
            _ => Vec::new(),
        };
        for b in from {
            users[b as usize].push(i as u32);
        }
    }
    seen.nodes = nodes.into_iter().map(|(lo, hi, def)| Node { lo, hi, def }).collect();
    seen.users = users;
    seen.reads = reads;
    seen
}

#[test]
fn each_read_and_write_of_the_record_is_tied_to_a_call_that_takes_it() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    let decide = |seen: &Evidence| {
        let mut hints = vec![hint(-0xd8, &st, RangeType::Open)];
        release_shared(&mut hints, seen, &mut Vec::new(), &unknown, &f);
        !released(&hints[0], 32)
    };
    let fstat = (0, 2);
    let base = || Evidence { claims: vec![(-0xd8, Rc::clone(&st), false, fstat)], pred: vec![vec![]], ..Default::default() };
    let filled = |more: Vec<(i64, i64, Def)>, reads: Vec<(u32, At)>| {
        let mut nodes = vec![(-0xd8, -0xd0, Def::Open), (-0xd8, -0xd0, Def::Call(fstat, Some(0)))];
        nodes.extend(more);
        (nodes, reads)
    };

    let (nodes, reads) = filled(vec![], vec![(1, (0, 3))]);
    assert!(decide(&with_nodes(base(), nodes, reads)), "st.st_dev read after fstat");

    // fstat(fd, &st); read(fd, &st, 16); return st.st_dev;
    let mut more = base();
    more.handoffs.push((-0xd8, (0, 4), true));
    let (nodes, reads) = filled(vec![(-0xd8, -0xd0, Def::Call((0, 4), Some(1)))], vec![(2, (0, 5))]);
    assert!(!decide(&with_nodes(more, nodes, reads)), "o_read: the value read came from read(), not fstat");

    let mut peek = base();
    peek.handoffs.push((-0xd8, (0, 4), true));
    peek.reads_only.push((-0xd8, (0, 4)));
    let (nodes, reads) = filled(vec![(-0xd8, -0xd0, Def::Call((0, 4), Some(1)))], vec![(2, (0, 5))]);
    assert!(decide(&with_nodes(peek, nodes, reads)), "write(fd, &st, n) only reads what fstat filled");

    let (nodes, reads) = filled(vec![(-0xd8, -0xd0, Def::Call((0, 4), Some(1)))], vec![(2, (0, 5))]);
    assert!(decide(&with_nodes(base(), nodes, reads)), "a call not handed the slot leaves what fstat filled");
    let mut escaped = base();
    escaped.escapes.push((-0xd8, (0, 1)));
    let (nodes, reads) = filled(vec![(-0xd8, -0xd0, Def::Call((0, 4), Some(1)))], vec![(2, (0, 5))]);
    assert!(!decide(&with_nodes(escaped, nodes, reads)), "with the address stored away, any call may refill the slot");

    // p_local: the function writes words fstat never sees.
    let (nodes, reads) = filled(vec![(-0xd8, -0xd0, Def::Write((0, 6), false, vec![]))], vec![(2, (0, 7))]);
    assert!(!decide(&with_nodes(base(), nodes, reads)), "p_local: a write that reaches no call taking the record");

    // st.st_dev += 1 after fstat, and a write fstat then takes.
    let (nodes, reads) = filled(vec![(-0xd8, -0xd0, Def::Write((0, 6), false, vec![1]))], vec![(2, (0, 7))]);
    assert!(decide(&with_nodes(base(), nodes, reads)), "an update of what fstat filled");
    let nodes = || vec![(-0xd8, -0xd0, Def::Write((0, 1), false, vec![])), (-0xd8, -0xd0, Def::Call(fstat, Some(0)))];
    let mut sigaction = base();
    sigaction.reads_record.push((-0xd8, fstat));
    assert!(decide(&with_nodes(sigaction, nodes(), vec![])), "a write the call then reads, as sigaction's act");
    assert!(!decide(&with_nodes(base(), nodes(), vec![])), "a write fstat overwrites is another object's");

    // st.st_mode &= 0777, folded into a helper's effect: still an update.
    let mut helper = base();
    helper.handoffs.push((-0xd8, (0, 4), false));
    let (nodes, reads) = filled(vec![(-0xd8, -0xd0, Def::Write((0, 4), true, vec![1]))], vec![(1, (0, 3))]);
    assert!(decide(&with_nodes(helper, nodes, reads)), "an update of what fstat filled, handed on");

    // sscanf fills a member, the function reads it, and mktime takes the record.
    let (sscanf, mktime) = ((0, 2), (0, 6));
    let mut parse = Evidence { claims: vec![(-0xd8, Rc::clone(&st), false, mktime)], pred: vec![vec![]], ..Default::default() };
    parse.handoffs.push((-0xd8, sscanf, false));
    parse.reads_record.push((-0xd8, mktime));
    let nodes = vec![
        (-0xd8, -0xd0, Def::Open),
        (-0xd8, -0xd0, Def::Call(sscanf, Some(0))),
        (-0xd8, -0xd0, Def::Call(mktime, Some(1))),
    ];
    assert!(decide(&with_nodes(parse, nodes, vec![(1, (0, 4))])), "the value read goes on to mktime");

    // A loop updates the slot before a call after it takes the record. The
    // walk back from the update passes the loop's join, and the walk on
    // through it leaves the loop for mktime. stat64 only fills its record, so
    // the update is another object's (dash's init spills a pointer there).
    let after = (0, 9);
    let looped = |reads: bool| {
        let mut seen =
            Evidence { claims: vec![(-0xd8, Rc::clone(&st), false, after)], pred: vec![vec![]], ..Default::default() };
        if reads {
            seen.reads_record.push((-0xd8, after));
        }
        let nodes = vec![
            (-0xd8, -0xd0, Def::Open),
            (-0xd8, -0xd0, Def::Write((0, 3), true, vec![3, 0])),
            (-0xd8, -0xd0, Def::Call((0, 4), Some(1))),
            (-0xd8, -0xd0, Def::Join(vec![2, 1])),
            (-0xd8, -0xd0, Def::Call(after, Some(3))),
        ];
        with_nodes(seen, nodes, vec![])
    };
    assert!(decide(&looped(true)), "an update in a loop whose value mktime takes after it");
    assert!(!decide(&looped(false)), "an update in a loop that stat64 then overwrites");

    // parsetm copies the whole tm before mktime, members nothing set included.
    let only = || Evidence {
        claims: vec![(-0xd8, Rc::clone(&st), false, mktime)],
        reads_record: vec![(-0xd8, mktime)],
        pred: vec![vec![]],
        ..Default::default()
    };
    let nodes = vec![(-0xd8, -0xd0, Def::Open)];
    assert!(decide(&with_nodes(only(), nodes, vec![(0, (0, 4))])), "a member nothing set, read before mktime");
    let mut apart = only();
    apart.claims[0].3 = (1, 2);
    apart.reads_record[0].1 = (1, 2);
    apart.pred = vec![vec![], vec![0], vec![0]];
    let nodes = vec![(-0xd8, -0xd0, Def::Open)];
    assert!(!decide(&with_nodes(apart, nodes, vec![(0, (2, 4))])), "read on a branch mktime is not on");
}

#[test]
fn a_call_that_only_fills_the_record_ties_nothing_that_reaches_it() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    let decide = |seen: &Evidence| {
        let mut hints = vec![hint(-0xd8, &st, RangeType::Open)];
        release_shared(&mut hints, seen, &mut Vec::new(), &unknown, &f);
        !released(&hints[0], 32)
    };
    let (fstat, fill2) = ((1, 2), (2, 2));
    // Blocks: 0 the loop head, 1 fstat on odd iterations, 2 the other branch.
    let base = |reads: bool| {
        let mut seen = Evidence {
            claims: vec![(-0xd8, Rc::clone(&st), false, fstat)],
            pred: vec![vec![1, 2], vec![0], vec![0]],
            ..Default::default()
        };
        seen.handoffs.push((-0xd8, fill2, false));
        if reads {
            seen.reads_record.push((-0xd8, fstat));
        }
        seen
    };
    // lo_fill: fill2 fills the pair on even iterations and the function reads
    // it; the value goes around the loop into fstat, which overwrites it.
    let lo_fill = |reads: bool| {
        let nodes = vec![
            (-0xd8, -0xd0, Def::Open),
            (-0xd8, -0xd0, Def::Join(vec![0, 4])),
            (-0xd8, -0xd0, Def::Call(fstat, Some(1))),
            (-0xd8, -0xd0, Def::Call(fill2, Some(1))),
            (-0xd8, -0xd0, Def::Join(vec![2, 3])),
        ];
        let mut seen = with_nodes(base(reads), nodes, vec![(2, (1, 3)), (3, (2, 3))]);
        seen.carried = vec![(1, 4, 0)];
        seen
    };
    assert!(!decide(&lo_fill(false)), "lo_fill: the pair fill2 filled is no stat");
    assert!(!decide(&lo_fill(true)), "nor when the call takes the record around the loop, in a later iteration");

    // s_before_vol: the function writes and reads a pair, then fstat fills
    // the slot.
    let s_before = |reads: bool| {
        let mut seen = Evidence {
            claims: vec![(-0xd8, Rc::clone(&st), false, fstat)],
            pred: vec![vec![], vec![0]],
            ..Default::default()
        };
        if reads {
            seen.reads_record.push((-0xd8, fstat));
        }
        let nodes = vec![(-0xd8, -0xd0, Def::Write((0, 1), false, vec![])), (-0xd8, -0xd0, Def::Call(fstat, Some(0)))];
        with_nodes(seen, nodes, vec![(0, (0, 2))])
    };
    assert!(!decide(&s_before(false)), "s_before_vol: a pair fstat then overwrites");
    assert!(decide(&s_before(true)), "a record built for a call that reads it");

    // A read whose value is the loop head's join ties to no fill on the back
    // edge, only to one that reaches it from before the loop.
    let head = |entry: Def| {
        let nodes = vec![
            (-0xd8, -0xd0, entry),
            (-0xd8, -0xd0, Def::Join(vec![0, 2])),
            (-0xd8, -0xd0, Def::Call(fstat, Some(1))),
        ];
        let mut seen = with_nodes(base(false), nodes, vec![(1, (0, 3))]);
        seen.carried = vec![(1, 2, 0)];
        seen
    };
    assert!(!decide(&head(Def::Open)), "the record fstat filled in the iteration before");
    let before_loop = (0, 1);
    let mut first = base(false);
    first.claims.push((-0xd8, Rc::clone(&st), false, before_loop));
    let nodes = vec![
        (-0xd8, -0xd0, Def::Call(before_loop, None)),
        (-0xd8, -0xd0, Def::Join(vec![0, 2])),
        (-0xd8, -0xd0, Def::Call(fstat, Some(1))),
    ];
    let mut first = with_nodes(first, nodes, vec![(1, (0, 3))]);
    first.carried = vec![(1, 2, 0)];
    assert!(decide(&first), "a fill before the loop reaches the read");
    // After the loop, the same join is the record the last iteration filled.
    let mut after = head(Def::Open);
    after.pred.push(vec![0]);
    after.reads = vec![(1, (3, 1))];
    assert!(decide(&after), "a read after the loop, of what fstat filled in the last iteration");
}

#[test]
fn a_record_written_for_a_call_that_reads_it_keeps_its_slot_around_a_loop() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let word = base(&f, 8, type_metatype::TYPE_INT);
    let ts = record(
        &f,
        "timespec",
        16,
        vec![TypeField::new(0, 0, "tv_sec", Rc::clone(&word)), TypeField::new(1, 8, "tv_nsec", word)],
    );
    let decide = |seen: &Evidence| {
        let mut hints = vec![hint(-0x40, &ts, RangeType::Open)];
        release_shared(&mut hints, seen, &mut Vec::new(), &unknown, &f);
        !released(&hints[0], 16)
    };
    // Blocks: 0 the entry, 1 the loop head that calls nanosleep, 2 the body.
    let (nanosleep, helper) = ((1, 2), (2, 1));
    let base = || Evidence {
        claims: vec![(-0x40, Rc::clone(&ts), false, nanosleep)],
        reads_record: vec![(-0x40, nanosleep)],
        pred: vec![vec![], vec![0, 2], vec![1]],
        carried: vec![(1, 3, 1)],
        ..Default::default()
    };
    // `ts = rm` in the body reaches nanosleep again, around the loop.
    let nodes = vec![
        (-0x40, -0x38, Def::Write((0, 1), false, vec![])),
        (-0x40, -0x38, Def::Join(vec![0, 3])),
        (-0x40, -0x38, Def::Call(nanosleep, Some(1))),
        (-0x40, -0x38, Def::Write((2, 1), false, vec![])),
    ];
    assert!(decide(&with_nodes(base(), nodes, vec![])), "bandwidth_limit: ts = rm before nanosleep runs again");
    // A pair a function of the program fills in the body and the function
    // reads there goes around the loop into nanosleep: a read ties to no call
    // around a loop.
    let mut pair = base();
    pair.handoffs.push((-0x40, helper, false));
    let nodes = vec![
        (-0x40, -0x38, Def::Write((0, 1), false, vec![])),
        (-0x40, -0x38, Def::Join(vec![0, 3])),
        (-0x40, -0x38, Def::Call(nanosleep, Some(1))),
        (-0x40, -0x38, Def::Call(helper, Some(2))),
    ];
    assert!(!decide(&with_nodes(pair, nodes, vec![(3, (2, 2))])), "a pair read in the body is no timespec");
}

#[test]
fn a_load_or_store_through_the_address_is_tied_too() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let st = stat(&f);
    let decide = |seen: &Evidence| {
        let mut hints = vec![hint(-0xd8, &st, RangeType::Open)];
        release_shared(&mut hints, seen, &mut Vec::new(), &unknown, &f);
        !released(&hints[0], 32)
    };
    // Blocks: 0 the entry, 1 a loop the store runs in, 2 the call after it.
    let call = (2, 1);
    let seen = |reads: bool, store: bool| {
        let mut seen = Evidence {
            claims: vec![(-0xd8, Rc::clone(&st), false, call)],
            pred: vec![vec![], vec![0, 1], vec![1]],
            through: vec![(-0xd8, -0xd0, if store { (1, 1) } else { (2, 3) }, store)],
            ..Default::default()
        };
        if reads {
            seen.reads_record.push((-0xd8, call));
        }
        seen
    };
    assert!(decide(&seen(true, true)), "an inlined memset before a call that reads the record");
    assert!(!decide(&seen(false, true)), "a store fstat then overwrites");
    assert!(decide(&seen(false, false)), "a load of what the call filled");
    let mut early = seen(false, false);
    early.through[0].2 = (0, 1);
    assert!(!decide(&early), "a load before the call is another object's");
    // A load in a loop, of what the call filled in the iteration before.
    let mut looped = seen(false, false);
    looped.pred = vec![vec![], vec![0, 2], vec![1]];
    looped.through[0].2 = (1, 1);
    assert!(!decide(&looped), "a load in the loop, before the call");
}

#[test]
fn back_edges_and_loops_of_the_control_flow() {
    // 0 -> 1 -> 2 -> 1, 2 -> 3, 3 -> 3.
    let pred = vec![vec![], vec![0, 2], vec![1], vec![2, 3]];
    let back = back_edges(&pred);
    let mut edges: Vec<_> = back.into_iter().collect();
    edges.sort_unstable();
    assert_eq!(edges, vec![(2, 1), (3, 3)]);
    let c = components(&pred);
    assert_eq!(c[1], c[2]);
    assert_ne!(c[0], c[1]);
    assert_ne!(c[3], c[1]);
}

#[test]
fn only_inputs_exclusive_to_back_edges_are_carried() {
    let mut arrivals = smallvec::SmallVec::new();
    let mut carried = Vec::new();
    for (join, values) in [
        (1, &[(8, true), (0, true), (3, false), (8, false), (7, true), (7, true)][..]),
        (2, &[(0, false)][..]),
        (3, &[(u32::MAX, true), (0, true), (0, false)][..]),
        (4, &[(8, true), (7, false), (7, true), (3, true)][..]),
    ] {
        arrivals.extend_from_slice(values);
        record_carried(join, 10 + join, &mut arrivals, &mut carried);
        assert!(arrivals.is_empty());
    }
    assert_eq!(carried, [(1, 0, 11), (1, 7, 11), (3, u32::MAX, 13), (4, 3, 14), (4, 8, 14)]);
}

/// A 24-byte record of the Windows table: two 32-bit halves, a byte array and
/// a handle.
fn sdk(f: &TypeFactoryImpl) -> Rc<Datatype> {
    let word = base(f, 4, type_metatype::TYPE_UINT);
    let bytes = f.get_type_array(8, base(f, 1, type_metatype::TYPE_INT)).unwrap();
    let shell = f.get_type_struct("WNDTEST").unwrap();
    let fields = vec![
        TypeField::new(0, 0, "low", Rc::clone(&word)),
        TypeField::new(4, 4, "high", word),
        TypeField::new(8, 8, "data", bytes),
        TypeField::new(16, 16, "handle", charptr(f)),
    ];
    f.set_fields_struct_raw(&shell, fields, Vec::new(), 24, 8, crate::dtype::flags::sdk_record).unwrap()
}

#[test]
fn a_windows_record_keeps_what_initializes_it() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let decide = |t: &Rc<Datatype>, nodes: Vec<(i64, i64, Def)>, reads: Vec<(u32, At)>| {
        let seen =
            Evidence { claims: vec![(-0x40, Rc::clone(t), false, (1, 4))], pred: vec![vec![], vec![0], vec![0], vec![1, 2]], ..Default::default() };
        let mut hints = vec![hint(-0x40, t, RangeType::Open)];
        release_shared(&mut hints, &with_nodes(seen, nodes, reads), &mut Vec::new(), &unknown, &f);
        Rc::ptr_eq(&hints[0].type_, t)
    };
    let (own, libc) = (sdk(&f), stat(&f));
    let fill = (1, 4);
    let word = |def| (-0x40, -0x38, def);

    // si = {0}; GetStartupInfoW(&si);
    let cleared = || vec![word(Def::Write((0, 1), false, vec![])), word(Def::Call(fill, Some(0)))];
    assert!(decide(&own, cleared(), vec![]), "a store the call then fills over");
    assert!(!decide(&libc, cleared(), vec![]), "a libc record's rule is unchanged");
    assert!(!decide(&own, cleared(), vec![(0, (0, 2))]), "a value the function reads before the call is another object's");

    // wc = {0}; wc.hCursor = LoadCursorA(...); with nothing reading the zero.
    let replaced = vec![word(Def::Write((0, 1), false, vec![]))];
    assert!(decide(&own, replaced, vec![]), "a store nothing reads");

    // if (parent) GetWindowRect(parent, &rc); else rc = mi.rcWork; use(rc.left);
    let either = || {
        vec![
            word(Def::Open),
            word(Def::Call(fill, Some(0))),
            word(Def::Write((2, 1), false, vec![])),
            word(Def::Join(vec![1, 2])),
        ]
    };
    assert!(decide(&own, either(), vec![(3, (3, 1))]), "a store that meets the filled record at a join");
    assert!(!decide(&libc, either(), vec![(3, (3, 1))]), "a libc record's rule is unchanged");
    assert!(!decide(&own, either(), vec![(2, (2, 3)), (0, (2, 4))]), "a read of what the other branch held");
}

#[test]
fn a_whole_windows_record_used_as_one_number_is_a_number() {
    let f = factory();
    let word = base(&f, 4, type_metatype::TYPE_UINT);
    let shell = f.get_type_struct("FILETIME").unwrap();
    let halves = vec![TypeField::new(0, 0, "dwLowDateTime", Rc::clone(&word)), TypeField::new(4, 4, "dwHighDateTime", word)];
    let time = f.set_fields_struct_raw(&shell, halves, Vec::new(), 8, 4, crate::dtype::flags::sdk_record).unwrap();
    let number = base(&f, 8, type_metatype::TYPE_UINT);
    let copied = base(&f, 8, type_metatype::TYPE_UNKNOWN);
    let half = base(&f, 4, type_metatype::TYPE_INT);
    assert!(!holds(&time, &time, 0, &number), "ticks");
    assert!(holds(&time, &time, 0, &copied), "a copy of the record");
    assert!(holds(&time, &time, 4, &half), "its high half");
    let record = sdk(&f);
    assert!(holds(&record, &record, 0, &number), "a wider record's first two members, cleared at once");
    let port = base(&f, 4, type_metatype::TYPE_UNKNOWN);
    assert!(holds(&record, &record, 10, &port), "a word across later bytes of an array clears them");
    let shell = f.get_type_struct("SOCKADDR").unwrap();
    let bytes = f.get_type_array(14, base(&f, 1, type_metatype::TYPE_INT)).unwrap();
    let fields = vec![TypeField::new(0, 0, "sa_family", base(&f, 2, type_metatype::TYPE_UINT)), TypeField::new(2, 2, "sa_data", bytes)];
    let address = f.set_fields_struct_raw(&shell, fields, Vec::new(), 16, 2, crate::dtype::flags::sdk_record).unwrap();
    assert!(!holds(&address, &address, 4, &port), "a SOCKADDR's bytes are another record's members");
}

/// A pointer sits on an integer member of an SDK record only where the SDK
/// declares it as wide as one.
#[test]
fn an_address_sits_on_a_member_as_wide_as_a_pointer() {
    let f = factory();
    let (word, wide) = (base(&f, 4, type_metatype::TYPE_UINT), base(&f, 8, type_metatype::TYPE_UINT));
    let shell = f.get_type_struct("RECTEST").unwrap();
    let fields = vec![TypeField::new(0, 0, "code", Rc::clone(&word)), TypeField::new(4, 4, "flags", word), TypeField::new(8, 8, "parameter", wide)];
    let own = f.set_fields_struct_raw(&shell, fields, Vec::new(), 16, 8, crate::dtype::flags::sdk_record).unwrap();
    assert!(holds(&own, &own, 8, &charptr(&f)));
    assert!(!holds(&own, &own, 0, &charptr(&f)), "two members, not an address");
    let libc = stat(&f);
    assert!(!holds(&libc, &libc, 8, &charptr(&f)), "a libc record's rule is unchanged");
}
