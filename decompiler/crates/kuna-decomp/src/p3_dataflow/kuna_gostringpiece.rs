//! (kuna `gostringargs`) A Go string argument built from two words stays one
//! value, so each word keeps its field's type and emission prints the string
//! whole: the exact literal of two constants, or the header of two values.

use std::rc::Rc;

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::Datatype;
use crate::funcdata::Funcdata;
use crate::kuna_langfacet::LangFacet;
use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;

fn is_string(data: &Funcdata, ty: &Datatype) -> bool {
    data.get_arch().types().is_some_and(|types| {
        types.kuna_lang_facet(ty.get_name()) == Some(LangFacet::GoStringArgument)
            && LangFacet::GoStringArgument.go_string_fields(ty).is_some()
    })
}

/// The PIECE `op` of two eight-byte words into sixteen bytes.
fn two_words(data: &Funcdata, op: OpId) -> Option<[VarnodeId; 2]> {
    let operation = data.obank().get(op)?;
    if operation.code() != OpCode::CPUI_PIECE || operation.num_input() != 2 {
        return None;
    }
    let size = |vn: VarnodeId| data.vbank().get(vn).map(|v| v.get_size());
    let words = [operation.get_in(0)?, operation.get_in(1)?];
    (size(operation.get_out()?) == Some(16) && words.iter().all(|&vn| size(vn) == Some(8))).then_some(words)
}

/// The validated string layout of a locked call parameter that reads `vn`,
/// directly or through the cast emission puts before the call.
pub fn string_argument(data: &Funcdata, vn: VarnodeId) -> Option<Rc<Datatype>> {
    let facet = data.get_arch().types()?.kuna_lang_facet(crate::kuna_langfacet::GO_STRING_NAME);
    if facet != Some(LangFacet::GoStringArgument) {
        return None;
    }
    data.vbank().get(vn)?.descend_iter().find_map(|reader| {
        let operation = data.obank().get(reader)?;
        if operation.code() == OpCode::CPUI_CAST {
            let cast = operation.get_out()?;
            return data.vbank().get(cast)?.descend_iter().find_map(|call| locked_string(data, call, cast));
        }
        locked_string(data, reader, vn)
    })
}

/// The validated string layout of the locked parameter the call `reader` reads `vn` as.
fn locked_string(data: &Funcdata, reader: OpId, vn: VarnodeId) -> Option<Rc<Datatype>> {
    let operation = data.obank().get(reader)?;
    if !matches!(operation.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
        return None;
    }
    let slot = (1..operation.num_input()).find(|&slot| operation.get_in(slot) == Some(vn))?;
    let fc = data.get_call_specs(data.get_call_specs_index(reader)?);
    let param = fc.proto().get_param(slot - 1)?;
    let ty = param.get_type()?;
    (param.is_type_locked() && is_string(data, ty)).then(|| Rc::clone(ty))
}

/// True when `RulePieceStructure` should leave this PIECE whole: its output has
/// the validated string argument layout and both inputs are eight-byte words.
pub fn declines_piece(data: &Funcdata, op: OpId, ct: &Datatype) -> bool {
    is_string(data, ct) && two_words(data, op).is_some()
}

/// True when `RuleDoubleLoad` should not merge the two loads of a string
/// argument. A word that is also read elsewhere would be loaded twice, and the
/// call would no longer read the value its other readers see. A load through a
/// computed pointer is one of the accesses that type that pointer and the
/// record it walks; one sixteen-byte string load says nothing about either
/// ([`crate::kuna_gostringtypes::blocks_pointee`]), so the words keep their
/// loads as they have with the option off.
pub fn keeps_loads(data: &Funcdata, op: OpId) -> bool {
    let Some(words) = two_words(data, op) else { return false };
    let Some(out) = data.obank().get(op).and_then(|o| o.get_out()) else { return false };
    string_argument(data, out).is_some()
        && words.iter().any(|&vn| {
            data.vbank().get(vn).is_some_and(|v| {
                v.descend_iter().any(|reader| reader != op) || !loads_from_constant(data, vn)
            })
        })
}

