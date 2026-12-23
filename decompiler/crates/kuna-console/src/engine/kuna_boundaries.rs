//! (kuna, issue #1971) Exact caller boundaries: `--boundaries`.
//!
//! A `--define-function` declaration is layered on discovery. Its entry and
//! extent outrank what discovery derived for that entry, and every other entry
//! stays, including one inside the declared extent. A `--boundaries` range says
//! more: the range is one whole function. So inside it the listed start is the
//! only entry. A start discovery finds there is dropped before it is committed,
//! so it gets no symbol, and any other inventory entry there (a symbol-table
//! name) is left out of the inventory, so it is neither listed nor decompiled on
//! its own, while its symbol still names the calls to it.
//!
//! Outside the ranges discovery runs as usual. Under `strict` it contributes no
//! entry at all: a start it finds outside every range is dropped the same way
//! and reported, and so is any other entry outside the ranges that names code in
//! this image, so the inventory is the caller's map plus the entries
//! `--define-function` declares. Import slots and undefined externals, which
//! name nothing in the image and are never decompiled, stay.

use super::*;

/// What `--boundaries` did to the inventory, for the run's report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoundaryReport {
    /// How many ranges the caller listed.
    pub ranges: usize,
    /// How many distinct starts were left out because they lie strictly inside
    /// a listed range.
    pub inside: usize,
    /// The entries outside every listed range, engine VMA and name (`None` for a
    /// start discovery found and the commit dropped), address-ordered. They stay
    /// in the inventory unless `strict`.
    pub unlisted: Vec<(u64, Option<String>)>,
    /// `--strict-boundaries`: the unlisted entries were dropped.
    pub strict: bool,
}

/// The `--boundaries` state of a program: installed before the analysis commit,
/// applied after it.
#[derive(Clone, Debug, Default)]
pub(crate) struct ExactBoundaries {
    /// `[start, end)` engine VMAs, sorted and disjoint.
    ranges: Vec<(u64, u64)>,
    strict: bool,
    /// The starts dropped inside a range.
    inside: BTreeSet<u64>,
    /// The discovered starts dropped outside every range (`strict` only).
    outside: BTreeSet<u64>,
    /// What [`ConsoleProgram::apply_exact_boundaries`] last reported.
    report: Option<BoundaryReport>,
}

impl ExactBoundaries {
    /// The range strictly inside of which `vma` lies.
    fn holding(&self, vma: u64) -> Option<(u64, u64)> {
        let at = self.ranges.partition_point(|&(start, _)| start <= vma);
        let (start, end) = *self.ranges.get(at.checked_sub(1)?)?;
        (start < vma && vma < end).then_some((start, end))
    }

    fn is_listed_start(&self, vma: u64) -> bool {
        self.ranges.binary_search_by_key(&vma, |&(start, _)| start).is_ok()
    }
}

impl ConsoleProgram {
    /// Install the caller's exact ranges, `[start, end)` engine VMAs, before the
    /// analysis commit. Each range is also declared, after the commit, by the
    /// caller; [`Self::apply_exact_boundaries`] then sweeps the inventory.
    pub fn set_exact_boundaries(&mut self, ranges: &[(u64, u64)], strict: bool) {
        // Keep the size, as `declare_function` does: a Thumb `0x20009+14` is
        // `[0x20008, 0x20016)`, so a function starting at 0x20016 is not inside.
        let mut normalized: Vec<(u64, u64)> = ranges
            .iter()
            .map(|&(start, end)| {
                let entry = self.thumb_normalized(start);
                (entry, entry + (end - start))
            })
            .collect();
        normalized.sort_unstable();
        self.exact_boundaries = ExactBoundaries { ranges: normalized, strict, ..Default::default() };
    }

    /// What the sweep reported, once `--boundaries` ranges were applied.
    pub fn boundary_report(&self) -> Option<&BoundaryReport> {
        self.exact_boundaries.report.as_ref()
    }

