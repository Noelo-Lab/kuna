use super::*;
use crate::varmap::TYPELOCK;

fn hint(start: intb, size: int4, range_type: RangeType, highind: int4) -> RangeHint {
    let ty = Rc::new(Datatype::new_with_align(size, size, type_metatype::TYPE_UINT));
    RangeHint::new(start as uintb, size, start, ty, 0, range_type, highind)
}

#[test]
fn an_open_range_ends_behind_its_last_known_element() {
    assert_eq!(end_of(&hint(-260, 4, RangeType::Open, 63)), -4);
    assert_eq!(end_of(&hint(-260, 4, RangeType::Open, -1)), -256);
    assert_eq!(end_of(&hint(-260, 4, RangeType::Fixed, 63)), -256);
}

/// `char s[260]` at -264: a byte, 0x100 bytes of fill and three bytes of tail.
#[test]
fn only_pieces_of_the_initializer_are_parts_of_the_buffer() {
    let fill = Written { op: OpId::default(), lo: -263, hi: -7 };
    let part = |h: &RangeHint| is_part(h, -264, fill, -4);
    assert!(part(&hint(-264, 1, RangeType::Fixed, -1)));
    assert!(part(&hint(-263, 4, RangeType::Open, 63)));
    assert!(part(&hint(-7, 2, RangeType::Fixed, -1)));
    assert!(part(&hint(-5, 1, RangeType::Fixed, -1)));
    // A byte or a word read in place inside the filled bytes is a second
    // array's, which unoptimized code keeps; the fill's own range is not.
    assert!(!part(&hint(-255, 1, RangeType::Fixed, -1)));
    assert!(!part(&hint(-255, 4, RangeType::Fixed, -1)));
    assert!(!part(&hint(-263, 1, RangeType::Fixed, -1)));
    assert!(part(&hint(-263, 256, RangeType::Fixed, -1)));
    // Ranges that start before the buffer or leave it.
    assert!(!part(&hint(-268, 8, RangeType::Fixed, -1)));
    assert!(!part(&hint(-8, 8, RangeType::Fixed, -1)));
    assert!(!part(&hint(-263, 4, RangeType::Open, 64)));
    let mut locked = hint(-264, 1, RangeType::Fixed, -1);
    locked.flags |= TYPELOCK;
    assert!(!part(&locked));
}

#[test]
fn text_is_printable_bytes_and_the_zeros_behind_them() {
    assert!(is_text(b"NOTEPAD.EXE\0"));
    assert!(is_text(b"sky\tand\r\nsea"));
    assert!(is_text(b"C\0\0\0"));
    for bytes in [&b"\0\0\0\0"[..], b"\x05\0\0\0", b"ab\0cd", b"\0abc", b"\xff\xff\xff\xff", b""] {
        assert!(!is_text(bytes), "{bytes:x?}");
    }
}
