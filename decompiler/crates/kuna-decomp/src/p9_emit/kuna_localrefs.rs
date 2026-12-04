//! (kuna) An `&local` reference is a use of the local on the `variables` JSON
//! surface.
//!
//! A frame local whose address the function takes prints as `&v1` (a call
//! argument, `waitpid(pid,&stat_loc,0)`) or as a member address
//! (`sigemptyset(&act.field_0x8)`). Neither is a Varnode of the local's storage:
//! the token is the offset constant of a `PTRSUB(spacebase, off)`, bound to the
//! local's Symbol by `ActionNameVars::linkSpacebaseSymbol` and carried on the
//! constant's HighVariable as `kuna_ref_symbol`. The row's evidence was collected
//! from the local's storage only, so a line that shows the local only by address
//! was missing from its `line_numbers`, and its `addresses` never held the
//! instruction that takes the address: a local filled by a call and read
//! afterwards reported only the reads, and a consumer pairing variables by where
//! they are used found nothing in common with the call that fills it.
//!
//! A printed reference adds its line to the row's `line_numbers` and the
//! instruction that computes the address (the `PTRSUB`'s) to its `addresses`.
//! The rest of the line belongs to the other operands of the call, so it is not
//! claimed. `kuna_paramrefdecl` attributes the same references to a parameter.

use crate::database::{symbol_category, SymbolId};
use crate::funcdata::Funcdata;
use kuna_base::address::Address;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// One reference token: its varref and the address of the instruction that
/// computes the referenced address.
type Reference = (u64, Option<u64>);

/// The `&symbol` references of one function, by the plain local Symbol each is
/// bound to.
pub struct LocalReferences {
    by_symbol: BTreeMap<SymbolId, Vec<Reference>>,
}

impl LocalReferences {
    /// Collect every reference high of `fd` bound to a `no_category` Symbol.
    pub fn of(fd: &Funcdata) -> Self {
        let mut by_symbol: BTreeMap<SymbolId, Vec<Reference>> = BTreeMap::new();
        let Some(lm) = fd.get_scope_local() else { return Self { by_symbol } };
        for (_, high) in fd.high_bank().iter() {
            let Some(sym) = high.kuna_ref_symbol() else { continue };
            if lm.symbol_category(sym) != symbol_category::NO_CATEGORY {
                continue;
            }
            let refs = by_symbol.entry(sym).or_default();
            for index in 0..high.num_instances() {
                let vn_id = high.get_instance(index);
                let Some(vn) = fd.vbank().get(vn_id) else { continue };
                let op_address = fd
                    .lone_descend(vn_id)
                    .and_then(|op| fd.obank().get(op))
                    .filter(|op| op.get_addr().get_space().is_some())
                    .map(|op| op.get_addr().get_offset());
                refs.push((vn.get_create_index() as u64, op_address));
            }
        }
        Self { by_symbol }
    }

    /// The references bound to the local Symbol whose storage is exactly the
    /// frame row `[offset, offset + size)`; none when no Symbol has that storage
    /// (a frame slot only an earlier layout pass recovered).
    pub fn for_frame_row(&self, fd: &Funcdata, offset: i64, size: i64) -> &[Reference] {
        if self.by_symbol.is_empty() {
            return &[];
        }
        let Some(lm) = fd.get_scope_local() else { return &[] };
        let space = lm.get_space_id();
        let addr = Address::new(Rc::clone(space), space.wrap_offset(offset as u64));
        let Some((sym, _)) = lm.containing_symbol_for_storage(&addr) else { return &[] };
        let Some(refs) = self.by_symbol.get(&sym) else { return &[] };
        let exact = lm
            .symbol_storage(sym)
            .iter()
            .any(|(start, width)| *start == addr && *width as i64 == size);
        if exact {
            refs
        } else {
            &[]
        }
    }
}

/// Add the printed references among `refs` to a row's evidence: each one's
/// line through `lines_of`, and the address of the instruction computing it.
pub fn extend_evidence(
    refs: &[Reference],
    lines_of: impl Fn(u64) -> Option<Vec<usize>>,
    line_numbers: &mut BTreeSet<usize>,
    addresses: &mut BTreeSet<u64>,
) {
    for &(varref, op_address) in refs {
        let Some(lines) = lines_of(varref) else { continue };
        if lines.is_empty() {
            continue;
        }
        line_numbers.extend(lines);
        addresses.extend(op_address);
    }
}

#[cfg(test)]
#[path = "kuna_localrefs/tests.rs"]
mod tests;
