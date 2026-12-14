//! Ordered instruction-address index grouped into 2 KiB address pages.
//!
//! The tree maps populated pages to stable bucket numbers. Each bucket holds
//! rows sorted by the complete address. A linear decode can use the previous
//! insertion to skip both the tree lookup and the search inside the bucket.

use std::collections::BTreeMap;
use std::ops::{Bound, RangeBounds};

const PAGE_SHIFT: u32 = 11;
const PAGE_MASK: u64 = (1 << PAGE_SHIFT) - 1;

#[derive(Clone, Default)]
pub(super) struct InstructionIndex {
    pages: BTreeMap<u64, usize>,
    buckets: Vec<Vec<Row>>,
    len: usize,
    gap: Gap,
}

/// No key lies strictly between the last insertion and its successor.
/// Only a new insertion changes the rows, and it replaces this hint too.
#[derive(Clone, Copy, Default)]
struct Gap {
    start: u64,
    end: u64,
    at: usize,
    bucket: usize,
}

type Row = (u64, usize);

impl Gap {
    fn bucket_for(&self, address: u64) -> Option<usize> {
        (self.at != 0 && self.start >> PAGE_SHIFT == address >> PAGE_SHIFT)
            .then_some(self.bucket)
    }

    fn contains(&self, address: u64) -> bool {
        self.start < address && address < self.end
    }

    fn after(rows: &[Row], bucket: usize, i: usize) -> Self {
        let start = rows[i].0;
        let at = i + 1;
        // Keep the open interval inside this page, even on the last page.
        let end = rows.get(at).map_or(start | PAGE_MASK, |row| row.0);
        Self { start, end, at, bucket }
    }
}

impl InstructionIndex {
    fn bucket_for(&self, address: u64) -> Option<usize> {
        self.gap.bucket_for(address)
            .or_else(|| self.pages.get(&(address >> PAGE_SHIFT)).copied())
    }

    /// Add `address` with a lazily supplied row slot, or return the existing
    /// slot. The closure runs only for a new address, so callers can append the
    /// payload once without a separate lookup/insert race or orphaned row.
    pub fn insert_with(
        &mut self,
        address: u64,
        make_slot: impl FnOnce() -> usize,
    ) -> Option<usize> {
        let Some(bucket) = self.bucket_for(address) else {
            let slot = make_slot();
            let rows = vec![(address, slot)];
            let bucket = self.buckets.len();
            self.pages.insert(address >> PAGE_SHIFT, bucket);
            self.gap = Gap::after(&rows, bucket, 0);
            self.buckets.push(rows);
            self.len += 1;
            return None;
        };
        let rows = &mut self.buckets[bucket];
        let i = if self.gap.contains(address) {
            self.gap.at
        } else if rows.last().is_some_and(|row| address > row.0) {
            rows.len()
        } else {
            match rows.binary_search_by_key(&address, |row| row.0) {
                Ok(i) => return Some(rows[i].1),
                Err(i) => i,
            }
        };
        let slot = make_slot();
        rows.insert(i, (address, slot));
        self.len += 1;
        self.gap = Gap::after(rows, bucket, i);
        None
    }

    pub fn get(&self, address: u64) -> Option<usize> {
        let rows = &self.buckets[self.bucket_for(address)?];
        let i = rows.binary_search_by_key(&address, |(key, _)| *key).ok()?;
        Some(rows[i].1)
    }

