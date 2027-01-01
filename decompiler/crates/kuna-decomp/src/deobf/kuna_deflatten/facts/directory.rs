use std::rc::Rc;

use smallvec::SmallVec;

use super::{page_of, Page};

// One compressed binary trie per address space. The highest differing bit
// fixes each split, so equal maps have equal shapes regardless of write order.
// Cloning a snapshot shares both the pages and every branch above them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Directory<V> {
    Empty,
    Leaf(Rc<Page<V>>),
    Fork { split: i64, children: Rc<[Self; 2]> },
}

fn number_of<V>(page: &Page<V>) -> i64 {
    page_of(page[0].0).1
}

impl<V: Clone> Directory<V> {
    pub(super) fn get(&self, number: i64) -> Option<&Rc<Page<V>>> {
        let mut node = self;
        while let Self::Fork { split, children } = node {
            node = &children[usize::from(number >= *split)];
        }
        match node {
            Self::Leaf(page) if number_of(page) == number => Some(page),
            _ => None,
        }
    }

    pub(super) fn from(&self, number: i64) -> impl Iterator<Item = &Rc<Page<V>>> {
        let mut pending = SmallVec::<[&Self; 8]>::new();
        pending.push(self);
        std::iter::from_fn(move || {
            while let Some(node) = pending.pop() {
                match node {
                    Self::Empty => {}
                    Self::Leaf(page) => {
                        if number_of(page) >= number {
                            return Some(page);
                        }
                    }
                    Self::Fork { split, children } => {
                        pending.push(&children[1]);
                        if number < *split {
                            pending.push(&children[0]);
                        }
                    }
                }
            }
            None
        })
    }

    pub(super) fn edit(&mut self, number: i64, change: impl FnOnce(&mut Rc<Page<V>>)) {
        let other = match self {
            Self::Empty => None,
            Self::Leaf(page) => {
                let old = number_of(page);
                if old == number {
                    change(page);
                    if page.is_empty() {
                        *self = Self::Empty;
                    }
                    return;
                }
                Some(old)
            }
            Self::Fork { split, children } => {
                // A differing bit above the split needs a new parent. Zero
                // splits negative from nonnegative numbers and has no parent.
                let bits = i64::BITS - (number ^ *split).leading_zeros();
                if bits <= split.trailing_zeros() + 1 {
                    let side = usize::from(number >= *split);
                    let children = Rc::make_mut(children);
                    children[side].edit(number, change);
                    if matches!(children[side], Self::Empty) {
                        *self = std::mem::replace(&mut children[1 - side], Self::Empty);
                    }
                    return;
                }
                Some(*split)
            }
        };

        let mut page = Rc::new(Vec::new());
        change(&mut page);
        if page.is_empty() {
            return;
        }
        let leaf = Self::Leaf(page);
        let Some(old) = other else {
            *self = leaf;
            return;
        };
        let bit = i64::BITS - 1 - (number ^ old).leading_zeros();
        let split = number.max(old) & (-1i64 << bit);
        let old = std::mem::replace(self, Self::Empty);
        let children = if number < split {
            [leaf, old]
        } else {
            [old, leaf]
        };
        *self = Self::Fork {
            split,
            children: Rc::new(children),
        };
    }
}
