//! Tests for the libc-aggregate fit rule (kuna `libctypes`, `kuna_libcfit`).
//!
//! The walk needs a decompiled function and is covered end to end by
//! `tests/stages/kuna-libctypes.xml` (the `kwset`-shaped container passes).
//! These pin which declared types and access ranges can refuse the vote.

use super::*;

use crate::dtype::{flags, TypeFactory, TypeFactoryImpl};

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

fn sized_ptr(f: &TypeFactoryImpl, name: &str, size: i32) -> Rc<Datatype> {
    let shell = f.get_type_struct(name).unwrap();
    let shell = if size > 0 {
        f.set_fields_struct_raw(&shell, Vec::new(), Vec::new(), size, 8, flags::type_incomplete).unwrap()
    } else {
        shell
    };
    f.get_type_pointer(8, shell, 1).unwrap()
}

#[test]
fn a_libc_aggregate_pointer_is_measured_against_its_width() {
    let f = factory();
    assert_eq!(libc_pointee_size(&sized_ptr(&f, "obstack", 88)), Some(88));
    assert_eq!(libc_pointee_size(&sized_ptr(&f, "_IO_FILE", 216)), Some(216));
}

#[test]
fn a_program_struct_or_a_primitive_is_not_this_rules_business() {
    let f = factory();
    assert_eq!(libc_pointee_size(&sized_ptr(&f, "struct_3", 40)), None);
    let int4 = f.get_base(4, type_metatype::TYPE_INT).unwrap();
    assert_eq!(libc_pointee_size(&f.get_type_pointer(8, int4, 1).unwrap()), None);
}

#[test]
fn a_zero_width_declaration_has_no_end_to_read_past() {
    let f = factory();
    assert_eq!(libc_pointee_size(&sized_ptr(&f, "stat", 0)), None);
}

#[test]
fn an_offset_past_the_end_or_before_the_start_does_not_fit() {
    assert!(fits(0x18, 0, 8, 88));
    assert!(!fits(40, 0, 1, 40), "rsyslog: `&v1[1]` past a mutex, handed to pthread_cond_init");
    assert!(!fits(88, 0, 8, 88), "kwset's first word after its obstack");
    assert!(!fits(-8, 0, 4, 144));
}

#[test]
fn a_step_must_be_a_whole_number_of_aggregates() {
    assert!(!fits(-8, 152, 4, 144), "wc: `failed` before `&fstatus[i].st`");
    assert!(!fits(48, 120, 4, 40), "libselinux: a mutex inside 120-byte records");
    assert!(fits(8, 16, 8, 16), "an array of timespec keeps the name");
    assert!(fits(0x88 - 144, 144, 4, 144), "`p[-1].field` of an array of stat");
    assert!(!fits(0x8c - 144, 144, 8, 144), "an access straddling two elements");
    assert!(fits(0x2c, 1, 1, 60), "an unknown index proves nothing");
    assert!(fits(0, 8, 8, 144), "a word-at-a-time copy of a stat");
    assert!(fits(0x10, 8, 4, 60), "a phi between two termios fields");
}

#[test]
fn a_high_bit_stride_is_larger_than_a_libc_aggregate() {
    assert!(!fits(0, i64::MIN, 8, 88), "a high-bit stride is larger than an obstack");
    assert!(!fits(0, i64::MIN, 1, 40), "a high-bit stride is larger than a mutex");
}

#[test]
fn a_wrapped_access_endpoint_is_not_inside_a_libc_aggregate() {
    assert!(fits(80, 0, 8, 88), "the last word of an obstack fits exactly");
    assert!(!fits(i64::MAX, 0, 8, 88), "a wrapped endpoint is not inside an obstack");
}

fn sigaction_head(f: &TypeFactoryImpl) -> Rc<Datatype> {
    let word = f.get_base(8, type_metatype::TYPE_UINT).unwrap();
    let mask = f.get_type_array(2, Rc::clone(&word)).unwrap();
    let int4 = f.get_base(4, type_metatype::TYPE_INT).unwrap();
    let shell = f.get_type_struct("sigaction").unwrap();
    let fields = vec![
        crate::dtype::TypeField::new(0, 0, "sa_handler", word),
        crate::dtype::TypeField::new(1, 8, "sa_mask", mask),
        crate::dtype::TypeField::new(2, 24, "sa_flags", int4),
    ];
    f.set_fields_struct_raw(&shell, fields, Vec::new(), 32, 8, 0).unwrap()
}

#[test]
fn a_member_is_found_only_where_it_starts() {
    let f = factory();
    let sa = sigaction_head(&f);
    assert!(laid_out(&sa));
    assert_eq!(member_width_at(&sa, 0), Some(8));
    assert_eq!(member_width_at(&sa, 16), Some(8), "the second word of the mask array");
    assert_eq!(member_width_at(&sa, 24), Some(4), "cronie: sa_flags, where a word loop meets a narrower member");
    assert_eq!(member_width_at(&sa, 28), None, "padding");
    assert_eq!(member_width_at(&sa, 4), None, "inside sa_handler");
    assert!(!laid_out(&f.get_type_struct("stat").unwrap()), "a fieldless shell has no members to meet");
}

#[test]
fn a_named_record_without_members_is_incomplete() {
    let f = factory();
    let sockaddr = sized_ptr(&f, "sockaddr", 16).get_ptr_to().unwrap();
    assert!(incomplete(&sockaddr), "the table names sockaddr and gives it no members");
    assert!(!incomplete(&sigaction_head(&f)), "a laid-out record");
    let program = sized_ptr(&f, "struct_3", 16).get_ptr_to().unwrap();
    assert!(!incomplete(&program), "a structure the program's own accesses built");
}

#[test]
fn only_the_ctype_tables_are_pointer_pairs() {
    let f = factory();
    let pair = |size, meta| {
        let e = f.get_base(size, meta).unwrap();
        let p = f.get_type_pointer(8, e, 1).unwrap();
        f.get_type_pointer(8, p, 1).unwrap()
    };
    assert!(is_pointer_pair(&pair(2, type_metatype::TYPE_UINT)), "__ctype_b_loc");
    assert!(is_pointer_pair(&pair(4, type_metatype::TYPE_INT)), "__ctype_tolower_loc");
    assert!(!is_pointer_pair(&pair(1, type_metatype::TYPE_INT)), "char **");
    assert!(!is_pointer_pair(&pair(8, type_metatype::TYPE_UINT)));
}
