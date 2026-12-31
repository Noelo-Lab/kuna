//! (kuna `signedness`) The sign of the variables of a word, where C is written for the
//! target's own compiler.
//!
//! Type inference lets `&`, `|` and `^` vote for unsigned, though they work on either
//! sign. A target that saturates in software has them in every sum
//! (`x & ~full | limit & full`), so nearly every `int` of a Carmel program came out as
//! `unsigned int`. `signedness` has the right measure, what the operations on a value
//! demand ([`crate::kuna_typeround`]), but uses it on the declarations of locals only,
//! when they print.
//!
//! Here the same measure decides every variable that inference left open or unsigned, a
//! parameter and the result too. It runs before the prototype takes its types and before
//! the casts are set, so both follow it. A variable becomes signed if what is done with
//! it demands that, or if nothing demands a sign and the compiler specification has
//! `<undecided_int signed="true"/>`: C programs mostly write `int` for such a value.
//!
//! Only integers as wide as the target's `int` change, and only where that is narrower
//! than the host's: elsewhere the declarations decide alone.
//! A global keeps its type, because one declaration serves every function that uses it.

use std::rc::Rc;

use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;
use crate::kuna_typeround::is_undecided_integer;

/// Whether a value that nothing decides is signed; `None` where this module does not apply.
pub(crate) fn default(data: &Funcdata) -> Option<bool> {
    let arch = data.get_arch();
    (arch.signedness.is_active() && arch.signedness_floor < 4).then(|| arch.types().is_some_and(|t| t.undecided_int_signed()))
}

pub(crate) fn settle(data: &mut Funcdata) {
    let Some(default) = default(data) else { return };
    let size = data.get_arch().signedness_floor;
    let Some(int) = data.get_arch().types().and_then(|t| t.get_base(size, type_metatype::TYPE_INT).ok()) else { return };
    let highs: Vec<_> = data.high_bank().iter().map(|(high, _)| high).collect();
    let mut signed: Vec<VarnodeId> = Vec::new();
    for high in highs {
        let Some(h) = data.high_bank().get(high) else { continue };
        let members = || (0..h.num_instances()).map(|i| h.get_instance(i));
        let open = members().all(|vn| {
            data.vbank().get(vn).is_some_and(|v| {
                v.get_size() == size && !v.is_constant() && !v.is_annotation() && !v.is_persist() && is_undecided_integer(v.get_type_def_facing())
            })
        });
        if open && crate::kuna_typeround::demanded_sign(data, high).is_some_and(|sign| sign.unwrap_or(default)) {
            signed.extend(members());
        }
    }
    let masks: Vec<_> = signed.iter().flat_map(|&vn| plain_masks(data, vn, size)).collect();
    for vn in signed.into_iter().chain(masks) {
        data.vn_update_type(vn, Rc::clone(&int));
    }
}

/// The constants that a bit operation or a test for equality combines with `vn`, if they
/// are the same number in either sign: `a & 8`, not `a & 8U`.
fn plain_masks(data: &Funcdata, vn: VarnodeId, size: i32) -> Vec<VarnodeId> {
    use OpCode::*;
    let Some(v) = data.vbank().get(vn) else { return Vec::new() };
    v.descend_iter()
        .filter_map(|op| data.obank().get(op))
        .filter(|op| matches!(op.code(), CPUI_INT_AND | CPUI_INT_OR | CPUI_INT_XOR | CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL))
        .filter_map(|op| op.get_in(1))
        .filter(|&mask| {
            data.vbank().get(mask).is_some_and(|m| {
                m.is_constant()
                    && m.get_size() == size
                    && m.get_offset() >> (8 * size - 1) == 0
                    && is_undecided_integer(m.get_type_def_facing())
            })
        })
        .collect()
}
