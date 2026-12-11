//! Group each verified Go string input's two ABI words into one joined parameter (`gostringargs`).

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::dtype::{Datatype, TypeField};
use kuna_decomp::fspec::{parameter_pieces_flags, ParameterPieces, PrototypePieces};
use kuna_decomp::kuna_langfacet::{LangFacet, GO_STRING_NAME as NAME};
use kuna_num::pcoderaw::VarnodeData;

/// `strings` holds each string formal's first physical slot and source name;
/// `assigned` is the verified physical assignment (output first). The result
/// is refused unless the model reproduces every other slot exactly.
pub(super) fn group(
    arch: &Architecture,
    pieces: &PrototypePieces,
    strings: &[(usize, String)],
    assigned: &[ParameterPieces],
) -> Option<PrototypePieces> {
    if !pieces.input_storage.is_empty() || pieces.output_storage.is_some()
        || pieces.first_var_arg_slot != -1 || assigned.len() != pieces.intypes.len() + 1
    {
        return None;
    }
    let (first, _) = strings.first()?;
    let string = string_type(arch, pieces.intypes.get(*first)?, pieces.intypes.get(first + 1)?)?;
    let mut grouped = PrototypePieces {
        intypes: Vec::new(),
        innames: Vec::new(),
        input_storage: Vec::new(),
        ..pieces.clone()
    };
    // Each grouped slot keeps the physical storage it must match after reassignment.
    let mut expected: Vec<Vec<&ParameterPieces>> = Vec::new();
    let mut pending = strings.iter().peekable();
    let mut slot = 0;
    while slot < pieces.intypes.len() {
        if let Some((_, name)) = pending.next_if(|(start, _)| *start == slot) {
            let words = [assigned.get(slot + 1)?, assigned.get(slot + 2)?];
            let mut storage = words.iter().map(|word| {
                Some(VarnodeData { space: Some(Rc::clone(word.addr.get_space()?)), offset: word.addr.get_offset(), size: 8 })
            }).collect::<Option<Vec<_>>>()?;
            let mut piece = ParameterPieces {
                addr: Address::new_invalid(),
                type_: Some(Rc::clone(&string)),
                flags: parameter_pieces_flags::TYPELOCK | parameter_pieces_flags::NAMELOCK,
            };
            piece.assign_address_from_pieces(&mut storage, false, arch.manage()).ok()?;
            grouped.input_storage.push((i32::try_from(grouped.intypes.len()).ok()?, piece));
            grouped.intypes.push(Rc::clone(&string));
            grouped.innames.push(name.clone());
            expected.push(words.to_vec());
            slot += 2;
        } else {
            grouped.intypes.push(Rc::clone(pieces.intypes.get(slot)?));
            grouped.innames.push(pieces.innames.get(slot)?.clone());
            expected.push(vec![assigned.get(slot + 1)?]);
            slot += 1;
        }
    }
    if pending.next().is_some() {
        return None;
    }
    let mut regrouped = Vec::new();
    arch.default_fp()?
        .assign_parameter_storage(&grouped, &mut regrouped, false, arch.types(), arch.manage())
        .ok()?;
    if regrouped.len() != expected.len() + 1 || !same_storage(&regrouped[0], &assigned[0]) {
        return None;
    }
    for (actual, words) in regrouped.iter().skip(1).zip(&expected) {
        let matches = match words.as_slice() {
            [word] => same_storage(actual, word),
            [data, len] => joined(arch, actual, data, len, &string),
            _ => false,
        };
        if !matches {
            return None;
        }
    }
    Some(grouped)
}

fn same_storage(actual: &ParameterPieces, expected: &ParameterPieces) -> bool {
    actual.addr == expected.addr
        && actual.type_.as_ref().map(|ty| ty.get_size()) == expected.type_.as_ref().map(|ty| ty.get_size())
}

/// The data word in the low eight bytes and the length in the high eight.
fn joined(arch: &Architecture, actual: &ParameterPieces, data: &ParameterPieces, len: &ParameterPieces, string: &Rc<Datatype>) -> bool {
    if !actual.type_.as_ref().is_some_and(|ty| Rc::ptr_eq(ty, string))
        || !actual.addr.get_space().is_some_and(|space| space.get_type() == spacetype::IPTR_JOIN)
    {
        return false;
    }
    let Ok(join) = arch.manage().find_join(actual.addr.get_offset()) else { return false };
    join.num_pieces() == 2 && join.get_unified().size == 16
        && [len, data].iter().enumerate().all(|(index, word)| {
            let piece = join.get_piece(index as i32);
            piece.size == 8 && piece.offset == word.addr.get_offset()
                && piece.space.as_ref().zip(word.addr.get_space())
                    .is_some_and(|(space, expected)| space.get_index() == expected.get_index()
                        && space.get_type() == spacetype::IPTR_PROCESSOR)
        })
}

/// Intern the reserved layout once, or reuse an identical validated one.
fn string_type(arch: &Architecture, data: &Rc<Datatype>, len: &Rc<Datatype>) -> Option<Rc<Datatype>> {
    let types = arch.types();
    let facet = LangFacet::GoStringArgument;
    match types.find_by_name(NAME).ok()? {
        Some(existing) => {
            (types.kuna_lang_facet(NAME).as_ref() == Some(&facet) && facet.go_string_fields(&existing).is_some())
                .then_some(existing)
        }
        None => {
            if types.kuna_lang_facet(NAME).is_some() {
                return None;
            }
            let fields = vec![TypeField::new(0, 0, "str", Rc::clone(data)), TypeField::new(1, 8, "len", Rc::clone(len))];
            let shell = types.get_type_struct(NAME).ok()?;
            let result = types.set_fields_struct_raw(&shell, fields, Vec::new(), 16, 8, 0).ok()?;
            facet.go_string_fields(&result)?;
            types.kuna_register_lang_facet(NAME, facet).ok()?;
            Some(result)
        }
    }
}
