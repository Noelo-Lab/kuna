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

fn record(f: &TypeFactoryImpl, name: &str, size: i32, fields: Vec<TypeField>) -> Rc<Datatype> {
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
    assert_eq!(fits(&st, -0x40, &charptr(&f), -0x38), Some(false), "man2html: a char * where st_ino is");
    assert_eq!(fits(&charptr(&f), -0x38, &st, -0x40), Some(false), "whichever hint is the record");
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    assert_eq!(fits(&st, -0x40, &word, -0x38), Some(true), "st_ino itself");
}

#[test]
fn an_integer_starts_on_a_member_and_may_span_several() {
    let f = factory();
    let st = stat(&f);
    let four = base(&f, 4, type_metatype::TYPE_INT);
    let eight = base(&f, 8, type_metatype::TYPE_UINT);
    assert_eq!(fits(&st, 0, &four, 24), Some(true), "st_mode");
    assert_eq!(fits(&st, 0, &four, 0), Some(true), "the low half of st_dev");
    assert_eq!(fits(&st, 0, &four, 12), Some(true), "the high half of st_ino, `st.st_ino >> 32`");
    assert_eq!(fits(&st, 0, &eight, 4), Some(false), "a word straddling st_dev and st_ino");
    assert_eq!(fits(&st, 0, &charptr(&f), 12), Some(false), "a pointer inside st_ino");
    assert_eq!(fits(&st, 0, &eight, 24), Some(true), "a copy of st_mode and st_uid together");
    assert_eq!(fits(&st, 0, &eight, 28), Some(false), "past the record's end");
    let unknown = base(&f, 1, type_metatype::TYPE_UNKNOWN);
    assert_eq!(fits(&st, 0, &unknown, 5), Some(true), "an untyped reference proves nothing");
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
    assert_eq!(fits(&pollfd, 0, &double, 0), Some(false), "tail: a double in the pollfd's slot");
    assert_eq!(fits(&stat(&f), 0, &pollfd, 0), Some(false), "dd: two libc records in one slot");
    assert_eq!(fits(&pollfd, 0, &pollfd, 0), None);
    assert_eq!(fits(&double, 0, &charptr(&f), 0), None, "not this rule's business");
}

#[test]
fn a_pointer_member_takes_a_pointer() {
    let f = factory();
    let sigaction = record(&f, "sigaction", 16, vec![TypeField::new(0, 0, "sa_handler", charptr(&f))]);
    assert_eq!(fits(&sigaction, 0, &charptr(&f), 0), Some(true));
}

#[test]
fn an_array_of_the_record_is_measured_per_element() {
    let f = factory();
    let st = stat(&f);
    let pair = f.get_type_array(2, Rc::clone(&st)).unwrap();
    let word = base(&f, 8, type_metatype::TYPE_UINT);
    assert_eq!(fits(&pair, 0, &word, 32 + 8), Some(true), "st_ino of the second element");
    assert_eq!(fits(&pair, 0, &charptr(&f), 32 + 8), Some(false));
}

#[test]
fn a_fieldless_shell_is_left_to_the_upstream_rule() {
    let f = factory();
    let shell = record(&f, "stat", 32, Vec::new());
    assert_eq!(fits(&shell, 0, &charptr(&f), 8), None);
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
    assert_eq!(fits(&act, -0xb8, &set, -0xb0), Some(true), "sigemptyset(&act.sa_mask)");
    assert_eq!(fits(&set, -0xb0, &act, -0xb8), Some(true), "whichever hint comes first");
    assert_eq!(fits(&act, -0xb8, &set, -0xb8), Some(false), "a sigset_t where sa_handler is");
}
