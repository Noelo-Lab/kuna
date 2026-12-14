//! Select handle fields without copying unrelated address-space references.

use std::borrow::Cow;
use std::rc::Rc;

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::AddrSpace;

use crate::context::FixedHandle;
use crate::semantics::{ConstType, VField, VarnodeTpl};
use crate::slghsymbol::SymbolWalker;

#[inline]
pub(crate) fn resolved_space(handle: Cow<'_, FixedHandle>) -> Option<Rc<AddrSpace>> {
    match handle {
        Cow::Borrowed(handle) => {
            if handle.offset_space.is_none() { handle.space.clone() } else { handle.temp_space.clone() }
        }
        Cow::Owned(handle) => {
            if handle.offset_space.is_none() { handle.space } else { handle.temp_space }
        }
    }
}

#[inline]
pub(crate) fn export_space(handle: Cow<'_, FixedHandle>) -> Option<Rc<AddrSpace>> {
    match handle {
        Cow::Borrowed(handle) => handle.space.clone(),
        Cow::Owned(handle) => handle.space,
    }
}

#[inline]
pub(crate) fn export_offset(handle: Cow<'_, FixedHandle>, destination: &mut FixedHandle) {
    destination.offset_offset = handle.offset_offset;
    destination.offset_size = handle.offset_size;
    destination.temp_offset = handle.temp_offset;
    let (offset_space, temp_space) = match handle {
        Cow::Borrowed(handle) => (handle.offset_space.clone(), handle.temp_space.clone()),
        Cow::Owned(handle) => (handle.offset_space, handle.temp_space),
    };
    destination.offset_space = offset_space;
    destination.temp_space = temp_space;
}

/// Resolve the location and the need for a load or store together. A plain
/// operand selects all three fields from a single handle.
#[inline]
pub(crate) fn location(
    tpl: &VarnodeTpl,
    walker: &impl SymbolWalker,
) -> KunaResult<(bool, Rc<AddrSpace>, u32, u64)> {
    let (space, offset, size) = (tpl.get_space(), tpl.get_offset(), tpl.get_size());
    let null_space = || KunaError::sleigh("generateLocation: null space");
    if offset.get_type() == ConstType::Handle
        && offset.get_select() == VField::VOffset
        && space.get_type() == ConstType::Handle
        && space.get_select() == VField::VSpace
        && space.get_handle_index() == offset.get_handle_index()
        && size.get_type() == ConstType::Handle
        && size.get_select() == VField::VSize
        && size.get_handle_index() == offset.get_handle_index()
    {
        let hand = walker.borrow_fixed_handle(offset.get_handle_index())?;
        let dynamic = hand.offset_space.is_some();
        let raw = if dynamic { hand.temp_offset } else { hand.offset_offset };
        let size = hand.size;
        return Ok((dynamic, resolved_space(hand).ok_or_else(null_space)?, size, raw));
    }
    let dynamic = tpl.is_dynamic(walker)?;
    let space = space.fix_space(walker)?.ok_or_else(null_space)?;
    let size = if size.get_type() == ConstType::Real { size.get_real() } else { size.fix(walker)? };
    let raw = if offset.get_type() == ConstType::Real { offset.get_real() } else { offset.fix(walker)? };
    Ok((dynamic, space, size as u32, raw))
}
