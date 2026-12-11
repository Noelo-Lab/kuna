//! (kuna `gostringargs`) The types a Go string argument's layout gives and withholds.

use std::rc::Rc;

use kuna_num::opcodes::OpCode;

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
/// the most significant input, the data pointer for the least. The zero
/// extension of one word is the PIECE of a zero length over it, an empty
/// string, so its input is the data pointer. A word read by nothing else
/// would otherwise keep only an unknown type (or the extension's unsigned
/// integer), and a word read elsewhere too would take whatever that other
/// reader suggests.
pub fn piece_word_type(data: &Funcdata, op: OpId, slot: i32) -> Option<Rc<Datatype>> {
    let operation = data.obank().get(op)?;
    let words = match operation.code() {
        OpCode::CPUI_PIECE => 2,
        OpCode::CPUI_INT_ZEXT => 1,
        _ => return None,
    };
    if !(0..words).contains(&slot) {
        return None;
    }
    let out = operation.get_out()?;
    let word = data.vbank().get(operation.get_in(slot)?)?;
    if word.get_size() != 8 || data.vbank().get(out)?.get_size() != 16 {
        return None;
    }
    let string = crate::p3_dataflow::kuna_gostringpiece::string_argument(data, out)?;
    let [pointer, length] = LangFacet::GoStringArgument.go_string_fields(&string)?;
    Some(if words == 2 && slot == 0 { length } else { pointer })
}

/// The field type the string argument's PIECE (or zero extension) `piece`
/// reads `word` as: the type a declared parameter gives the word, as a locked
/// parameter gives its own argument.
pub fn string_word_type(data: &Funcdata, piece: OpId, word: VarnodeId) -> Option<Rc<Datatype>> {
    let slot = data.obank().get(piece)?.get_slot(word);
    piece_word_type(data, piece, slot)
}

/// The field type of `word` where `op` moves it whole between a string and
/// its two words: a string argument's PIECE or zero extension reads it as
/// that field ([`string_word_type`]), and a SUBPIECE of a string makes it one
/// ([`crate::p3_dataflow::kuna_gostringpiece::string_word_field`]). None of
/// them is arithmetic on the word, as a call passing the two words separately
/// is not.
pub fn moved_word_type(data: &Funcdata, op: OpId, word: VarnodeId) -> Option<Rc<Datatype>> {
    let operation = data.obank().get(op)?;
    match operation.code() {
        OpCode::CPUI_PIECE | OpCode::CPUI_INT_ZEXT => string_word_type(data, op, word),
        OpCode::CPUI_SUBPIECE if operation.get_out() == Some(word) => {
            crate::p3_dataflow::kuna_gostringpiece::string_word_field(data, word)
        }
        _ => None,
    }
}
