use super::*;

#[test]
fn a_stub_maps_to_its_definition_and_nothing_else_does() {
    let table = [(0x10380, 0x10344), (0x10390, 0x10354)];
    assert_eq!(target_of(&table, 0x10380), Some(0x10344));
    assert_eq!(target_of(&table, 0x10390), Some(0x10354));
    assert_eq!(target_of(&table, 0x10344), None);
    assert_eq!(target_of(&[], 0x10380), None);
}

/// A Thumb entry is bound to the ARM stub behind it, or to that stub's definition.
#[test]
fn only_an_entry_in_front_of_its_stub_is_a_thumb_entry() {
    let table = [(0x1ac, 0x1b0), (0x1bc, 0x1e4), (0x1c0, 0x1e4)];
    let entries: Vec<u64> = (0x1a8..0x1e8).step_by(4).filter(|&at| is_thumb_entry(&table, at)).collect();
    assert_eq!(entries, [0x1ac, 0x1bc]);
}
