//! (kuna `structsynth`) The ledger's structures indexed by the fields they
//! claim, so that a lookup reads the structures that could answer it rather
//! than every structure minted.
//!
//! A structure answers a layout only if it claims every field the layout
//! claims (`Layout::subsumes`), and supersedes an entry only if it claims every
//! field that entry claims; a layout that claims nothing is answered only by
//! one of its own size that claims nothing either. So the candidates for a
//! lookup are the entries filed under the layout's rarest claim, and the
//! entries that could supersede a candidate are those filed under its rarest
//! claim. Every decision is still `ledger::best_of`'s: the same answering
//! entries in the same slot order, the same supersession over the same lookup
//! window.

use std::collections::HashMap;

use kuna_base::types::int4;

use super::ledger::{self, FieldKey, Layout};

/// The synthesized slots below the first free one, ascending, each with what
/// its holder keeps for it, and the first free slot.
#[derive(Clone, Debug)]
pub(crate) struct Index<T> {
    entries: Vec<(u64, Layout, T)>,
    by_field: HashMap<FieldKey, Vec<usize>>,
    bare: HashMap<int4, Vec<usize>>,
    /// Where a mint lands, or `None` once a probe could not answer.
    pub free: Option<u64>,
}

impl<T> Default for Index<T> {
    fn default() -> Self {
        Index { entries: Vec::new(), by_field: HashMap::new(), bare: HashMap::new(), free: Some(0) }
    }
}

impl<T> Index<T> {
    /// File slot `n`, which must lie above every slot filed so far.
    pub fn push(&mut self, n: u64, layout: Layout, keep: T) {
        let at = self.entries.len();
        if layout.fields.is_empty() {
            self.bare.entry(layout.size).or_default().push(at);
        }
        for f in &layout.fields {
            let list = self.by_field.entry(f.clone()).or_default();
            if list.last() != Some(&at) {
                list.push(at);
            }
        }
        self.entries.push((n, layout, keep));
    }

    /// Slot, layout and kept value of entry `at`.
    pub fn get(&self, at: usize) -> (u64, &Layout, &T) {
        let (n, layout, keep) = &self.entries[at];
        (*n, layout, keep)
    }

    /// Every entry that claims all of `layout`'s fields, ascending.
    fn containing(&self, layout: &Layout) -> &[usize] {
        if layout.fields.is_empty() {
            return self.bare.get(&layout.size).map_or(&[], Vec::as_slice);
        }
        layout
            .fields
            .iter()
            .map(|f| self.by_field.get(f).map_or(&[][..], Vec::as_slice))
            .min_by_key(|list| list.len())
            .unwrap_or(&[])
    }

    /// Does an entry inside `window` other than `at` strictly subsume it?
    fn superseded_within(&self, at: usize, window: &std::ops::RangeInclusive<i64>) -> bool {
        let layout = &self.entries[at].1;
        self.containing(layout).iter().any(|&j| {
            let other = &self.entries[j].1;
            j != at && window.contains(&i64::from(other.size)) && other.strictly_subsumes(layout)
        })
    }

    /// `ledger::best_of` over the entries inside `want`'s lookup window.
    pub fn best(&self, want: &Layout, fits: impl Fn(usize) -> bool) -> Option<usize> {
        let window = ledger::lookup_window(want.size);
        let mut answering: Vec<usize> = self
            .containing(want)
            .iter()
            .copied()
            .filter(|&i| {
                let held = &self.entries[i].1;
                window.contains(&i64::from(held.size)) && held.answers_for(want) && fits(i)
            })
            .collect();
        answering.sort_by_key(|&i| (self.entries[i].1.fields.len(), self.entries[i].1.size));
        answering
            .iter()
            .copied()
            .find(|&i| !self.superseded_within(i, &window))
            .or_else(|| answering.first().copied())
    }

    /// The entries some other entry strictly subsumes, ascending.
    pub fn superseded(&self) -> Vec<usize> {
        let all = i64::MIN..=i64::MAX;
        (0..self.entries.len()).filter(|&i| self.superseded_within(i, &all)).collect()
    }

    /// The entries whose size lies in `sizes`, ascending.
    pub fn sized(&self, sizes: std::ops::RangeInclusive<i64>) -> Vec<usize> {
        (0..self.entries.len()).filter(|&i| sizes.contains(&i64::from(self.entries[i].1.size))).collect()
    }
}
