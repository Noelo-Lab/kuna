//! Unit tests for giving up the place of an unset slot nothing follows.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};

use super::release_unfollowed;
use crate::fspec::ParamActive;

/// Four register trials: the first and the third unset, the others as `active` says.
fn trials(active: [bool; 2]) -> ParamActive {
    let space = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 8, 1, 3, 0, 0, 0));
    let mut out = ParamActive::new(true);
    for i in 0..4 {
        out.register_trial(&Address::new(Rc::clone(&space), 8 * i as u64), 8);
        let t = out.get_trial_mut(i);
        match i {
            0 | 2 => t.set_unset(),
            _ if active[i as usize / 2] => t.mark_active(),
            _ => t.mark_inactive(),
        }
    }
    out
}

fn kept(mut active: ParamActive) -> Vec<bool> {
    release_unfollowed(&mut active, 0, 4);
    (0..4).step_by(2).map(|i| active.get_trial(i).is_unset() && !active.get_trial(i).is_definitely_not_used()).collect()
}

#[test]
fn an_unset_slot_keeps_its_place_only_in_front_of_a_filled_one() {
    assert_eq!(kept(trials([true, true])), [true, true]);
    assert_eq!(kept(trials([true, false])), [true, false]);
    assert_eq!(kept(trials([false, true])), [true, true]);
}

/// A call that fills no slot is left as if the callee had said nothing: `objcopy` has
/// cold parts that jump to one another with their registers untouched.
#[test]
fn a_call_that_fills_no_slot_keeps_no_place() {
    assert_eq!(kept(trials([false, false])), [false, false]);
}
