//! Instruction addresses grouped into pages and contiguous runs.
//! Each page appends keys in decode order. Runs keep those keys in address
//! order and track consecutive payload slots without moving individual rows.
//! A fragmented page switches to sorted key-slot pairs.

use std::collections::BTreeMap;
use std::ops::{Bound, RangeBounds};

const PAGE_SHIFT: u32 = 11;
const PAGE_MASK: u64 = (1 << PAGE_SHIFT) - 1;
// Run indices include the exclusive end of a completely full page.
const _: () = assert!(PAGE_SHIFT < u16::BITS);

fn offset(key: u64) -> u16 {
    (key & PAGE_MASK) as u16
}

#[derive(Clone, Default)]
pub(super) struct InstructionIndex {
    pages: BTreeMap<u64, usize>,
    buckets: Vec<Page>,
    len: usize,
    gap: Gap,
}

/// No key lies strictly between the last insertion and its successor.
/// `at` points just past that row or run. Each new insertion replaces the
/// hint, including the insertion that converts a page to individual rows.
#[derive(Clone, Copy, Default)]
struct Gap {
    start: u64,
    end: u64,
    at: usize,
    bucket: usize,
}

impl Gap {
    fn bucket_for(&self, address: u64) -> Option<usize> {
        (self.at != 0 && self.start >> PAGE_SHIFT == address >> PAGE_SHIFT).then_some(self.bucket)
    }

    fn contains(&self, address: u64) -> bool {
        self.start < address && address < self.end
    }
}

#[derive(Clone, Default)]
struct RunPage {
    keys: Vec<u64>,
    runs: Vec<Run>,
}

/// `keys[start..end]` maps to consecutive slots starting at `slot`. Cache the
/// first and last byte offsets so the outer search only reads this vector.
#[derive(Clone, Copy)]
struct Run {
    start: u16,
    end: u16,
    slot: usize,
    first: u16,
    last: u16,
}

impl RunPage {
    fn slice(&self, span: Run) -> &[u64] {
        &self.keys[usize::from(span.start)..usize::from(span.end)]
    }

    fn first_run(&self, key: u64) -> usize {
        self.runs.partition_point(|r| r.last < offset(key))
    }

    // Return the insertion position and new slot, or an existing slot.
    // Inserting between two keys in one run leaves two sorted runs.
    fn make_room(
        &mut self,
        key: u64,
        make_slot: impl FnOnce() -> usize,
    ) -> Result<(usize, usize), usize> {
        let pos = self.first_run(key);
        let Some(&span) = self.runs.get(pos) else {
            return Ok((pos, make_slot()));
        };
        let keys = self.slice(span);
        if key < keys[0] {
            return Ok((pos, make_slot()));
        }
        let i = match keys.binary_search(&key) {
            Ok(i) => return Err(span.slot + i),
            Err(i) => i,
        };
        let slot = make_slot();
        let mid = span.start + i as u16;
        let low = offset(keys[i - 1]);
        let high = offset(keys[i]);
        self.runs[pos].end = mid;
        self.runs[pos].last = low;
        self.runs.insert(
            pos + 1,
            Run {
                start: mid,
                end: span.end,
                slot: span.slot + i,
                first: high,
                last: span.last,
            },
        );
        Ok((pos + 1, slot))
    }

    fn push(&mut self, pos: usize, key: u64, slot: usize) -> usize {
        // A page holds at most one key per byte offset.
        let end = self.keys.len() as u16;
        // Bound unused space on populous pages with a small final growth step.
        if self.keys.len() == self.keys.capacity() && self.keys.len() >= 128 {
            self.keys.reserve_exact(128);
        }
        self.keys.push(key);
        if pos != 0 {
            let prev = &mut self.runs[pos - 1];
            if prev.end == end && prev.slot.checked_add(usize::from(end - prev.start)) == Some(slot)
            {
                prev.end += 1;
                prev.last = offset(key);
                return pos;
            }
        }
        self.runs.insert(
            pos,
            Run {
                start: end,
                end: end + 1,
                slot,
                first: offset(key),
                last: offset(key),
            },
        );
        pos + 1
    }
}

type Row = (u64, usize);

#[derive(Clone)]
enum Page {
    Runs(RunPage),
    Rows(Vec<Row>),
}

impl Page {
    fn get(&self, key: u64) -> Option<usize> {
        match self {
            Self::Runs(page) => {
                let span = *page.runs.get(page.first_run(key))?;
                let i = page.slice(span).binary_search(&key).ok()?;
                Some(span.slot + i)
            }
            Self::Rows(rows) => rows
                .binary_search_by_key(&key, |r| r.0)
                .ok()
                .map(|i| rows[i].1),
        }
    }

