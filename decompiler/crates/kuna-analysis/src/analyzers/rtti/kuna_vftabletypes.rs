//! (kuna `vftableshape`) The record every recovered vftable shares, and the
//! tables' addresses ([`kuna_decomp::kuna_vftabletype`] types objects with them).

use std::rc::Rc;

use kuna_decomp::dtype::{flags, TypeField};
use kuna_decomp::kuna_vftabletype::{slot_field, VftableTypes, ANY_TABLE};

use super::kuna_vftableshape::Table;
use crate::pass::AnalysisCtx;

/// Declare the record, a code pointer per slot of the longest of `kept`, each
/// named for its offset. `None` where the program has a type of that name.
pub(super) fn declare(ctx: &AnalysisCtx, kept: &[&Table], ptr: u64) -> Option<Rc<VftableTypes>> {
    let types = ctx.arch.types();
    if types.find_by_name(ANY_TABLE).ok().flatten().is_some() {
        return None;
    }
    let slots = kept.iter().map(|t| t.slots.len()).max()?;
    let shell = types.kuna_declare_record(ANY_TABLE, false).ok()?;
    let (_, word_size) = ctx.arch.data_org();
    let slot = types.get_type_pointer(ptr as i32, types.get_type_code().ok()?, word_size).ok()?;
    let size = i32::try_from(slots as u64 * ptr).ok()?;
    let fields = (0..size)
        .step_by(ptr as usize)
        .map(|o| TypeField::new(o, o, slot_field(o as u64), Rc::clone(&slot)))
        .collect();
    types.set_fields_struct_raw(&shell, fields, Vec::new(), size, ptr as i32, flags::vftable_record).ok()?;
    Some(Rc::new(VftableTypes { tables: kept.iter().map(|t| t.base).collect(), slots }))
}
