//! (kuna `gostringargs`) A Go string argument built from two words stays one
//! value, so each word keeps its field's type and emission prints the string
//! whole: the exact literal of two constants, or the header of two values.

use std::rc::Rc;

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::Datatype;
use crate::funcdata::Funcdata;
use crate::kuna_langfacet::LangFacet;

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

/// The validated string layout of a locked call parameter that reads `vn`.
pub fn string_argument(data: &Funcdata, vn: VarnodeId) -> Option<Rc<Datatype>> {
    let facet = data.get_arch().types()?.kuna_lang_facet(crate::kuna_langfacet::GO_STRING_NAME);
    if facet != Some(LangFacet::GoStringArgument) {
        return None;
    }
    data.vbank().get(vn)?.descend_iter().find_map(|reader| {
        let operation = data.obank().get(reader)?;
        if !matches!(operation.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
            return None;
        }
        let slot = (1..operation.num_input()).find(|&slot| operation.get_in(slot) == Some(vn))?;
        let fc = data.get_call_specs(data.get_call_specs_index(reader)?);
        let param = fc.proto().get_param(slot - 1)?;
        let ty = param.get_type()?;
        (param.is_type_locked() && is_string(data, ty)).then(|| Rc::clone(ty))
    })
}

/// True when `RulePieceStructure` should leave this PIECE whole: its output has
/// the validated string argument layout and both inputs are eight-byte words.
pub fn declines_piece(data: &Funcdata, op: OpId, ct: &Datatype) -> bool {
    is_string(data, ct) && two_words(data, op).is_some()
}

/// True when `RuleDoubleLoad` should not merge the two loads of a string
/// argument: a word that is also read elsewhere would be loaded twice, and the
/// call would no longer read the value its other readers see.
pub fn keeps_loads(data: &Funcdata, op: OpId) -> bool {
    let Some(words) = two_words(data, op) else { return false };
    let Some(out) = data.obank().get(op).and_then(|o| o.get_out()) else { return false };
    string_argument(data, out).is_some()
        && words.iter().any(|&vn| data.vbank().get(vn).is_some_and(|v| v.descend_iter().any(|reader| reader != op)))
}