    /// Return the next index and exclusive limit, or the existing slot.
    fn insert_with(
        &mut self,
        key: u64,
        known: Option<usize>,
        make_slot: impl FnOnce() -> usize,
    ) -> Result<(usize, u64), usize> {
        // End the open interval inside this page even at u64::MAX.
        let end = key | PAGE_MASK;
        match self {
            Self::Runs(page) => {
                let (at, slot) = match known {
                    Some(at) => (at, make_slot()),
                    None => page.make_room(key, make_slot)?,
                };
                let next = page.push(at, key, slot);
                let limit = page
                    .runs
                    .get(next)
                    .map_or(end, |s| page.keys[usize::from(s.start)]);
                // A run costs two slots on 64-bit hosts. Give short walks time
                // to grow before converting a fragmented page to sorted rows.
                if page.runs.len() >= 64 && page.runs.len() * 2 > page.keys.len() {
                    let mut rows = Vec::with_capacity(page.keys.len().next_power_of_two());
                    for &span in &page.runs {
                        rows.extend(
                            page.slice(span)
                                .iter()
                                .enumerate()
                                .map(|(i, &a)| (a, span.slot + i)),
                        );
                    }
                    let pos = rows.partition_point(|r| r.0 <= key);
                    *self = Self::Rows(rows);
                    return Ok((pos, limit));
                }
                Ok((next, limit))
            }
            Self::Rows(rows) => {
                let at = match known {
                    Some(at) => at,
                    None if rows.last().is_some_and(|r| r.0 < key) => rows.len(),
                    None => match rows.binary_search_by_key(&key, |r| r.0) {
                        Ok(i) => return Err(rows[i].1),
                        Err(i) => i,
                    },
                };
                rows.insert(at, (key, make_slot()));
                Ok((at + 1, rows.get(at + 1).map_or(end, |r| r.0)))
            }
        }
    }

    /// Yield sorted key slices with their first slot. A scattered row is a
    /// one-key slice. Bounds cover the page or are clipped to its edges.
    #[inline]
    fn spans(&self, first: u64, last: u64) -> impl DoubleEndedIterator<Item = (&[u64], usize)> {
        let (rows, spans, keys): (&[Row], &[Run], &[u64]) = match self {
            Self::Rows(rows) => {
                let start = rows.partition_point(|r| r.0 < first);
                let end = rows.partition_point(|r| r.0 <= last);
                (&rows[start..end], &[], &[])
            }
            Self::Runs(page) => {
                let start = page.first_run(first);
                let end = page.runs.partition_point(|r| r.first <= offset(last));
                (&[], &page.runs[start..end], &page.keys)
            }
        };
        let runs = spans.iter().map(move |&span| {
            let keys = &keys[usize::from(span.start)..usize::from(span.end)];
            let lo = if first > keys[0] {
                keys.partition_point(|&v| v < first)
            } else {
                0
            };
            let hi = if last < keys[keys.len() - 1] {
                keys.partition_point(|&v| v <= last)
            } else {
                keys.len()
            };
            (&keys[lo..hi], span.slot + lo)
        });
        rows.iter()
            .map(|(a, s)| (std::slice::from_ref(a), *s))
            .chain(runs)
    }
}

impl InstructionIndex {
    fn bucket_for(&self, address: u64) -> Option<usize> {
        self.gap
            .bucket_for(address)
            .or_else(|| self.pages.get(&(address >> PAGE_SHIFT)).copied())
    }

    /// Call `make_slot` only for a new key. Return the existing slot on a hit.
    pub fn insert_with(
        &mut self,
        address: u64,
        make_slot: impl FnOnce() -> usize,
    ) -> Option<usize> {
        let bucket = self.bucket_for(address).unwrap_or_else(|| {
            let bucket = self.buckets.len();
            self.pages.insert(address >> PAGE_SHIFT, bucket);
            self.buckets.push(Page::Runs(RunPage::default()));
            bucket
        });
        let known = self.gap.contains(address).then_some(self.gap.at);
        match self.buckets[bucket].insert_with(address, known, make_slot) {
            Ok((at, end)) => {
                self.gap = Gap {
                    start: address,
                    end,
                    at,
                    bucket,
                };
                self.len += 1;
                None
            }
            Err(slot) => Some(slot),
        }
    }

    pub fn get(&self, address: u64) -> Option<usize> {
        self.buckets[self.bucket_for(address)?].get(address)
    }

