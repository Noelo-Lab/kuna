//! Tests for kuna `ptrptr`: [`concrete_pointer`] decides which loaded or
//! stored values may give their address one more pointer level, and
//! [`small_literal`] which stored literals are numbers.

use super::*;

use crate::dtype::{TypeFactory, TypeFactoryImpl};

fn factory() -> TypeFactoryImpl {
    let f = TypeFactoryImpl::new();
    f.set_default_alignment_map();
    f.set_max_basetype_size(8);
    f.set_core_type("undefined", 1, type_metatype::TYPE_UNKNOWN, false).unwrap();
    f.set_core_type("undefined8", 8, type_metatype::TYPE_UNKNOWN, false).unwrap();
    f.set_core_type("char", 1, type_metatype::TYPE_INT, true).unwrap();
    f.set_core_type("long", 8, type_metatype::TYPE_INT, false).unwrap();
    f.set_core_type("void", 1, type_metatype::TYPE_VOID, false).unwrap();
    f.cache_core_types().unwrap();
    f
}

fn ptr(f: &TypeFactoryImpl, to: Rc<Datatype>) -> Rc<Datatype> {
    f.get_type_pointer(8, to, 1).unwrap()
}

#[test]
fn a_pointer_to_a_concrete_type_may_gain_a_level() {
    let f = factory();
    let char_ptr = ptr(&f, f.get_type_char(1).unwrap());
    let long_ptr = ptr(&f, f.get_base(8, type_metatype::TYPE_INT).unwrap());
    assert!(concrete_pointer(&char_ptr, 8));
    assert!(concrete_pointer(&long_ptr, 8));
}

#[test]
fn a_void_pointer_names_no_element_type() {
    let f = factory();
    let void_ptr = ptr(&f, f.get_type_void().unwrap());
    assert!(!concrete_pointer(&void_ptr, 8));
}

#[test]
fn a_pointer_to_a_pointer_never_gains_a_third_level() {
    let f = factory();
    let char_ptr_ptr = ptr(&f, ptr(&f, f.get_type_char(1).unwrap()));
    assert!(!concrete_pointer(&char_ptr_ptr, 8));
}

#[test]
fn a_pointer_to_an_unknown_word_keeps_upstreams_fixed_point() {
    let f = factory();
    let node = ptr(&f, f.get_base(8, type_metatype::TYPE_UNKNOWN).unwrap());
    assert!(!concrete_pointer(&node, 8));
}

#[test]
fn a_scalar_or_a_narrow_pointer_is_not_a_candidate() {
    let f = factory();
    let long_t = f.get_base(8, type_metatype::TYPE_INT).unwrap();
    assert!(!concrete_pointer(&long_t, 8));
    let char_ptr = ptr(&f, f.get_type_char(1).unwrap());
    assert!(!concrete_pointer(&char_ptr, 4));
}

#[test]
fn a_literal_near_zero_of_either_sign_is_a_number() {
    assert!(small_literal(5, 8));
    assert!(small_literal(u64::MAX, 8));
    assert!(small_literal(0xffff_ffff, 4));
    assert!(!small_literal(0, 8));
    assert!(!small_literal(0x40_0000, 8));
    assert!(!small_literal(0xffff_ffff, 8));
}
