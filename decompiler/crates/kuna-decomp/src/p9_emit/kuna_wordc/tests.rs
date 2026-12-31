use std::rc::Rc;

use super::{members, Member};
use crate::dtype::{type_metatype, Datatype, DatatypeKind, TypeBitField, TypeField};

/// A structure of `words` with one-word fields and `(start bit, width)` fields.
fn record(words: i32, fields: &[i32], bits: &[(i32, i32)]) -> Datatype {
    let int = Rc::new(Datatype::new(2, type_metatype::TYPE_INT));
    let mut ct = Datatype::new(words * 2, type_metatype::TYPE_STRUCT);
    ct.kind = DatatypeKind::Struct {
        field: fields.iter().map(|&w| TypeField::new(w * 2, w * 2, format!("f{w}"), Rc::clone(&int))).collect(),
        bitfield: bits.iter().map(|&(start, width)| {
            let mut b = TypeBitField::new(start, width, false, format!("b{start}"), Rc::clone(&int));
            (b.byte_offset, b.byte_size, b.least_sig_bit) = (start / 16 * 2, 2, start % 16);
            b
        }).collect(),
    };
    ct
}

fn layout(words: i32, fields: &[i32], bits: &[(i32, i32)]) -> Option<String> {
    let ct = record(words, fields, bits);
    let parts: Vec<_> = members(&ct, 2)?.into_iter().map(|m| match m {
        Member::Field(f) => f.name.clone(),
        Member::Bits(b) => format!("{}:{}", b.name, b.num_bits),
        Member::Padding { offset, size } => format!("pad@{offset}+{size}"),
        Member::Gap { start, bits, implied } => format!("{}{start}:{bits}", if implied { "implied" } else { "gap" }),
    }).collect();
    Some(parts.join(" "))
}

#[test]
fn every_bit_of_a_record_has_a_member() {
    for (words, fields, bits, expected) in [
        (2, &[0, 1][..], &[][..], "f0 f1"),
        (4, &[1], &[], "pad@0+2 f1 pad@4+4"),
        // The next bit field would pack without the gap; a field would not.
        (2, &[], &[(0, 3), (16, 5)], "b0:3 gap3:13 b16:5 implied21:11"),
        (2, &[1], &[(0, 3)], "b0:3 implied3:13 f1"),
        (2, &[1], &[(4, 3)], "gap0:4 b4:3 implied7:9 f1"),
        (4, &[], &[(0, 3), (50, 2)], "b0:3 implied3:13 pad@2+4 gap48:2 b50:2 implied52:12"),
    ] {
        assert_eq!(layout(words, fields, bits).as_deref(), Some(expected));
    }
}

#[test]
fn what_c_cannot_place_has_no_members() {
    assert_eq!(layout(1, &[0], &[(3, 2)]), None, "shared word");
    assert_eq!(layout(1, &[], &[(12, 8)]), None, "across words");
    assert_eq!(layout(1, &[1], &[]), None, "past the end");
}
