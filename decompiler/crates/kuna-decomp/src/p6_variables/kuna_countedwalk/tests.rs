use super::*;
use slotmap::KeyData;

fn vn(n: u64) -> VarnodeId {
    VarnodeId::from(KeyData::from_ffi(n | (1 << 32)))
}

/// `(buf + i) + (len - i)`: the leaf added to both the pointer and the count
/// cancels, leaving the stack pointer, the frame offset and the length.
#[test]
fn a_leaf_in_both_the_pointer_and_the_count_cancels() {
    let (sp, i, len) = (vn(1), vn(2), vn(3));
    let start = Linear::leaf(sp).add(&Linear::constant(-0xa0), 1).unwrap().add(&Linear::leaf(i), 1).unwrap();
    let count = Linear::leaf(len).add(&Linear::leaf(i), -1).unwrap();
    let end = start.add(&count, 1).unwrap();
    assert_eq!(end.constant, -0xa0);
    assert_eq!(end.coef(sp), 1);
    assert_eq!(end.coef(i), 0);
    assert_eq!(end.coef(len), 1);
    assert_eq!(end.terms.len(), 2);
}

/// A counter that steps by 8 up to zero over a pointer that steps by 8: the
/// steps are `(0 - k0) / 8`, and `8 * steps` is `-k0`.
#[test]
fn the_span_scales_by_step_over_delta() {
    let (start_i, end_i) = (vn(4), vn(5));
    let k0 = Linear::leaf(start_i).add(&Linear::leaf(end_i), -1).unwrap();
    let span = Linear::constant(0).add(&k0, -1).unwrap().scale(1).unwrap();
    assert_eq!(span.coef(end_i), 1);
    assert_eq!(span.coef(start_i), -1);
}

/// Forms stay small: past [`MAX_TERMS`] leaves a form is abandoned.
#[test]
fn a_form_with_too_many_leaves_is_abandoned() {
    let mut form = Linear::constant(0);
    for n in 0..MAX_TERMS as u64 {
        form = form.add(&Linear::leaf(vn(10 + n)), 1).unwrap();
    }
    assert!(form.add(&Linear::leaf(vn(100)), 1).is_none());
}
