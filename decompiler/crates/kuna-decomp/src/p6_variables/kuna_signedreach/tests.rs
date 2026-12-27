use super::*;

fn interval(fixed: intb, lo: intb, hi: intb) -> Interval {
    Interval::new(fixed, lo, hi).expect("small interval")
}

#[test]
fn a_negative_factor_swaps_the_ends_of_the_variable_part() {
    assert_eq!(interval(2, 0, 1).times(-8), Some(interval(-16, -8, 0)));
    assert_eq!(interval(0, -2, 3).times(4), Some(interval(0, -8, 12)));
}

#[test]
fn a_constant_term_does_not_hide_an_index_below_it() {
    let sum = interval(0, -8, 0)
        .plus(interval(8, 0, 0))
        .expect("small sum");
    assert_eq!(sum, interval(8, -8, 0));
    assert!(sum.fits_unsigned(1));
}

#[test]
fn a_sum_past_the_limit_has_no_interval() {
    assert_eq!(interval(0, 0, MAX_INDEX).plus(interval(0, 0, 1)), None);
    assert_eq!(interval(0, -1, 1).times(intb::MAX), None);
}

#[test]
fn an_extension_keeps_only_values_its_input_width_holds() {
    assert!(interval(0, 0, 255).fits_unsigned(1));
    assert!(!interval(1, 0, 255).fits_unsigned(1));
    assert!(!interval(0, -1, 0).fits_unsigned(8));
    assert!(interval(0, -128, 127).fits_signed(1));
    assert!(!interval(1, 0, 127).fits_signed(1));
    assert!(interval(0, -MAX_INDEX, MAX_INDEX).fits_signed(8));
}

#[test]
fn a_rounding_mask_is_no_index() {
    assert!(rounds_down(-16));
    assert!(rounds_down(0x1f0));
    assert!(!rounds_down(3));
    assert!(!rounds_down(8));
}

#[test]
fn the_last_item_covers_the_end_of_the_reach() {
    let reach = Reach {
        lo: -0x20,
        end: -0x10,
        width: 8,
    };
    assert_eq!(reach.last_item(8), 1);
    assert_eq!(reach.last_item(1), 15);
    assert_eq!(reach.last_item(12), 1);
}