/// `vn` is loaded from a constant address, a global whose symbol types it.
fn loads_from_constant(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(load) = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else { return false };
    load.code() == OpCode::CPUI_LOAD && load.get_in(1).and_then(|p| data.vbank().get(p)).is_some_and(|p| p.is_constant())
}

/// True when `addr:size` is justified inside one piece of the joined
/// parameter at `at`, whose type `ty` is the reserved Go string layout: the
/// register is an input although no parameter starts at it.
pub fn string_piece_holds(at: &Address, ty: Option<&Rc<Datatype>>, addr: &Address, size: int4) -> bool {
    let Some(space) = at.get_space() else { return false };
    if space.get_type() != spacetype::IPTR_JOIN
        || !ty.is_some_and(|ty| ty.get_name() == crate::kuna_langfacet::GO_STRING_NAME
            && LangFacet::GoStringArgument.go_string_fields(ty).is_some())
    {
        return false;
    }
    let Ok(join) = space.find_join(at.get_offset()) else { return false };
    (0..join.num_pieces()).map(|k| join.get_piece(k)).any(|piece| {
        piece.space.as_ref().is_some_and(|s| {
            Address::new(Rc::clone(s), piece.offset).justified_contain(piece.size as i32, addr, size, false) == 0
        })
    })
}

/// The register the word `vn` arrived in, when `vn` is one word of the
/// function's own joined string input that heritage split out at the entry. A
/// call reading it reads the function's incoming register, untouched, as it
/// does with the words unjoined.
pub fn own_string_word(data: &Funcdata, vn: VarnodeId) -> Option<(Address, int4)> {
    let node = data.vbank().get(vn)?;
    let split = data.obank().get(node.get_def()?)?;
    if split.code() != OpCode::CPUI_SUBPIECE || node.get_size() != 8 {
        return None;
    }
    let whole = data.vbank().get(split.get_in(0)?)?;
    let offset = data.vbank().get(split.get_in(1)?)?.get_offset();
    if !whole.is_input() || whole.get_size() != 16 || !is_string(data, whole.get_type())
        || whole.get_addr().get_space().is_none_or(|s| s.get_type() != spacetype::IPTR_JOIN)
    {
        return None;
    }
    let join = data.get_arch().manage().find_join(whole.get_addr().get_offset()).ok()?;
    // Pieces run most significant first, so the last one holds byte 0.
    let mut low = 0u64;
    for k in (0..join.num_pieces()).rev() {
        let piece = join.get_piece(k);
        if low == offset && u64::from(piece.size) == 8 {
            return Some((Address::new(Rc::clone(piece.space.as_ref()?), piece.offset), 8));
        }
        low += u64::from(piece.size);
    }
    None
}

/// The field type of `vn` when it is one word of a string: of the function's
/// own joined string input ([`own_string_word`]), or of a sixteen-byte value a
/// declared string parameter reads whole ([`string_argument`]). The data word
/// has the declared `*uint8`, the other the length's integer.
pub fn string_word_field(data: &Funcdata, vn: VarnodeId) -> Option<Rc<Datatype>> {
    let node = data.vbank().get(vn)?;
    let split = data.obank().get(node.get_def()?)?;
    if split.code() != OpCode::CPUI_SUBPIECE || node.get_size() != 8 {
        return None;
    }
    let whole = split.get_in(0)?;
    let string = match own_string_word(data, vn) {
        Some(_) => Rc::clone(data.vbank().get(whole)?.get_type()),
        None => string_argument(data, whole)?,
    };
    let [pointer, length] = LangFacet::GoStringArgument.go_string_fields(&string)?;
    match data.vbank().get(split.get_in(1)?)?.get_offset() {
        0 => Some(pointer),
        8 => Some(length),
        _ => None,
    }
}
