use super::*;
use crate::{context::OpId, heritage::LoadGuard};
use kuna_base::space::{spacetype, AddrSpace};

fn partial_guard() -> LoadGuard {
    let space = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "stack",
        false,
        4,
        1,
        1,
        0,
        0,
        0,
    ));
    let mut guard = LoadGuard::set(OpId::default(), &space, 0xffff_f000);
    guard.minimum_offset = 0xfffe_f000;
    guard.maximum_offset = 0xffff_ffff;
    guard.analysis_state = 1;
    guard
}

#[test]
fn partial_signed_range_guards_the_array_base() {
    let guard = partial_guard();
    for offset in [0, 4, 8, 12] {
        assert!(window_overlaps(
            &guard,
            4,
            None,
            guard.pointer_base + offset,
            4,
            true,
            &[]
        ));
    }
    assert!(window_overlaps(
        &guard,
        4,
        None,
        guard.pointer_base - 4,
        8,
        true,
        &[]
    ));
    assert!(!window_overlaps(
        &guard,
        4,
        None,
        guard.minimum_offset,
        4,
        true,
        &[]
    ));
    assert!(!window_overlaps(
        &guard,
        4,
        None,
        guard.pointer_base + 16,
        4,
        true,
        &[]
    ));
}

/// The counter behind `int v[15]` in `for (i = 0; i < 15; i++) v[i] = 0;`: the range holds 15
/// pointers four bytes apart and ends at the counter.
#[test]
fn an_exact_range_ends_with_its_last_element() {
    let mut guard = partial_guard();
    (guard.minimum_offset, guard.maximum_offset) = (guard.pointer_base, guard.pointer_base + 59);
    (guard.analysis_state, guard.step) = (2, 4);
    assert!(window_overlaps(&guard, 4, None, guard.pointer_base + 56, 4, false, &[]), "the last element");
    assert!(!window_overlaps(&guard, 4, None, guard.pointer_base + 60, 4, false, &[]), "the slot behind it");
    assert!(window_overlaps(&guard, 8, None, guard.pointer_base + 60, 4, false, &[]), "a wider store reaches it");
    guard.step = 0;
    assert!(window_overlaps(&guard, 4, None, guard.pointer_base + 60, 4, false, &[]), "without a known step");
}

#[test]
fn narrow_window_keeps_four_elements_above_the_minimum() {
    let mut guard = partial_guard();
    for minimum in [guard.pointer_base + 4, guard.pointer_base + 16] {
        guard.minimum_offset = minimum;
        for offset in [0, 4, 8, 12] {
            assert!(window_overlaps(
                &guard,
                4,
                None,
                minimum + offset,
                4,
                true,
                &[]
            ));
        }
        assert!(!window_overlaps(&guard, 4, None, minimum - 4, 4, true, &[]));
        assert!(!window_overlaps(
            &guard,
            4,
            None,
            minimum + 16,
            4,
            true,
            &[]
        ));
    }
    guard.maximum_offset = guard.minimum_offset + 3;
    assert!(window_overlaps(
        &guard,
        4,
        None,
        guard.minimum_offset + 4,
        3,
        true,
        &[]
    ));
    assert!(!window_overlaps(
        &guard,
        4,
        None,
        guard.minimum_offset + 7,
        1,
        true,
        &[]
    ));
}

#[test]
fn provisional_range_before_the_base_keeps_a_nonempty_window() {
    let mut guard = partial_guard();
    guard.minimum_offset = guard.pointer_base - 0x2000;
    guard.maximum_offset = guard.minimum_offset + 0xfff;
    for width in [1, 4, 8] {
        for element in 0..4 {
            assert!(window_overlaps(
                &guard,
                width,
                None,
                guard.minimum_offset + element * width as u64,
                width,
                true,
                &[]
            ));
        }
        assert!(!window_overlaps(
            &guard,
            width,
            None,
            guard.minimum_offset + 4 * width as u64,
            width,
            true,
            &[]
        ));
        assert!(!window_overlaps(
            &guard,
            width,
            None,
            guard.pointer_base,
            width,
            true,
            &[]
        ));
    }
}

