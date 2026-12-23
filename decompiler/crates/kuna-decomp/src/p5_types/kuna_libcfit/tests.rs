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
    assert_eq!(libc_pointee_size(&sized_ptr(&f, "obstack", 88), Some(&f)), Some(88));
    assert_eq!(libc_pointee_size(&sized_ptr(&f, "_IO_FILE", 216), Some(&f)), Some(216));
}

#[test]
fn a_program_struct_or_a_primitive_is_not_this_rules_business() {
    let f = factory();
    assert_eq!(libc_pointee_size(&sized_ptr(&f, "struct_3", 40), Some(&f)), None);
    let int4 = f.get_base(4, type_metatype::TYPE_INT).unwrap();
    assert_eq!(libc_pointee_size(&f.get_type_pointer(8, int4, 1).unwrap(), Some(&f)), None);
}

#[test]
fn a_zero_width_declaration_has_no_end_to_read_past() {
    let f = factory();
    assert_eq!(libc_pointee_size(&sized_ptr(&f, "stat", 0), Some(&f)), None);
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
    f.kuna_mark_libc_layout("sigaction");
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
    assert!(laid_out(&sa, &f));
    assert_eq!(member_width_at(&sa, 0), Some(8));
    assert_eq!(member_width_at(&sa, 16), Some(8), "the second word of the mask array");
    assert_eq!(member_width_at(&sa, 24), Some(4), "cronie: sa_flags, where a word loop meets a narrower member");
    assert_eq!(member_width_at(&sa, 28), None, "padding");
    assert_eq!(member_width_at(&sa, 4), None, "inside sa_handler");
    f.kuna_mark_libc_layout("stat");
    assert!(!laid_out(&f.get_type_struct("stat").unwrap(), &f), "a fieldless shell has no members to meet");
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

#[test]
fn a_program_record_under_a_name_new_to_the_tables_is_not_measured() {
    let f = factory();
    let word = f.get_base(8, type_metatype::TYPE_UINT).unwrap();
    let laid = |name: &str| {
        let shell = f.get_type_struct(name).unwrap();
        let fields = vec![crate::dtype::TypeField::new(0, 0, "first", Rc::clone(&word))];
        let rec = f.set_fields_struct_raw(&shell, fields, Vec::new(), 48, 8, 0).unwrap();
        f.get_type_pointer(8, rec, 1).unwrap()
    };
    let addrinfo = laid("addrinfo");
    assert_eq!(libc_pointee_size(&addrinfo, Some(&f)), None, "ssh connect_to_helper: DWARF's struct addrinfo");
    assert_eq!(libc_pointee_size(&laid("stat"), Some(&f)), Some(48), "a name the tables carried before");
    f.kuna_mark_libc_layout("addrinfo");
    assert_eq!(libc_pointee_size(&addrinfo, Some(&f)), Some(48), "the table's own layout");
}

#[test]
fn a_record_the_image_defined_is_not_the_tables() {
    let f = factory();
    let word = f.get_base(8, type_metatype::TYPE_UINT).unwrap();
    let shell = f.get_type_struct("addrinfo").unwrap();
    let fields = vec![crate::dtype::TypeField::new(0, 0, "ai_flags", word)];
    let dwarf = f.set_fields_struct_raw(&shell, fields, Vec::new(), 48, 8, 0).unwrap();
    assert!(!laid_out(&dwarf, &f), "ssh connect_to_helper: DWARF's struct addrinfo keeps `v3->ai_flags`");
    f.kuna_mark_libc_layout("addrinfo");
    assert!(laid_out(&dwarf, &f));
}

#[test]
fn a_record_passed_by_value_fits_the_parameters() {
    use kuna_base::address::RangeList;
    use kuna_base::space::{addrspace_flags, spacetype, AddrSpace};
    let space = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "stack", false, 8, 1, 4, addrspace_flags::hasphysical, 1, 1));
    let mut local = RangeList::new();
    local.insert_range(Rc::clone(&space), 0xffff_ffff_ffff_f000, 0xffff_ffff_ffff_ffff);
    local.insert_range(Rc::clone(&space), 0, 0x1000);
    let mut params = RangeList::new();
    params.insert_range(Rc::clone(&space), 8, 0x1000);
    let neg = |off: u64| 0u64.wrapping_sub(off);
    assert!(!outside_the_frame(&space, neg(0x98), 0x80, &local, &params), "a fd_set inside the locals");
    assert!(outside_the_frame(&space, neg(0x18), 0x80, &local, &params), "select's fd_set running past the frame's top");
    assert!(!outside_the_frame(&space, 8, 0x180, &local, &params), "utmpdump newtoold: `struct utmp src` on the stack");
    assert!(outside_the_frame(&space, neg(8), 0x10, &local, &params), "an extent crossing into the parameters");
}

/// A `struct utsname` cut to 24 bytes: two eight-byte strings, then a word.
fn utsname(f: &TypeFactoryImpl) -> Rc<Datatype> {
    let string = f.get_type_array(8, f.get_base(1, type_metatype::TYPE_INT).unwrap()).unwrap();
    let shell = f.get_type_struct("utsname").unwrap();
    let fields = vec![
        crate::dtype::TypeField::new(0, 0, "sysname", Rc::clone(&string)),
        crate::dtype::TypeField::new(1, 8, "release", string),
        crate::dtype::TypeField::new(2, 16, "machine", f.get_base(8, type_metatype::TYPE_UINT).unwrap()),
    ];
    f.set_fields_struct_raw(&shell, fields, Vec::new(), 24, 8, 0).unwrap()
}

