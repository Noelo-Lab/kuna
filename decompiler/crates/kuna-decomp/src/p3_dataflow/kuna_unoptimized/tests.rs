use super::*;

fn ev(spilled: u32, stored: u32, live: u32, frame_pointer: u32, callee_saved: u32) -> Evidence {
    Evidence { spilled, stored, live, frame_pointer, callee_saved, ..Default::default() }
}

fn setup(spilled: u32, stored: u32, live: u32, frame_pointer: u32, callee_saved: u32) -> Evidence {
    Evidence { frame_setup: true, ..ev(spilled, stored, live, frame_pointer, callee_saved) }
}

#[test]
fn a_parameter_in_its_register_means_optimized() {
    assert!(!ev(3, 0, 1, 9, 0).unoptimized());
    assert!(!ev(0, 0, 1, 0, 0).unoptimized());
}

#[test]
fn parameters_in_the_frame_mean_unoptimized() {
    assert!(ev(2, 0, 0, 11, 0).unoptimized());
    assert!(ev(1, 1, 0, 0, 0).unoptimized());
    assert!(ev(1, 0, 0, 0, 1).unoptimized());
}

#[test]
fn two_reused_callee_saved_registers_mean_optimized() {
    assert!(!ev(2, 0, 0, 0, 2).unoptimized());
}

#[test]
fn without_parameters_a_frame_pointer_decides() {
    assert!(ev(0, 0, 0, 4, 0).unoptimized());
    assert!(!ev(0, 0, 0, 4, 1).unoptimized());
    assert!(!ev(0, 0, 0, 0, 0).unoptimized());
    assert!(!ev(0, 1, 0, 4, 0).unoptimized());
}

#[test]
fn a_frame_pointer_setup_without_a_reused_register_means_unoptimized() {
    assert!(setup(0, 0, 0, 0, 0).unoptimized());
    assert!(setup(0, 1, 0, 0, 0).unoptimized());
    assert!(setup(0, 2, 0, 6, 0).unoptimized());
}

#[test]
fn a_frame_pointer_setup_grants_nothing_against_other_evidence() {
    assert!(!setup(0, 0, 1, 3, 0).unoptimized());
    assert!(!setup(0, 0, 0, 3, 1).unoptimized());
    assert!(!setup(0, 1, 0, 3, 2).unoptimized());
    assert!(!setup(2, 0, 0, 5, 2).unoptimized());
    assert!(setup(2, 0, 0, 5, 1).unoptimized());
}

#[test]
fn a_kept_frame_record_needs_a_homed_value() {
    let record = |stored: u32, homed: u32, frame_pointer: u32| Evidence {
        homed,
        record_kept: true,
        ..setup(0, stored, 0, frame_pointer, 0)
    };
    assert!(!record(0, 0, 0).unoptimized());
    assert!(!record(0, 0, 4).unoptimized());
    assert!(!record(1, 0, 0).unoptimized());
    assert!(record(0, 2, 0).unoptimized());
    assert!(!Evidence { record_kept: true, homed: 0, ..ev(0, 0, 0, 4, 0) }.unoptimized());
    assert!(Evidence { record_kept: true, homed: 1, ..ev(0, 0, 0, 4, 0) }.unoptimized());
    assert!(!Evidence { callee_saved: 1, ..record(0, 2, 0) }.unoptimized());
    assert!(!Evidence { live: 1, ..record(1, 2, 0) }.unoptimized());
    assert!(Evidence { record_kept: true, ..setup(2, 0, 0, 0, 1) }.unoptimized());
}

#[test]
fn a_frameless_function_needs_a_homed_value() {
    let frameless = |stored: u32, homed: u32| Evidence { homed, frameless: true, ..ev(0, stored, 0, 0, 0) };
    assert!(!frameless(0, 0).unoptimized());
    assert!(!frameless(1, 0).unoptimized());
    assert!(frameless(1, 1).unoptimized());
    assert!(frameless(0, 2).unoptimized());
    assert!(!Evidence { callee_saved: 1, ..frameless(1, 1) }.unoptimized());
    assert!(!Evidence { live: 1, ..frameless(1, 1) }.unoptimized());
    // Without `framelesshome` the home is not read.
    assert!(!Evidence { homed: 1, ..ev(0, 1, 0, 0, 0) }.unoptimized());
}

/// [`homed`] over blocks numbered from 0, with `edges` as (from, to).
fn homed_in(events: &[(usize, Event)], edges: &[(usize, usize)]) -> u32 {
    use crate::context::BlockId;
    let id = |n: usize| BlockId::from(slotmap::KeyData::from_ffi((n as u64 + 1) | (1 << 32)));
    let list = events.iter().enumerate().map(|(i, &(b, e))| (id(b), i as u32, e)).collect();
    let preds = |b: BlockId| edges.iter().filter(|&&(_, to)| id(to) == b).map(|&(from, _)| id(from)).collect::<Vec<_>>();
    homed(list, &preds)
}

