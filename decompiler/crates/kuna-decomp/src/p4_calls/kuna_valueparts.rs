//! (kuna) Which bytes of a value an operation moves, and where to.
//!
//! A register can hold a value beside other bytes, like the guard byte above a Carmel
//! accumulator. Joined into one varnode, a use of the one is no use of the other. So
//! what follows a value to its uses, or back to where it comes from, follows bytes.

use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;
use crate::op::PcodeOp;

/// The bytes `[at, at + size)` of a varnode, counted from its least significant one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Part {
    pub vn: VarnodeId,
    pub at: int4,
    pub size: int4,
}

/// What an operation does with some bytes of an input.
pub(crate) enum Moved {
    /// They are in these bytes of the output, unchanged.
    To(Part),
    /// They are not in the output.
    Gone,
    /// The output is computed with them.
    Computed,
}

/// What `op` does with the bytes `part` of its input `slot`. `next` is its output, of
/// `out_size` bytes. A mask of whole bytes, a shift by whole bytes and an OR with zeros
/// only move bytes: that is how half of a register is replaced.
pub(crate) fn moved(data: &Funcdata, op: &PcodeOp, slot: int4, part: Part, next: VarnodeId, out_size: int4) -> Moved {
    use OpCode::*;
    let input = |slot| op.get_in(slot).and_then(|vn| data.vbank().get(vn));
    let constant = |slot| input(slot).filter(|v| v.is_constant()).map(|v| v.get_offset());
    let end = part.at + part.size;
    // Masks have 64 bits.
    let small = out_size <= 8 && end <= 8;
    let (at, size) = match op.code() {
        CPUI_COPY | CPUI_CAST | CPUI_MULTIEQUAL | CPUI_INDIRECT | CPUI_INT_ZEXT => (part.at, part.size),
        // The first input is the most significant one.
        CPUI_PIECE if slot == 1 => (part.at, part.size),
        CPUI_PIECE => match input(1) {
            Some(low) => (part.at + low.get_size(), part.size),
            None => return Moved::Computed,
        },
        CPUI_SUBPIECE => match constant(1) {
            Some(cut) => (part.at - cut as int4, part.size),
            None => return Moved::Computed,
        },
        // The sign goes to every byte above.
        CPUI_INT_SEXT if input(0).is_some_and(|v| v.get_size() == end) => (part.at, out_size - part.at),
        CPUI_INT_SEXT => (part.at, part.size),
        CPUI_INT_LEFT | CPUI_INT_RIGHT | CPUI_INT_SRIGHT if slot == 0 => match constant(1) {
            Some(bits) if bits % 8 == 0 && bits < 8 * out_size as uintb => {
                let bytes = (bits / 8) as int4;
                match op.code() {
                    CPUI_INT_LEFT => (part.at + bytes, part.size),
                    CPUI_INT_SRIGHT if end == out_size => (part.at - bytes, part.size + bytes),
                    _ => (part.at - bytes, part.size),
                }
            }
            _ => return Moved::Computed,
        },
        CPUI_INT_AND if small => {
            let Some(mask) = constant(1 - slot) else { return Moved::Computed };
            let byte = |n: int4| (mask >> (8 * n)) & 0xff;
            let kept: Vec<int4> = (part.at..end).filter(|n| byte(*n) != 0).collect();
            let (Some(first), Some(last)) = (kept.first(), kept.last()) else { return Moved::Gone };
            if (*first..=*last).any(|n| byte(n) != 0xff) {
                return Moved::Computed;
            }
            (*first, last - first + 1)
        }
        CPUI_INT_OR if small => {
            let bytes = (uintb::MAX >> (64 - 8 * part.size)) << (8 * part.at);
            if input(1 - slot).is_none_or(|other| other.get_nz_mask() & bytes != 0) {
                return Moved::Computed;
            }
            (part.at, part.size)
        }
        _ => return Moved::Computed,
    };
    let (from, to) = (at.max(0), (at + size).min(out_size));
    if from < to { Moved::To(Part { vn: next, at: from, size: to - from }) } else { Moved::Gone }
}

/// The parts of the inputs of `op` that the bytes `part` of its output are, or `None`
/// if `op` does more than copy, join, cut or extend.
pub(crate) fn origins(data: &Funcdata, op: &PcodeOp, part: Part) -> Option<Vec<Part>> {
    use OpCode::*;
    let size_of = |slot| op.get_in(slot).and_then(|vn| data.vbank().get(vn)).map(|v| v.get_size());
    // The bytes `[at, at + size)` as far as the input `slot` has them.
    let cut = |slot: int4, at: int4, size: int4| {
        let (from, to) = (at.max(0), (at + size).min(size_of(slot)?));
        (from < to).then_some(Part { vn: op.get_in(slot)?, at: from, size: to - from })
    };
    Some(match op.code() {
        CPUI_COPY | CPUI_CAST | CPUI_INDIRECT | CPUI_INT_ZEXT => cut(0, part.at, part.size).into_iter().collect(),
        CPUI_MULTIEQUAL => (0..op.num_input()).filter_map(|slot| cut(slot, part.at, part.size)).collect(),
        // Bytes above the input are its sign.
        CPUI_INT_SEXT => {
            let from = part.at.min(size_of(0)? - 1);
            cut(0, from, part.at + part.size - from).into_iter().collect()
        }
        CPUI_SUBPIECE => {
            let below = data.vbank().get(op.get_in(1)?)?.get_offset() as int4;
            cut(0, part.at + below, part.size).into_iter().collect()
        }
        CPUI_PIECE => {
            let low = size_of(1)?;
            cut(1, part.at, part.size).into_iter().chain(cut(0, part.at - low, part.size)).collect()
        }
        _ => return None,
    })
}