fn access(at: i64, size: i32) -> crate::kuna_protoorder::Access {
    crate::kuna_protoorder::Access {
        op: OpId::default(),
        value: VarnodeId::default(),
        at,
        stride: 0,
        size,
        store: false,
        loose: false,
    }
}

#[test]
fn an_access_from_inside_a_string_spanning_its_elements_is_another_objects() {
    let f = factory();
    let uts = utsname(&f);
    assert!(across_elements(&[access(4, 4)], &uts), "e2fsck: st_mode read four bytes into sysname");
    assert!(across_elements(&[access(1, 8)], &uts), "a word spanning sysname and release");
    assert!(!across_elements(&[access(8, 1), access(9, 1)], &uts), "release[0] and release[1]");
    assert!(!across_elements(&[access(8, 8)], &uts), "a word at the start of release, an inlined compare");
    assert!(!across_elements(&[access(16, 4)], &uts), "the low half of a word member");
    assert!(!across_elements(&[access(20, 8)], &uts), "past the end is the overrun rule's");
    let int = f.get_base(4, type_metatype::TYPE_INT).unwrap();
    let shell = f.get_type_struct("tm").unwrap();
    let fields = vec![
        crate::dtype::TypeField::new(0, 0, "tm_isdst", int),
        crate::dtype::TypeField::new(1, 8, "tm_gmtoff", f.get_base(8, type_metatype::TYPE_INT).unwrap()),
    ];
    let tm = f.set_fields_struct_raw(&shell, fields, Vec::new(), 16, 8, 0).unwrap();
    assert!(!across_elements(&[access(4, 4)], &tm), "diffutils mktime_z: a copy through the padding after tm_isdst");
    assert!(!across_elements(&[access(0, 8)], &tm), "tm_isdst and the padding as one word");
    let p = f.get_type_pointer(8, Rc::clone(&uts), 1).unwrap();
    assert!(asked_record(&p, Some(&f)).is_some(), "a utsname the image defined is asked: the tables gained the name");
    assert!(asked_record(&sized_ptr(&f, "stat", 16), Some(&f)).is_none(), "a fieldless shell has no elements");
    let shell = f.get_type_struct("termios").unwrap();
    let fields = vec![crate::dtype::TypeField::new(0, 0, "c_cc", f.get_type_array(8, f.get_base(1, type_metatype::TYPE_INT).unwrap()).unwrap())];
    let dwarf = f.set_fields_struct_raw(&shell, fields, Vec::new(), 8, 8, 0).unwrap();
    let dp = f.get_type_pointer(8, Rc::clone(&dwarf), 1).unwrap();
    assert!(asked_record(&dp, Some(&f)).is_none(), "libedit: DWARF's termios, a name the tables carried before");
    f.kuna_mark_libc_layout("termios");
    assert!(asked_record(&dp, Some(&f)).is_some(), "the table's own termios");
}

/// The legacy Microsoft runtime's stream record at its x64 offsets.
fn iobuf(f: &TypeFactoryImpl) -> Rc<Datatype> {
    let byte = f.get_base(1, type_metatype::TYPE_INT).unwrap();
    let ptr = f.get_type_pointer(8, byte, 1).unwrap();
    let int4 = f.get_base(4, type_metatype::TYPE_INT).unwrap();
    f.kuna_mark_libc_layout("FILE");
    let shell = f.get_type_struct("FILE").unwrap();
    let fields = vec![
        crate::dtype::TypeField::new(0, 0, "_ptr", Rc::clone(&ptr)),
        crate::dtype::TypeField::new(1, 8, "_cnt", Rc::clone(&int4)),
        crate::dtype::TypeField::new(2, 16, "_base", ptr),
        crate::dtype::TypeField::new(3, 24, "_flag", int4),
    ];
    f.set_fields_struct_raw(&shell, fields, Vec::new(), 48, 8, 0).unwrap()
}

/// mingw's printf core indexes its `dest` bytewise where `fputc` calls it a
/// `FILE *`: the record holds no array, so the index is no member access. A
/// record with an array keeps the snap to it (`&entry->d_name[len - 5]`).
#[test]
fn an_unknown_index_meets_only_a_record_with_an_array() {
    let f = factory();
    let file = iobuf(&f);
    assert!(laid_out(&file, &f));
    assert!(holds_no_array(&file), "_ptr is a pointer, not a buffer");
    assert!(!holds_no_array(&utsname(&f)), "sysname[i]");
    assert!(!holds_no_array(&sigaction_head(&f)), "sa_mask");
}

/// A byte of a pointer member is no member's value; four bytes of one are the
/// low half a narrowed pointer difference reads.
#[test]
fn a_byte_of_a_pointer_member_is_not_the_member() {
    let f = factory();
    let file = iobuf(&f);
    assert!(pointer_split(&file, 0, Some(1)), "mingw's scanf core reading a string byte");
    assert!(pointer_split(&file, 1, None), "a pointer stepped one byte");
    assert!(pointer_split(&file, 17, None), "inside _base");
    assert!(!pointer_split(&file, 0, Some(4)), "(int)(f->_ptr - f->_base)");
    assert!(!pointer_split(&file, 0, Some(8)), "the member itself");
    assert!(!pointer_split(&file, 16, None), "the start of _base");
    assert!(!pointer_split(&file, 24, Some(1)), "a byte test of _flag");
    assert!(!pointer_split(&file, 25, None), "inside an integer member");
}