#[test]
fn a_reload_in_the_stores_block_is_homed_until_a_clobber() {
    use Event::{Clobber, Load, Store};
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (0, Load(-8, 8))], &[]), 1);
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (0, Clobber), (0, Load(-8, 8))], &[]), 0);
    assert_eq!(homed_in(&[(0, Load(-8, 8)), (0, Store(-8, 8))], &[]), 0);
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (0, Load(-16, 8))], &[]), 0);
}

#[test]
fn a_reload_of_another_width_is_not_homed() {
    use Event::{Load, Store};
    assert_eq!(homed_in(&[(0, Store(-16, 8)), (0, Store(-8, 8)), (0, Load(-16, 16))], &[]), 0);
    assert_eq!(homed_in(&[(0, Store(-4, 4)), (0, Load(-4, 4))], &[]), 1);
}

#[test]
fn a_slot_is_followed_through_blocks_without_frame_accesses() {
    use Event::{Load, Store};
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (3, Load(-8, 8))], &[(0, 1), (1, 2), (2, 3)]), 1);
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (2, Load(-8, 8))], &[]), 0);
}

#[test]
fn a_slot_must_be_held_on_every_path_into_the_reload() {
    use Event::{Clobber, Load, Store};
    let diamond = [(0, 1), (0, 2), (1, 2)];
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (1, Clobber), (2, Load(-8, 8))], &diamond), 0);
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (1, Store(-16, 8)), (2, Load(-8, 8))], &diamond), 1);
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (1, Store(-16, 8)), (2, Load(-16, 8))], &diamond), 0);
}

#[test]
fn a_loop_keeps_a_slot_its_entry_and_its_latch_both_hold() {
    use Event::{Clobber, Load, Store};
    let looped = [(0, 1), (1, 2), (2, 1), (1, 3)];
    assert_eq!(homed_in(&[(0, Store(-4, 4)), (1, Load(-4, 4)), (2, Clobber), (2, Store(-4, 4))], &looped), 1);
    assert_eq!(homed_in(&[(0, Store(-4, 4)), (1, Load(-4, 4)), (2, Clobber)], &looped), 0);
}

#[test]
fn a_clobber_any_number_of_blocks_before_the_reload_is_seen() {
    use Event::{Clobber, Load, Store};
    for chain in [3, 20, 60] {
        let last = chain + 2;
        let mut edges = vec![(0, last), (0, 1)];
        edges.extend((1..=chain + 1).map(|b| (b, b + 1)));
        assert_eq!(homed_in(&[(0, Store(-8, 8)), (1, Clobber), (last, Load(-8, 8))], &edges), 0, "{chain}");
        assert_eq!(homed_in(&[(0, Store(-8, 8)), (last, Load(-8, 8))], &edges), 1, "{chain}");
    }
}

#[test]
fn a_write_to_any_byte_of_a_slot_ends_what_it_held() {
    use Event::{Kill, Load, Store};
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (0, Store(-6, 1)), (0, Load(-8, 8))], &[]), 0);
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (0, Kill(-8, 8)), (0, Load(-8, 8))], &[]), 0);
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (0, Store(-16, 8)), (0, Load(-8, 8))], &[]), 1);
    let chain = [(0, 1), (1, 2)];
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (1, Store(-4, 4)), (2, Load(-8, 8))], &chain), 0);
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (1, Kill(-8, 8)), (2, Load(-8, 8))], &chain), 0);
    assert_eq!(homed_in(&[(0, Store(-8, 8)), (1, Store(-8, 8)), (2, Load(-8, 8))], &chain), 1);
    assert_eq!(homed_in(&[(1, Load(-8, 8)), (1, Store(-8, 8))], &[(0, 1), (1, 1)]), 0);
}

#[test]
fn slots_past_the_first_word_are_followed_too() {
    use Event::{Clobber, Load, Store};
    let mut events: Vec<(usize, Event)> = (0..150).map(|n| (0, Store(-8 * (n + 1), 8))).collect();
    events.extend((0..150).map(|n| (1, Load(-8 * (n + 1), 8))));
    assert_eq!(homed_in(&events, &[(0, 1)]), 150);
    events.insert(150, (0, Clobber));
    events.insert(151, (0, Store(-1200, 8)));
    assert_eq!(homed_in(&events, &[(0, 1)]), 1);
}

#[test]
fn sign_extension_follows_the_constant_width() {
    assert_eq!(sext(0xfffffff8, 4), -8);
    assert_eq!(sext(0x8, 4), 8);
    assert_eq!(sext(0xffff_ffff_ffff_ffe8, 8), -24);
    assert_eq!(sext(0xfc, 1), -4);
}
