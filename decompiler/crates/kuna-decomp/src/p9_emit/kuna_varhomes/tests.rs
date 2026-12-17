use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace};

use super::*;

/// A location read `reads` times over `writes` stores, first written at `first`.
fn place(kind: Kind, offset: u64, reads: u32, writes: u32, carried: bool, first: u64) -> Place {
    thread_local!(static SPACE: Rc<AddrSpace> =
        Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 8, 1, 2, 0, 0, 0)));
    Place {
        address: SPACE.with(|space| Address::new(Rc::clone(space), offset)),
        kind,
        size: 4,
        reads,
        writes,
        carried,
        first: (0, first),
        foreign: false,
    }
}

/// The offset [`choose`] picks, with register 0x18 the call-preserved one.
fn home(places: Vec<Place>) -> Option<u64> {
    choose(places, |place| place.address.get_offset() == 0x18).map(|place| place.address.get_offset())
}

const RESULT: u64 = 0x0;
const ARGUMENT: u64 = 0x8;
const PRESERVED: u64 = 0x18;
const SLOT: u64 = 0x100;

#[test]
fn the_option_takes_two_values() {
    assert_eq!(OptionVarHomes::NAME, "varhomes");
    assert_eq!(OptionVarHomes.apply("primary").unwrap().0, VarHomes::Primary);
    assert_eq!(OptionVarHomes.apply("all").unwrap().0, VarHomes::All);
    assert!(OptionVarHomes.apply("on").is_err());
    assert_eq!(VarHomes::default(), VarHomes::Primary);
}

#[test]
fn a_slot_reloaded_for_each_use_is_the_home() {
    let places = vec![
        place(Kind::Register, RESULT, 1, 1, false, 0x10),
        place(Kind::Register, ARGUMENT, 8, 8, false, 0x30),
        place(Kind::Frame, SLOT, 7, 1, true, 0x14),
    ];
    assert_eq!(home(places), Some(SLOT));
}

#[test]
fn a_slot_reloaded_with_no_call_between_is_the_home() {
    let places = vec![
        place(Kind::Register, RESULT, 0, 1, false, 0x10),
        place(Kind::Frame, SLOT, 2, 1, false, 0x14),
    ];
    assert_eq!(home(places), Some(SLOT));
}

#[test]
fn the_preserved_register_beats_its_spill() {
    let places = vec![
        place(Kind::Register, RESULT, 1, 1, false, 0x10),
        place(Kind::Register, PRESERVED, 5, 1, false, 0x14),
        place(Kind::Frame, SLOT, 1, 1, true, 0x18),
    ];
    assert_eq!(home(places), Some(PRESERVED));
}

#[test]
fn a_pushed_argument_is_not_a_home() {
    let places = vec![
        place(Kind::Register, RESULT, 0, 1, false, 0x10),
        place(Kind::Frame, SLOT, 0, 1, true, 0x14),
    ];
    assert_eq!(home(places), Some(RESULT));
}

#[test]
fn a_scratch_slot_read_once_per_store_is_not_a_home() {
    let places = vec![
        place(Kind::Register, RESULT, 0, 1, false, 0x10),
        place(Kind::Register, ARGUMENT, 6, 6, false, 0x20),
        place(Kind::Frame, SLOT, 4, 3, false, 0x14),
    ];
    assert_eq!(home(places), Some(ARGUMENT));
}

#[test]
fn the_preserved_register_wins_a_tie() {
    let places = vec![
        place(Kind::Register, RESULT, 1, 1, false, 0x10),
        place(Kind::Register, PRESERVED, 1, 1, false, 0x14),
    ];
    assert_eq!(home(places), Some(PRESERVED));
}

#[test]
fn equal_counts_go_to_the_first_written() {
    let places = vec![
        place(Kind::Register, ARGUMENT, 1, 1, false, 0x20),
        place(Kind::Register, RESULT, 1, 1, false, 0x10),
    ];
    assert_eq!(home(places), Some(RESULT));
}

