//! (kuna `arrayextent`) An array begins where its initializer does, not where an index
//! into the middle of a wide store of it points.
//!
//! ```text
//!   int t[4] = {5, 6, 7, 8};             ; mov  qword [rsp-0x10], 0x600000005
//!   for (i = 0; i < 3; i++)              ; mov  qword [rsp-8], 0x800000007
//!       t[1 + i] = in + i;               ; mov  dword [rsp+rax*4-0xc], edx
//! ```
//!
//! The constant fills `t[0]` and `t[1]`, and the loop indexes from `t[1]`. A fixed
//! hint for the eight bytes and an open one for the elements behind their middle
//! cannot both stand. Which of them won depended on the pointer's data-type at the
//! time, which in turn follows the layout: `&v1 + 4` in one layout, an array of its
//! own in the next. The two went around in a circle and the function was never done.
//!
//! [`coalesce`] lays the constant out as elements of the width the indexed access has,
//! whatever the pointer's type is.

use std::rc::Rc;

use kuna_base::address::sign_extend;
use kuna_base::space::AddrSpace;
use kuna_base::types::{int4, intb};
use kuna_num::opcodes::OpCode;

use crate::dtype::{type_metatype, TypeFactory};
use crate::funcdata::Funcdata;
use crate::varmap::{MapState, RangeHint, RangeType, COPY_CONSTANT};

/// The stack addresses LOADs and STOREs index from, with the width they access.
fn indexed(fd: &Funcdata, space: &Rc<AddrSpace>) -> Vec<(intb, int4)> {
    let Some(sp) = fd.find_spacebase_input(space) else { return Vec::new() };
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let mut found = Vec::new();
    for code in [OpCode::CPUI_LOAD, OpCode::CPUI_STORE] {
        for id in fd.obank().iter_code(code) {
            let Some(op) = fd.obank().get(id).filter(|o| !o.is_dead()) else { continue };
            let value = if code == OpCode::CPUI_LOAD { op.get_out() } else { op.get_in(2) };
            let (Some(ptr), Some(value)) = (op.get_in(1), value.and_then(|v| fd.vbank().get(v))) else { continue };
            let Some(pieces) = super::kuna_storereach::pointer_pieces(fd, ptr, sp, 0) else { continue };
            if let [(base, extra)] = pieces.as_slice() {
                let at = (sign_extend(space.wrap_offset(*base) as intb, bits), value.get_size());
                if *extra != Some(0) && !found.contains(&at) {
                    found.push(at);
                }
            }
        }
    }
    found
}

/// The elements of `width` bytes an array hint at `lo` needs to cover both a constant
/// of `size` bytes there and what the indexed address `base` is known to reach.
fn last_element(hints: &[RangeHint], lo: intb, size: int4, base: intb, width: int4) -> int4 {
    let reached = hints
        .iter()
        .filter(|h| h.range_type == RangeType::Open && h.sstart == base && h.size == width)
        .map(|h| h.highind)
        .max()
        .unwrap_or(0);
    (size / width - 1).max(reached + ((base - lo) / width as intb) as int4)
}

/// Lay out each constant store that an index points into as elements of the array.
pub(super) fn coalesce(fd: &Funcdata, state: &mut MapState, space: &Rc<AddrSpace>) {
    let Some(types) = fd.get_arch().types_rc() else { return };
    for (base, width) in indexed(fd, space) {
        let hints = state.hints_mut();
        let Some(constant) = hints.iter().find(|h| {
            h.range_type == RangeType::Fixed
                && h.flags & COPY_CONSTANT != 0
                && !h.is_type_lock()
                && h.size > width
                && h.size % width == 0
                && h.sstart < base
                && base < h.sstart + h.size as intb
                && (base - h.sstart) % width as intb == 0
        }) else {
            continue;
        };
        let (lo, start, size) = (constant.sstart, constant.start, constant.size);
        let hi = lo + size as intb;
        let whole = |h: &RangeHint| {
            h.size == width
                && (h.sstart - lo) % width as intb == 0
                && matches!(
                    h.type_.get_metatype(),
                    type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN
                )
        };
        let inside = |h: &RangeHint| h.sstart < hi && lo < h.sstart + h.size as intb;
        let is_constant = |h: &RangeHint| h.range_type == RangeType::Fixed && h.sstart == lo && h.size == size && h.flags & COPY_CONSTANT != 0;
        let is_open = |h: &RangeHint| h.range_type == RangeType::Open && h.sstart == base;
        // `buf[i - 1]` for a buffer behind the constant: the code takes that address as well.
        if hints.iter().any(|h| h.range_type == RangeType::Open && h.sstart == hi) {
            continue;
        }
        // Any other use of these bytes keeps the layout as it is.
        if hints.iter().any(|h| inside(h) && !is_constant(h) && !is_open(h) && (h.is_type_lock() || !whole(h))) {
            continue;
        }
        let last = last_element(hints, lo, size, base, width);
        let element = hints
            .iter()
            .filter(|h| inside(h) && whole(h))
            .min_by_key(|h| (h.type_.get_metatype() == type_metatype::TYPE_UNKNOWN, h.sstart))
            .map(|h| Rc::clone(&h.type_));
        let Some(element) = element.or_else(|| types.get_base(width, type_metatype::TYPE_UNKNOWN).ok()) else { continue };
        hints.retain(|h| !(is_constant(h) || is_open(h)));
        hints.push(RangeHint::new(start, width, lo, element, 0, RangeType::Open, last));
    }
}
