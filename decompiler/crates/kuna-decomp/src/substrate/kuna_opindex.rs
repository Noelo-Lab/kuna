//! Sequence-number order for the op bank. A page boundary is an inclusive
//! upper bound, so removing its last entry need not change the tree key.

use std::collections::BTreeMap;

use kuna_base::address::{Address, SeqNum};

use crate::context::OpId;

type Key = (u8, i32, u64, u32);
type Row = (SeqNum, OpId);

const PAGE_SIZE: usize = 128;
// Address::sort_key ranks invalid, ordinary, and maximal addresses 0..=2.
const LAST: Key = (u8::MAX, 0, 0, 0);

#[inline]
fn key(sq: &SeqNum) -> Key {
    let (rank, space, offset) = sq.get_addr().sort_key();
    (rank, space, offset, sq.get_time())
}

#[derive(Default)]
pub(super) struct OpIndex {
    pages: BTreeMap<Key, Vec<Row>>,
    len: usize,
}

impl OpIndex {
    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn clear(&mut self) {
        self.pages.clear();
        self.len = 0;
    }

    pub(super) fn insert(&mut self, sq: SeqNum, id: OpId) {
        if self.pages.is_empty() {
            self.pages.insert(LAST, Vec::new());
        }
        let k = key(&sq);
        let (_, page) = self.pages.range_mut(k..).next().expect("final op page");
        if page.last().is_none_or(|(s, _)| key(s) < k) {
            page.push((sq, id));
        } else {
            let i = page.partition_point(|(s, _)| key(s) < k);
            if key(&page[i].0) == k {
                // Keep the original SeqNum, including its non-key order field.
                page[i].1 = id;
                return;
            }
            page.insert(i, (sq, id));
        }
        self.len += 1;
        if page.len() == PAGE_SIZE {
            let upper = page.split_off(PAGE_SIZE / 2);
            let mut lower = std::mem::replace(page, upper);
            lower.shrink_to_fit();
            self.pages.insert(key(&lower.last().unwrap().0), lower);
        }
    }

    pub(super) fn remove(&mut self, sq: &SeqNum) {
        let k = key(sq);
        let Some((&end, page)) = self.pages.range_mut(k..).next() else { return };
        let i = page.partition_point(|(s, _)| key(s) < k);
        if page.get(i).is_some_and(|(s, _)| key(s) == k) {
            page.remove(i);
            self.len -= 1;
            if page.is_empty() && end != LAST {
                self.pages.remove(&end);
            }
        }
    }

    pub(super) fn get(&self, sq: &SeqNum) -> Option<OpId> {
        let k = key(sq);
        let (_, page) = self.pages.range(k..).next()?;
        let i = page.partition_point(|(s, _)| key(s) < k);
        page.get(i).filter(|(s, _)| key(s) == k).map(|&(_, id)| id)
    }

    pub(super) fn iter(&self) -> impl DoubleEndedIterator<Item = (&SeqNum, OpId)> {
        self.pages.values().flatten().map(|(sq, id)| (sq, *id))
    }

    fn from(&self, k: Key, strict: bool) -> impl Iterator<Item = (&SeqNum, OpId)> {
        let mut pages = self.pages.range(k..);
        let first = if let Some((_, page)) = pages.next() {
            let i = if strict {
                page.partition_point(|(s, _)| key(s) <= k)
            } else {
                page.partition_point(|(s, _)| key(s) < k)
            };
            &page[i..]
        } else {
            &[]
        };
        first.iter().chain(pages.flat_map(|(_, page)| page)).map(|(sq, id)| (sq, *id))
    }

    pub(super) fn after(&self, sq: &SeqNum) -> impl Iterator<Item = (&SeqNum, OpId)> + '_ {
        self.from(key(sq), true)
    }

    pub(super) fn at_or_after(&self, addr: &Address) -> impl Iterator<Item = (&SeqNum, OpId)> + '_ {
        let (rank, space, offset) = addr.sort_key();
        self.from((rank, space, offset, 0), false)
    }

    pub(super) fn before(&self, sq: &SeqNum) -> Option<OpId> {
        let k = key(sq);
        let (_, page) = self.pages.range(k..).next()?;
        let i = page.partition_point(|(s, _)| key(s) < k);
        if i > 0 {
            return Some(page[i - 1].1);
        }
        self.pages.range(..k).next_back()?.1.last().map(|&(_, id)| id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_base::address::mach_extreme;
    use kuna_base::space::{spacetype, AddrSpace};
    use std::ops::Bound::{Excluded, Unbounded};
    use std::rc::Rc;

    #[test]
    fn paged_ops_match_sequence_tree_across_splits_and_deletions() {
        let mut index = OpIndex::default();
        let mut tree = BTreeMap::new();
        let space = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 3, 0, 1, 1));
        let at = |n| Address::new(Rc::clone(&space), n);
        let mut keys = vec![
            SeqNum::new_extreme(mach_extreme::m_minimal),
            SeqNum::new_extreme(mach_extreme::m_maximal),
            SeqNum::new(at(3), u32::MAX),
        ];
        for i in 0..2048 {
            keys.push(SeqNum::new(at((i * 419 % 7) as u64), i * 313 % 2048));
        }
        for (i, sq) in keys.iter().chain(keys.iter().rev()).enumerate() {
            let mut sq = sq.clone();
            sq.set_order(i as u32);
            let id = OpId::from(slotmap::KeyData::from_ffi(i as u64 + 1));
            tree.insert(sq.clone(), id);
            index.insert(sq, id);
        }
        let row = |(s, id): (&SeqNum, OpId)| (key(s), s.get_order(), id);
        for i in 0..keys.len() {
            let sq = &keys[i * 41 % keys.len()];
            let check = |index: &OpIndex, tree: &BTreeMap<SeqNum, OpId>| {
                assert_eq!(index.len(), tree.len());
                assert_eq!(index.get(sq), tree.get(sq).copied());
                let prev = tree.range(..sq).next_back().map(|(_, &v)| v);
                assert_eq!(index.before(sq), prev);
                let next = tree.range((Excluded(sq), Unbounded)).map(|(_, &v)| v);
                assert!(index.after(sq).map(|(_, v)| v).take(13).eq(next.take(13)));
            };
            check(&index, &tree);
            tree.remove(sq);
            index.remove(sq);
            check(&index, &tree);
            if i % 97 == 0 {
                assert!(index.iter().map(row).eq(tree.iter().map(|(s, &v)| row((s, v)))));
                let addr = at(3);
                let from = tree.range(SeqNum::new(addr.clone(), 0)..).map(|(_, &v)| v);
                assert!(index.at_or_after(&addr).map(|(_, v)| v).eq(from));
                let last = tree.last_key_value().map(|(s, &v)| row((s, v)));
                assert_eq!(index.iter().next_back().map(row), last);
            }
        }
        assert_eq!(index.len(), 0);
        assert!(index.iter().next_back().is_none());
        index.insert(keys[0].clone(), OpId::from(slotmap::KeyData::from_ffi(1)));
        assert!(!index.is_empty());
        index.clear();
        assert!(index.is_empty());
    }
}