    pub fn contains_key(&self, address: u64) -> bool {
        !self.gap.contains(address) && self.get(address).is_some()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &u64> {
        self.pages
            .values()
            .flat_map(|&bucket| self.buckets[bucket].iter().map(|(address, _)| address))
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&u64, &usize)> {
        self.pages
            .values()
            .flat_map(|&bucket| self.buckets[bucket].iter().map(|(address, slot)| (address, slot)))
    }

    /// Return an address-ordered, double-ended view with the same bound
    /// semantics as `BTreeMap::range`. The page bounds restrict traversal to
    /// relevant buckets; binary searches trim only the boundary pages.
    pub fn range(
        &self,
        bounds: impl RangeBounds<u64>,
    ) -> impl DoubleEndedIterator<Item = (&u64, &usize)> {
        let start = owned_bound(bounds.start_bound());
        let end = owned_bound(bounds.end_bound());
        // `BTreeMap::range` validates bounds while constructing its range
        // only when the map has a root. An empty map therefore returns an
        // empty iterator even for an otherwise-invalid range.
        if !self.pages.is_empty() {
            assert_valid_range(&start, &end);
        }
        let page_bounds = page_span(&start, &end)
            .map_or((Bound::Included(0), Bound::Excluded(0)), |(first, last)| {
                (Bound::Included(first), Bound::Included(last))
            });
        self.pages
            .range(page_bounds)
            .flat_map(move |(&page, &bucket)| {
                let rows = &self.buckets[bucket];
                let first = match start {
                    Bound::Included(address) if address >> PAGE_SHIFT == page => {
                        rows.partition_point(|(key, _)| *key < address)
                    }
                    Bound::Excluded(address) if address >> PAGE_SHIFT == page => {
                        rows.partition_point(|(key, _)| *key <= address)
                    }
                    _ => 0,
                };
                let last = match end {
                    Bound::Included(address) if address >> PAGE_SHIFT == page => {
                        rows.partition_point(|(key, _)| *key <= address)
                    }
                    Bound::Excluded(address) if address >> PAGE_SHIFT == page => {
                        rows.partition_point(|(key, _)| *key < address)
                    }
                    _ => rows.len(),
                };
                rows[first..last]
                    .iter()
                    .map(|(address, slot)| (address, slot))
            })
    }
}

fn owned_bound(bound: Bound<&u64>) -> Bound<u64> {
    match bound {
        Bound::Included(address) => Bound::Included(*address),
        Bound::Excluded(address) => Bound::Excluded(*address),
        Bound::Unbounded => Bound::Unbounded,
    }
}

fn assert_valid_range(start: &Bound<u64>, end: &Bound<u64>) {
    let invalid = match (start, end) {
        (Bound::Included(a), Bound::Included(b)) => a > b,
        (Bound::Included(a), Bound::Excluded(b)) => a > b,
        (Bound::Excluded(a), Bound::Included(b)) => a > b,
        (Bound::Excluded(a), Bound::Excluded(b)) => a >= b,
        _ => false,
    };
    assert!(!invalid, "range start is greater than range end");
}

fn page_span(start: &Bound<u64>, end: &Bound<u64>) -> Option<(u64, u64)> {
    let first = match start {
        Bound::Unbounded => 0,
        Bound::Included(address) => *address >> PAGE_SHIFT,
        Bound::Excluded(address) => {
            let page = *address >> PAGE_SHIFT;
            if *address & PAGE_MASK == PAGE_MASK {
                page + 1
            } else {
                page
            }
        }
    };
    let last = match end {
        Bound::Unbounded => u64::MAX >> PAGE_SHIFT,
        Bound::Included(address) => *address >> PAGE_SHIFT,
        Bound::Excluded(address) => {
            let page = *address >> PAGE_SHIFT;
            if *address & PAGE_MASK == 0 {
                page.checked_sub(1)?
            } else {
                page
            }
        }
    };
    (first <= last).then_some((first, last))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_walks_respect_inserted_neighbors_clones_and_page_ends() {
        let mut index = InstructionIndex::default();
        let mut expected = BTreeMap::new();
        let page = PAGE_MASK + 1;
        let tail = u64::MAX - PAGE_MASK;
        for (slot, address) in [
            50, 0, 3, 7, 11, 50, 51, PAGE_MASK, page, page + 8, page + 1,
            page + 2, 12, 3, PAGE_MASK - 1, tail, tail + 3, u64::MAX, u64::MAX - 1,
        ].into_iter().enumerate() {
            let previous = expected.get(&address).copied();
            assert_eq!(index.contains_key(address), previous.is_some());
            assert_eq!(index.insert_with(address, || {
                assert!(previous.is_none());
                slot
            }), previous);
            expected.entry(address).or_insert(slot);
            assert!(index.iter().eq(expected.iter()));
            assert_eq!(index.get(address), expected.get(&address).copied());
        }
        let mut other = index.clone();
        other.insert_with(20, || 1000);
        other.insert_with(24, || 1001);
        assert_eq!(other.get(24), Some(1001));
        assert!(!index.contains_key(24));
        assert!(index.range(3..=page).rev().eq(expected.range(3..=page).rev()));
    }
}
