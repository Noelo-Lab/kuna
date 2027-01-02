//! `tests/stages/kuna-result-sign.xml` covers whole functions.

use super::*;

fn signed(constants: &[u64], size: i32) -> bool {
    let mut seen = Returned::default();
    for &bits in constants {
        seen.constant(bits, size);
    }
    seen.is_signed()
}

#[test]
fn small_negative_constants_make_a_result_signed() {
    assert!(signed(&[0xffff_ffea], 4));
    assert!(signed(&[0xffff_f000, 5], 4));
    assert!(signed(&[0, 0xffff_ffff], 4));
    assert!(!signed(&[0, 1], 4));
}

#[test]
fn a_lone_minus_one_can_be_the_largest_unsigned_number() {
    assert!(!signed(&[0xffff_ffff], 4));
    assert!(!signed(&[0xffff_ffff, 7], 4));
}

#[test]
fn a_large_constant_with_the_top_bit_refuses() {
    assert!(!signed(&[0, 0x8000_000e], 4));
    assert!(!signed(&[0, 0xffff_ffff, 0x8000_000e], 4));
    assert!(!signed(&[0xffff_ffea, 0xffff_efff], 4));
}

#[test]
fn an_unsigned_use_refuses() {
    let mut seen = Returned { signed: true, ..Returned::default() };
    assert!(seen.is_signed());
    seen.unsigned = true;
    assert!(!seen.is_signed());
}