/// `h[i & 3]` in two-byte elements at `sp - 8`: a loose bound of 7 ends one byte above the
/// entry stack pointer, at offset 0.
#[test]
fn a_bound_that_passes_the_entry_stack_pointer_keeps_the_slots_below_it() {
    let mut guard = partial_guard();
    guard.minimum_offset = 0xffff_fff8;
    guard.pointer_base = guard.minimum_offset;
    for state in [1, 2] {
        guard.analysis_state = state;
        let bound = Some((guard.minimum_offset, 0));
        assert!(window_overlaps(&guard, 2, bound, guard.minimum_offset, 8, false, &[]));
        assert!(window_overlaps(&guard, 2, bound, guard.minimum_offset + 4, 4, false, &[]));
        assert!(!window_overlaps(&guard, 2, bound, guard.minimum_offset - 8, 8, false, &[]));
    }
}

#[test]
fn locked_or_bounded_ranges_retain_negative_indices() {
    let mut guard = partial_guard();
    guard.minimum_offset = guard.pointer_base - 8;
    guard.maximum_offset = guard.pointer_base + 7;
    guard.analysis_state = 2;
    assert!(window_overlaps(
        &guard,
        4,
        None,
        guard.pointer_base - 8,
        4,
        true,
        &[]
    ));
    assert!(!window_overlaps(
        &guard,
        4,
        None,
        guard.pointer_base - 12,
        4,
        true,
        &[]
    ));
    guard.analysis_state = 1;
    let bound = Some((guard.pointer_base - 8, guard.pointer_base + 7));
    assert!(window_overlaps(
        &guard,
        4,
        bound,
        guard.pointer_base - 8,
        4,
        true,
        &[]
    ));
    assert!(!window_overlaps(
        &guard,
        4,
        bound,
        guard.pointer_base + 8,
        4,
        true,
        &[]
    ));
}

#[test]
fn unbounded_window_reaches_sixteen_elements() {
    let guard = partial_guard();
    for offset in [0, 16, 20, 0x3c] {
        assert!(window_overlaps(
            &guard,
            4,
            None,
            guard.pointer_base + offset,
            4,
            false,
            &[]
        ));
    }
    assert!(!window_overlaps(
        &guard,
        4,
        None,
        guard.pointer_base + 16,
        4,
        true,
        &[]
    ));
    for offset in [0x40, 0xffc] {
        assert!(!window_overlaps(
            &guard,
            4,
            None,
            guard.pointer_base + offset,
            4,
            false,
            &[]
        ));
    }
    assert!(!window_overlaps(
        &guard,
        4,
        None,
        guard.minimum_offset,
        4,
        false,
        &[]
    ));
    let bound = Some((guard.pointer_base, guard.pointer_base + 15));
    assert!(!window_overlaps(
        &guard,
        4,
        bound,
        guard.pointer_base + 16,
        4,
        false,
        &[]
    ));
}

#[test]
fn unbounded_window_ends_below_the_index_slot() {
    let guard = partial_guard();
    let slots = [guard.pointer_base + 0x20, guard.pointer_base - 8];
    assert!(window_overlaps(
        &guard,
        4,
        None,
        guard.pointer_base + 0x1c,
        4,
        false,
        &slots
    ));
    assert!(!window_overlaps(
        &guard,
        4,
        None,
        guard.pointer_base + 0x20,
        4,
        false,
        &slots
    ));
    assert!(!window_overlaps(
        &guard,
        4,
        None,
        guard.pointer_base + 0x40,
        4,
        false,
        &slots
    ));
}

#[test]
fn an_index_slot_inside_four_elements_keeps_the_four() {
    // gcc -O0 `a[2] = k & 7; a[3] = x; a[a[2]] = 7; return a[3];`
    let guard = partial_guard();
    let slots = [guard.pointer_base + 8];
    assert!(window_overlaps(&guard, 4, None, guard.pointer_base + 12, 4, false, &slots));
    assert!(!window_overlaps(&guard, 4, None, guard.pointer_base + 16, 4, false, &slots));
}
