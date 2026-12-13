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
    release_shared(&mut filled, &branches(Some(false), &[], &st), &mut Vec::new(), &unknown, &f);
    assert_eq!(filled[0].type_.get_name(), "stat", "fstat(fd, &st) then a helper reading it keeps the record");
    assert_eq!(filled[0].type_.num_depend(), 5);

    let mut kept = shared();
    release_shared(&mut kept, &branches(None, &writes, &st), &mut Vec::new(), &unknown, &f);
    assert_eq!(kept[0].type_.num_depend(), 5, "a member the program writes, with no hand-off, stays a member");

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

    // Past the record's first byte, any hand-off on a struct member is that
    // member's: bash's time_command hands difftimeval an rusage's ru_stime.
    let untyped = |at: i64| Evidence {
        handoffs: vec![(at, (0, 5), false)],
        writes: vec![(-0xc0, -0xbc, (0, 1))],
        ..Default::default()
    };
    let mut member = vec![hint(-0xd8, &act, RangeType::Open)];
    release_shared(&mut member, &untyped(-0xd0), &mut Vec::new(), &unknown, &f);
    assert_eq!(member[0].type_.get_name(), "sigaction", "a helper handed &act.sa_mask takes the member");
    let mut first = vec![hint(-0xd8, &act, RangeType::Open)];
    release_shared(&mut first, &untyped(-0xd8), &mut Vec::new(), &unknown, &f);
    assert!(released(&first[0], 32), "at the record's first byte it takes the record, built by the function");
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
    release_shared(&mut beside, &Evidence { pairs: vec![-0xb8], ..Default::default() }, &mut Vec::new(), &unknown, &f);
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
    release_shared(&mut own, &given(&[(-0xd0, Rc::clone(&word), false)]), &mut Vec::new(), &unknown, &f);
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
    release_shared(&mut hints, &given(&[(-0x68, Rc::clone(&same), false)]), &mut Vec::new(), &unknown, &f);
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
    release_shared(&mut elsewhere, &given(&[]), &mut released, &unknown, &f);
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
