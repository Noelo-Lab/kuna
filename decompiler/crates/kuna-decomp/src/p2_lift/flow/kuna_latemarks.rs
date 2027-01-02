//! Context marks that arrive after their instruction was read.
//!
//! A Carmel block opener marks the last pair of its block (`globalset`), and only
//! a marked pair has p-code for the end of a block. A path that enters the block
//! behind the opener can read that pair first, and then the block never goes round.
//! Flow notes such a mark, and its driver follows the function again. The mark is in
//! the context by then, so the pair is read with it.
//!
//! The notes outlast `Funcdata::clear`. Each further pass needs a mark that was never
//! late before, so there is an end.

use std::collections::BTreeSet;

use kuna_base::address::Address;
use kuna_base::types::{int4, uintb};

use super::{FlowEnvironment, FlowInfo};
use crate::architecture::Architecture;
use crate::funcdata::Funcdata;

/// By address, context word, mask and value. `None` where nobody looks for them.
pub(crate) type LateMarks = Option<BTreeSet<(int4, uintb, i32, u32, u32)>>;

/// Look for late marks in `data` from here on. The number of those known.
///
/// Only in Carmel do marks just add p-code. Elsewhere a mark can state another
/// instruction set, and which of two paths is right is not a question of order.
pub(crate) fn watch(arch: &Architecture, data: &mut Funcdata) -> usize {
    if !arch.archid.starts_with("Carmel:") { return 0; }
    data.kuna_late_marks.get_or_insert_default().len()
}

/// Has a mark come too late since [`watch`] counted `known` of them?
pub(crate) fn grown(data: &Funcdata, known: usize) -> bool {
    data.kuna_late_marks.as_ref().is_some_and(|marks| marks.len() > known)
}

impl<E: FlowEnvironment> FlowInfo<'_, E> {
    /// Note the marks of the instruction just read that lie in one read before it.
    pub(super) fn note_late_marks(&mut self) {
        let Some(marks) = &mut self.data.kuna_late_marks else { return };
        for mark in self.env.translate().last_context_commits() {
            let read = self.visited.range(..=&mark.addr).next_back().is_some_and(|(first, stat)| {
                first.get_space().map(|s| s.get_index()) == mark.addr.get_space().map(|s| s.get_index())
                    && mark.addr.get_offset() - first.get_offset() < stat.size as u64 // cast: a length
            });
            if let (true, Some(space)) = (read, mark.addr.get_space()) {
                marks.insert((space.get_index(), mark.addr.get_offset(), mark.word, mark.mask, mark.value));
            }
        }
    }
}
