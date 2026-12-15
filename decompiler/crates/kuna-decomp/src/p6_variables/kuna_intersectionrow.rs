//! Cached intersection results for one HighVariable, in neighbor id order.
//! Most merges touch only one or two neighbors. A tree bounds the cost
//! of inserting into a large row without changing the order of mark calls.

use super::HighVariableId;
use smallvec::SmallVec;
use std::collections::BTreeMap;

pub(super) enum NeighborRow {
    Short(SmallVec<[(HighVariableId, bool); 2]>),
    Long(BTreeMap<HighVariableId, bool>),
}

impl Default for NeighborRow {
    fn default() -> Self {
        Self::Short(SmallVec::new())
    }
}

impl NeighborRow {
    #[inline]
    pub(super) fn get(&self, key: HighVariableId) -> Option<bool> {
        match self {
            Self::Short(row) => row.iter().find(|p| p.0 == key).map(|p| p.1),
            Self::Long(row) => row.get(&key).copied(),
        }
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        match self {
            Self::Short(row) => row.is_empty(),
            Self::Long(row) => row.is_empty(),
        }
    }

    #[inline]
    pub(super) fn remove(&mut self, key: HighVariableId) {
        match self {
            Self::Short(row) => {
                if let Some(i) = row.iter().position(|p| p.0 == key) {
                    row.remove(i);
                }
            }
            Self::Long(row) => {
                row.remove(&key);
            }
        }
    }

    #[inline]
    pub(super) fn insert(&mut self, key: HighVariableId, value: bool) {
        match self {
            Self::Short(row) => {
                let i = row.iter().position(|p| p.0 >= key).unwrap_or(row.len());
                if row.get(i).is_some_and(|p| p.0 == key) {
                    row[i].1 = value;
                } else if row.len() < 8 {
                    row.insert(i, (key, value));
                } else {
                    let mut m: BTreeMap<_, _> = row.drain(..).collect();
                    m.insert(key, value);
                    *self = Self::Long(m);
                }
            }
            Self::Long(row) => {
                row.insert(key, value);
            }
        }
    }

    #[inline]
    pub(super) fn for_each(self, mut visit: impl FnMut(HighVariableId, bool)) {
        match self {
            Self::Short(row) => {
                for (k, v) in row {
                    visit(k, v);
                }
            }
            Self::Long(row) => {
                for (k, v) in row {
                    visit(k, v);
                }
            }
        }
    }

    #[inline]
    pub(super) fn retain(&mut self, mut keep: impl FnMut(HighVariableId, bool) -> bool) {
        match self {
            Self::Short(r) => r.retain(|p| keep(p.0, p.1)),
            Self::Long(m) => m.retain(|&k, v| keep(k, *v)),
        }
    }
}
