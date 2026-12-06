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
    assert_eq!(fits(&st, 0, &four, 12, &f), Some(true), "the high half of st_ino, `st.st_ino >> 32`");
    assert_eq!(fits(&st, 0, &eight, 4, &f), Some(false), "a word straddling st_dev and st_ino");
    assert_eq!(fits(&st, 0, &charptr(&f), 12, &f), Some(false), "a pointer inside st_ino");
    assert_eq!(fits(&st, 0, &eight, 24, &f), Some(true), "a copy of st_mode and st_uid together");
    assert_eq!(fits(&st, 0, &eight, 28, &f), Some(false), "past the record's end");
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    assert_eq!(fits(&st, 0, &unknown, 5, &f), Some(true), "an untyped reference proves nothing");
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
    release_shared(&mut hints, &[], &unknown, &f);
    assert!(released(&hints[0], 32), "man2html: the argv array's slot loses the record's members");
    assert!(shell_of(&hints[0], "stat") && !Rc::ptr_eq(&hints[0].type_, &st), "the fieldless stat the tables declared before");
    assert_eq!(f.find_by_name("stat").unwrap().map(|t| t.num_depend()), Some(5), "the name still finds the laid-out record");
    assert_eq!(hints[1].type_.get_metatype(), type_metatype::TYPE_PTR, "the pointer is untouched");

    let word = base(&f, 8, type_metatype::TYPE_UINT);
    let mut agree = vec![hint(-0x40, &st, RangeType::Open), hint(-0x38, &word, RangeType::Fixed)];
    release_shared(&mut agree, &[], &unknown, &f);
    assert_eq!(agree[0].type_.get_name(), "stat", "st_ino itself agrees with the record");
}

#[test]
fn a_call_taking_the_slot_as_another_struct_releases_it() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let (act, set) = sigaction(&f);
    let other = program_record(&f, "struct_9", 32, vec![TypeField::new(0, 0, "a", base(&f, 8, type_metatype::TYPE_INT))]);
    let mut hints = vec![hint(-0xd8, &act, RangeType::Open), hint(-0xd0, &set, RangeType::Open)];
    release_shared(&mut hints, &[(-0xd8, Rc::clone(&other), false)], &unknown, &f);
    assert!(
        released(&hints[0], 32) && released(&hints[1], 16),
        "dd: ifstat(1, &act) takes the sigaction's slot as a struct stat, and the member record goes too"
    );

    let mut own = vec![hint(-0xd8, &act, RangeType::Open)];
    release_shared(&mut own, &[(-0xd8, Rc::clone(&act), false), (-0xd0, set, false)], &unknown, &f);
    assert_eq!(own[0].type_.get_name(), "sigaction", "sigaction(2, &act, 0) and sigemptyset(&act.sa_mask)");

    let mut beside = vec![hint(-0xd8, &act, RangeType::Open)];
    release_shared(&mut beside, &[(-0xb8, other, false)], &unknown, &f);
    assert_eq!(beside[0].type_.get_name(), "sigaction", "a claim past the record's end is a neighbour's");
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
    release_shared(&mut hints, &[(-0x11d8, program, false)], &unknown, &f);
    assert_eq!(hints[0].type_.get_name(), "stat", "cp: a pointer or a program struct beside DWARF's stat changes nothing");

    let uts = utsname(&f, true);
    let mut shared = vec![hint(-0x11d8, &dwarf, RangeType::Open), hint(-0x11d8, &uts, RangeType::Open)];
    release_shared(&mut shared, &[(-0x11d8, Rc::clone(&uts), false)], &unknown, &f);
    assert!(Rc::ptr_eq(&shared[0].type_, &dwarf), "kmod do_modinfo: stat(modname, &buf) keeps DWARF's stat, as before");
    assert!(
        Rc::ptr_eq(&shared[1].type_, &unknown) && shared[1].size == 1,
        "and the address uname(&buf) takes is untyped, as when uname took a void *"
    );

    let rusage = program_record(&f, "rusage", 144, vec![TypeField::new(0, 0, "ru_utime", Rc::clone(&dwarf))]);
    let mut filled = vec![hint(-0x398, &dwarf, RangeType::Open)];
    release_shared(&mut filled, &[(-0x398, rusage, false)], &unknown, &f);
    assert!(Rc::ptr_eq(&filled[0].type_, &dwarf), "bash time_command: getrusage(0, &v29) leaves DWARF's record");

    let spwd = program_record(&f, "spwd", 72, vec![TypeField::new(0, 0, "sp_namp", charptr(&f))]);
    let passwd = program_record(&f, "passwd", 48, vec![TypeField::new(0, 0, "pw_name", charptr(&f))]);
    let mut met_before = vec![hint(-0x20e8, &spwd, RangeType::Open)];
    release_shared(&mut met_before, &[(-0x20e8, passwd, false)], &unknown, &f);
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
    release_shared(&mut hints, &[select.clone(), setrlimit.clone()], &unknown, &f);
    assert!(
        hints.iter().all(|h| Rc::ptr_eq(&h.type_, &unknown) && h.size == 1),
        "init segv_handler: select(.., &timeout) and setrlimit(4, &timeout) share it, and both took a void * before"
    );

    let mut alone = vec![hint(-0xb8, &timeval, RangeType::Open), hint(-0xb8, &word, RangeType::Fixed)];
    release_shared(&mut alone, &[select.clone()], &unknown, &f);
    assert!(Rc::ptr_eq(&alone[0].type_, &timeval), "a slot select alone takes keeps the record");

    let gettimeofday = (-0xb8, Rc::clone(&timeval), false);
    let mut before = vec![hint(-0xb8, &timeval, RangeType::Open), hint(-0xb8, &rlimit, RangeType::Open)];
    release_shared(&mut before, &[select, gettimeofday, setrlimit], &unknown, &f);
    assert!(Rc::ptr_eq(&before[0].type_, &timeval), "a call that declared it before still hands DWARF's record over");
    assert!(Rc::ptr_eq(&before[1].type_, &unknown), "and the new name gives it up");
}

#[test]
fn a_record_under_a_new_name_is_asked_about_wherever_it_came_from() {
    let f = factory();
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    let four = base(&f, 4, type_metatype::TYPE_UINT);
    let mut hints = vec![hint(-0x1c8, &utsname(&f, false), RangeType::Open), hint(-0x1c4, &four, RangeType::Fixed)];
    release_shared(&mut hints, &[], &unknown, &f);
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
    release_shared(&mut hints, &[], &unknown, &f);
    assert!(released(&hints[0], 8), "tail: the double's word");
    assert_eq!(hints[0].type_.get_metatype(), type_metatype::TYPE_UNKNOWN, "pollfd is a name the tables gained");

    let mut locked = vec![hint(0x10, &pollfd, RangeType::Fixed), hint(0x10, &double, RangeType::Fixed)];
    locked[0].flags = crate::varmap::TYPELOCK;
    release_shared(&mut locked, &[], &unknown, &f);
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