#[test]
fn the_register_an_argument_was_copied_from_loses_a_tie() {
    let places = |first| {
        let entered = Place { first, ..place(Kind::Register, ARGUMENT, 4, 2, false, 0) };
        vec![entered, place(Kind::Register, RESULT, 4, 2, true, 0x10)]
    };
    assert_eq!(home(places(PASSED_IN)), Some(RESULT));
    assert_eq!(home(places(AT_ENTRY)), Some(ARGUMENT));
}

/// The offset [`choose_copy`] picks, with register 0x18 the call-preserved one.
fn copy_home(places: Vec<Place>) -> Option<u64> {
    choose_copy(places, 4, |place| place.address.get_offset() == 0x18).map(|place| place.address.get_offset())
}

#[test]
fn a_copy_is_not_homed_in_the_variable_it_is_copied_from() {
    let source = || Place { foreign: true, ..place(Kind::Frame, SLOT, 2, 0, true, 0x10) };
    let places = || {
        vec![
            source(),
            place(Kind::Register, RESULT, 2, 1, false, 0x14),
            place(Kind::Frame, SLOT + 0x110, 1, 1, true, 0x20),
        ]
    };
    assert_eq!(home(places()), Some(SLOT));
    assert_eq!(copy_home(places()), Some(SLOT + 0x110));
    assert_eq!(copy_home(vec![source()]), Some(SLOT));
    let half = Place { size: 2, ..place(Kind::Register, RESULT, 4, 1, false, 0x14) };
    assert_eq!(copy_home(vec![source(), half]), Some(SLOT));
}

#[test]
fn a_copy_only_pushed_for_a_call_is_held_by_the_variable_it_is_copied_from() {
    let source = || Place { foreign: true, ..place(Kind::Frame, SLOT, 3, 0, true, 0x10) };
    let pushed = || place(Kind::Frame, SLOT - 0x40, 1, 1, false, 0x20);
    assert_eq!(copy_home(vec![source(), pushed()]), Some(SLOT));
    assert_eq!(copy_home(vec![pushed()]), Some(SLOT - 0x40));
    let global = || Place { foreign: true, ..place(Kind::Origin, 0x4000, 3, 0, true, 0x10) };
    assert_eq!(copy_home(vec![global(), pushed()]), Some(SLOT - 0x40));
}

#[test]
fn a_global_is_the_home_of_nothing_else() {
    let global = || place(Kind::Origin, 0x4000, 9, 1, false, 0x8);
    assert_eq!(home(vec![global(), place(Kind::Register, RESULT, 0, 1, false, 0x10)]), Some(RESULT));
    assert_eq!(home(vec![global(), place(Kind::Frame, SLOT, 0, 1, false, 0x10)]), Some(SLOT));
    assert_eq!(home(vec![global()]), Some(0x4000));
    assert_eq!(home(Vec::new()), None);
}

#[test]
fn a_byte_of_a_register_is_counted_for_the_register() {
    let piece = |offset, size, reads| Place { size, ..place(Kind::Register, offset, reads, 1, false, offset) };
    let found = [piece(RESULT, 4, 1), piece(RESULT + 2, 1, 2), piece(RESULT + 4, 4, 1), piece(ARGUMENT, 1, 1)];
    let places = absorb_pieces(found.into_iter().map(|place| ((1, place.address.get_offset()), place)).collect());
    let kept: Vec<_> = places.iter().map(|place| (place.address.get_offset(), place.size, place.reads)).collect();
    assert_eq!(kept, [(RESULT, 4, 3), (RESULT + 4, 4, 1), (ARGUMENT, 1, 1)]);
}

#[test]
fn a_read_of_the_wide_register_counts_for_the_half_the_move_wrote() {
    let site = (0, 0x1000);
    let write = |offset, size, reads| Write { offset, size, readers: vec![(0, 0x2000); reads], carried: false };
    let mut reads = HomeReads::default();
    reads.writes.insert((site, 1), vec![write(0xb0, 4, 1), write(0xb0, 8, 2), write(0xb8, 4, 7)]);
    let count = |site, size| reads.find(site, 1, 0xb0, size).map(|write| write.readers.len()).sum::<usize>();
    assert_eq!((count(site, 4), count(site, 8), count((0, 0x1004), 4)), (3, 2, 0));
}