    pub fn contains_key(&self, address: u64) -> bool {
        !self.gap.contains(address) && self.get(address).is_some()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &u64> {
        self.iter().map(|(address, _)| address)
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&u64, usize)> {
        self.pages
            .values()
            .flat_map(|&bucket| self.buckets[bucket].spans(0, u64::MAX))
            .flat_map(entries)
    }

    /// Return an address-ordered, double-ended view with the same bound
    /// semantics as `BTreeMap::range`. The page bounds restrict traversal to
    /// relevant buckets; binary searches trim only the boundary pages.
    pub fn range(
        &self,
        bounds: impl RangeBounds<u64>,
    ) -> impl DoubleEndedIterator<Item = (&u64, usize)> {
        let start = owned_bound(bounds.start_bound());
        let end = owned_bound(bounds.end_bound());
        // `BTreeMap::range` validates bounds while constructing its range
        // only when the map has a root. An empty map therefore returns an
        // empty iterator even for an otherwise-invalid range.
        if !self.pages.is_empty() {
            assert_valid_range(&start, &end);
        }
        let (first, last, pages) = match inclusive_span(start, end) {
            Some((a, b)) => (a, b, (a >> PAGE_SHIFT)..(b >> PAGE_SHIFT) + 1),
            None => (0, 0, 0..0),
        };
        self.pages
            .range(pages)
            .flat_map(move |(&page, &bucket)| {
                let base = page << PAGE_SHIFT;
                self.buckets[bucket].spans(first.max(base), last.min(base | PAGE_MASK))
            })
            .flat_map(entries)
    }
}

fn entries((keys, slot): (&[u64], usize)) -> impl DoubleEndedIterator<Item = (&u64, usize)> {
    keys.iter().enumerate().map(move |(i, a)| (a, slot + i))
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

fn inclusive_span(start: Bound<u64>, end: Bound<u64>) -> Option<(u64, u64)> {
    let first = match start {
        Bound::Unbounded => 0,
        Bound::Included(a) => a,
        Bound::Excluded(a) => a.checked_add(1)?,
    };
    let last = match end {
        Bound::Unbounded => u64::MAX,
        Bound::Included(a) => a,
        Bound::Excluded(a) => a.checked_sub(1)?,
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
            50,
            0,
            3,
            7,
            11,
            50,
            51,
            PAGE_MASK,
            page,
            page + 8,
            page + 1,
            page + 2,
            12,
            3,
            PAGE_MASK - 1,
            tail,
            tail + 3,
            u64::MAX,
            u64::MAX - 1,
        ]
        .into_iter()
        .enumerate()
        {
            let previous = expected.get(&address).copied();
            assert_eq!(index.contains_key(address), previous.is_some());
            assert_eq!(
                index.insert_with(address, || {
                    assert!(previous.is_none());
                    slot
                }),
                previous
            );
            expected.entry(address).or_insert(slot);
            assert!(index.iter().eq(expected.iter().map(|(k, &v)| (k, v))));
            assert_eq!(index.get(address), expected.get(&address).copied());
        }
        let mut other = index.clone();
        other.insert_with(20, || 1000);
        other.insert_with(24, || 1001);
        assert_eq!(other.get(24), Some(1001));
        assert!(!index.contains_key(24));
        assert!(index
            .range(3..=page)
            .rev()
            .eq(expected.range(3..=page).rev().map(|(k, &v)| (k, v))));
    }

    #[test]
    fn splitting_runs_and_switching_to_rows_preserves_slots_and_ranges() {
        let mut index = InstructionIndex::default();
        let mut expected = BTreeMap::new();
        let page = PAGE_MASK + 1;
        let tail = u64::MAX - PAGE_MASK;
        // A full page, interleaved runs on the next page, and a scattered
        // final page exercise both layouts in a single range.
        let ordered = (0..page).chain((page..2 * page).step_by(4));
        let inside = (page + 1..2 * page).step_by(16);
        let scattered = (0..page).map(|n| tail + (n * 997 & PAGE_MASK));
        for (slot, key) in ordered.chain(inside).chain(scattered).enumerate() {
            assert_eq!(index.insert_with(key, || slot), None);
            expected.insert(key, slot);
            assert_eq!(index.get(key), Some(slot));
            assert_eq!(index.insert_with(key, || panic!("duplicate")), Some(slot));
        }
        assert!(matches!(index.buckets[0], Page::Runs(_)));
        assert!(matches!(index.buckets[1], Page::Runs(_)));
        assert!(matches!(index.buckets[2], Page::Rows(_)));
        let snapshot = index.clone();
        for key in (page..2 * page).rev() {
            let previous = expected.get(&key).copied();
            let slot = expected.len();
            assert_eq!(index.insert_with(key, || slot), previous);
            expected.entry(key).or_insert(slot);
        }
        assert!(snapshot.get(page + 2).is_none());
        assert!(index.iter().eq(expected.iter().map(|(a, &s)| (a, s))));
        for (start, end) in [
            (1, page + 4),
            (page + 8, tail + 47),
            (tail + 122, u64::MAX),
            (0, u64::MAX),
        ] {
            let bounds = (Bound::Excluded(start), Bound::Included(end));
            let mut want = expected.range(bounds).map(|(a, &s)| (a, s));
            let mut actual = index.range(bounds);
            loop {
                assert_eq!(actual.next_back(), want.next_back());
                let next = want.next();
                assert_eq!(actual.next(), next);
                if next.is_none() {
                    break;
                }
            }
            assert!(actual.next_back().is_none());
        }
    }

    #[test]
    fn consecutive_keys_with_nonconsecutive_slots_start_new_runs() {
        let mut index = InstructionIndex::default();
        for (key, slot) in [
            (1, usize::MAX),
            (2, 0),
            (8, 1),
            (4, 200),
            (5, 201),
            (6, 202),
        ] {
            assert_eq!(index.insert_with(key, || slot), None);
        }
        assert_eq!(index.get(1), Some(usize::MAX));
        assert_eq!(index.get(8), Some(1));
        assert_eq!(
            index.range(2..8).map(|(_, slot)| slot).collect::<Vec<_>>(),
            [0, 200, 201, 202]
        );
    }
}
