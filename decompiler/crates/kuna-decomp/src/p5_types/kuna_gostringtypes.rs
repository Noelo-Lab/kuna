//! (kuna `gostringargs`) The types a Go string argument's layout gives and withholds.

use std::rc::Rc;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{Datatype, TypeFactory};
use crate::funcdata::Funcdata;
use crate::kuna_langfacet::LangFacet;

/// True when `value` is the validated `__kuna_go_string` layout. A load or
/// store of a whole string says nothing about the record the pointer walks:
/// strings are fields of larger records and interface data words, and naming
/// the pointer `*string` would recast every other access through it.
pub fn blocks_pointee(types: &dyn TypeFactory, value: &Datatype) -> bool {
    value.get_size() == 16
        && types.kuna_lang_facet(value.get_name()) == Some(LangFacet::GoStringArgument)
        && LangFacet::GoStringArgument.go_string_fields(value).is_some()
}

/// The field type a word of a string argument's PIECE takes: the length for
/// the most significant input, the data pointer for the least. A word read by
/// nothing else would otherwise keep only an unknown type, and a word read
/// elsewhere too would take whatever that other reader suggests.
pub fn piece_word_type(data: &Funcdata, op: OpId, slot: i32) -> Option<Rc<Datatype>> {
    let operation = data.obank().get(op)?;
    if operation.code() != kuna_num::opcodes::OpCode::CPUI_PIECE || !(0..2).contains(&slot) {
        return None;
    }
    let out = operation.get_out()?;
    let word = data.vbank().get(operation.get_in(slot)?)?;
    if word.get_size() != 8 || data.vbank().get(out)?.get_size() != 16 {
        return None;
    }
    let string = crate::p3_dataflow::kuna_gostringpiece::string_argument(data, out)?;
    let [pointer, length] = LangFacet::GoStringArgument.go_string_fields(&string)?;
    Some(if slot == 0 { length } else { pointer })
}

/// The field type the string argument's PIECE `piece` reads `word` as: the
/// type a declared parameter gives the word, as a locked parameter gives its
/// own argument.
pub fn string_word_type(data: &Funcdata, piece: OpId, word: VarnodeId) -> Option<Rc<Datatype>> {
    let slot = data.obank().get(piece)?.get_slot(word);
    piece_word_type(data, piece, slot)
}