    /// The commit's half: drop each discovered entry inside a range, and under
    /// `strict` each one that is not a listed start.
    pub(super) fn drop_discovered_by_boundaries(&mut self, entries: &mut Vec<u64>) {
        if self.exact_boundaries.ranges.is_empty() {
            return;
        }
        let mut inside = std::mem::take(&mut self.exact_boundaries.inside);
        let mut outside = std::mem::take(&mut self.exact_boundaries.outside);
        let bounds = &self.exact_boundaries;
        entries.retain(|&raw| {
            let vma = self.thumb_normalized(raw);
            if bounds.holding(vma).is_some() {
                inside.insert(vma);
                false
            } else if bounds.strict && !bounds.is_listed_start(vma) {
                outside.insert(vma);
                false
            } else {
                true
            }
        });
        self.exact_boundaries.inside = inside;
        self.exact_boundaries.outside = outside;
    }

    /// The sweep after the commit and the declarations: leave every inventory
    /// entry inside a range out of the inventory, and under `strict` every
    /// entry outside the ranges that names code here and that no caller
    /// declared. Symbols stay in the symbol table, so calls keep their names.
    pub fn apply_exact_boundaries(&mut self) -> BoundaryReport {
        let strict = self.exact_boundaries.strict;
        let mut report = BoundaryReport {
            ranges: self.exact_boundaries.ranges.len(),
            strict,
            ..BoundaryReport::default()
        };
        if self.exact_boundaries.ranges.is_empty() {
            return report;
        }
        let mut inside = std::mem::take(&mut self.exact_boundaries.inside);
        // A start the commit dropped that a caller then declared is listed.
        let mut unlisted: BTreeMap<u64, Option<String>> = self
            .exact_boundaries
            .outside
            .iter()
            .filter(|&&vma| !self.is_declared_entry(vma) && !self.is_import_slot(vma))
            .map(|&vma| (vma, None))
            .collect();
        let mut drop: BTreeSet<u64> = BTreeSet::new();
        for entry in self.function_entries_shared().iter() {
            let vma = entry.addr.get_offset();
            if self.exact_boundaries.holding(vma).is_some() {
                inside.insert(vma);
                drop.insert(vma);
            } else if !self.is_declared_entry(vma)
                && !self.is_import_slot(vma)
                && entry.provenance != EntryProvenance::UndefinedExternal
            {
                unlisted.insert(vma, Some(entry.name.clone()));
                if strict {
                    drop.insert(vma);
                }
            }
        }
        if !drop.is_empty() {
            self.callwide_changed();
            self.anonymous_symbols.take();
            let normalized: Vec<u64> =
                self.symbols.iter().map(|s| self.thumb_normalized(s.addr.get_offset())).collect();
            let mut keep = normalized.iter().map(|vma| !drop.contains(vma));
            self.symbols.retain(|_| keep.next().unwrap_or(true));
            self.anonymous_entries.retain(|(vma, _)| !drop.contains(vma));
            self.symbols.revision = next_revision();
        }
        report.inside = inside.len();
        report.unlisted = unlisted.into_iter().collect();
        self.exact_boundaries.inside = inside;
        self.exact_boundaries.report = Some(report.clone());
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(ranges: &[(u64, u64)]) -> ExactBoundaries {
        ExactBoundaries { ranges: ranges.to_vec(), ..Default::default() }
    }

    #[test]
    fn only_the_interior_of_a_range_holds() {
        let b = bounds(&[(0x1000, 0x1040), (0x1040, 0x1041), (0x2000, 0x2100)]);
        assert_eq!(b.holding(0x1000), None, "a listed start is not inside its range");
        assert_eq!(b.holding(0x1001), Some((0x1000, 0x1040)));
        assert_eq!(b.holding(0x103f), Some((0x1000, 0x1040)));
        assert_eq!(b.holding(0x1040), None, "the end is exclusive");
        assert_eq!(b.holding(0x1041), None, "a one-byte range has no interior");
        assert_eq!(b.holding(0x0fff), None);
        assert_eq!(b.holding(0x20ff), Some((0x2000, 0x2100)));
        assert_eq!(b.holding(0x2100), None);
        assert!(b.is_listed_start(0x1040));
        assert!(!b.is_listed_start(0x1041));
    }
}
