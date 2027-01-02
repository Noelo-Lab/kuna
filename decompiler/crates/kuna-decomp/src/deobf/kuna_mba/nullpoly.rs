use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use super::expr::{BinOp, ExprId, Node};
use super::normal::{AtomSet, Poly, UNCUT};
use super::{Algebra, Method};

pub(super) const MAX_DEGREE: usize = 8;

fn residue_mask(factors: &[AtomSet], mask: u64) -> u64 {
    let twos: u32 = factors
        .chunk_by(|a, b| a == b)
        .map(|run| run.len() as u32 - run.len().count_ones())
        .sum();
    mask.checked_shr(twos).unwrap_or(0)
}

fn falling_factorial(degree: usize) -> Vec<u64> {
    (0..degree as u64).fold(vec![1], |lower, root| {
        let mut higher = vec![0u64; lower.len() + 1];
        for (power, &c) in lower.iter().enumerate() {
            higher[power] = higher[power].wrapping_sub(c.wrapping_mul(root));
            higher[power + 1] = c;
        }
        higher
    })
}

fn falling_product(factors: &[AtomSet]) -> Vec<(Vec<AtomSet>, u64)> {
    factors
        .chunk_by(|a, b| a == b)
        .fold(vec![(Vec::new(), 1u64)], |heads, run| {
            let tail = falling_factorial(run.len());
            heads
                .iter()
                .flat_map(|(head, c)| {
                    tail.iter()
                        .enumerate()
                        .skip(1)
                        .map(move |(power, &d)| ([head, &run[..power]].concat(), c.wrapping_mul(d)))
                })
                .collect()
        })
}

fn nearest_to_zero(c: u64, residue: u64, mask: u64) -> u64 {
    let low = c & residue;
    if low > (residue >> 1) + 1 {
        low | (mask ^ residue)
    } else {
        low
    }
}

impl Poly {
    fn weight(&self) -> usize {
        self.linear.len() + self.products.keys().map(Vec::len).sum::<usize>()
    }

    pub(super) fn reduced(&self) -> Cow<'_, Self> {
        let surplus = |factors: &[AtomSet], c: u64| {
            if factors.len() > MAX_DEGREE {
                return 0;
            }
            let residue = residue_mask(factors, self.mask);
            c.wrapping_sub(nearest_to_zero(c, residue, self.mask)) & self.mask
        };
        if self.products.iter().all(|(key, &c)| surplus(key, c) == 0) {
            return Cow::Borrowed(self);
        }
        let mut out = self.clone();
        for degree in (2..=MAX_DEGREE).rev() {
            let keys: Vec<Vec<AtomSet>> = out
                .products
                .keys()
                .filter(|key| key.len() == degree)
                .cloned()
                .collect();
            for key in keys {
                let excess = surplus(&key, out.products[&key]);
                if excess == 0 {
                    continue;
                }
                for (factors, c) in falling_product(&key) {
                    out.add_term(factors, excess.wrapping_mul(c).wrapping_neg(), self.mask);
                }
            }
        }
        Cow::Owned(out.drop_zeros())
    }

    pub(super) fn without_null_terms(&self) -> Option<Self> {
        match self.reduced() {
            Cow::Borrowed(_) => None,
            Cow::Owned(reduced) => (reduced.weight() < self.weight()).then_some(reduced),
        }
    }
}

impl Algebra {
    pub(super) fn reduction_of<'a>(&self, poly: &'a Poly) -> Cow<'a, Poly> {
        match self.method {
            Method::Unreduced => Cow::Borrowed(poly),
            Method::Plain | Method::Full => poly.reduced(),
        }
    }

    pub(super) fn same_function(&self, a: &Poly, b: &Poly) -> bool {
        match self.method {
            Method::Unreduced => a.has_the_terms_of(b),
            Method::Plain | Method::Full => a.is_the_same_function_as(b),
        }
    }

    pub(super) fn holds_a_null_polynomial(&mut self, root: ExprId) -> bool {
        self.method != Method::Unreduced
            && self.sums_over_a_repeated_factor(root).into_iter().any(|e| {
                self.poly(e, UNCUT, &mut Vec::new())
                    .is_some_and(|poly| poly.without_null_terms().is_some())
            })
    }

    fn sums_over_a_repeated_factor(&self, root: ExprId) -> Vec<ExprId> {
        let mut pending = vec![root];
        let mut below = BTreeSet::new();
        while let Some(e) = pending.pop() {
            if below.insert(e) {
                pending.extend(self.arena.children(e));
            }
        }
        let mut reads: BTreeMap<ExprId, (u64, bool)> = BTreeMap::new();
        let mut out = Vec::new();
        for e in below {
            let node = self.arena.node(e);
            let (mut leaves, mut repeats) = self
                .arena
                .children(e)
                .fold((0, false), |(leaves, repeats), child| {
                    (leaves | reads[&child].0, repeats || reads[&child].1)
                });
            match node {
                Node::Leaf(i) => leaves = 1 << (i % u64::BITS),
                Node::Bin(BinOp::Mul, a, b) => repeats |= reads[&a].0 & reads[&b].0 != 0,
                _ => {}
            }
            if repeats && matches!(node, Node::Bin(BinOp::Add | BinOp::Mul, ..)) {
                out.push(e);
            }
            reads.insert(e, (leaves, repeats));
        }
        out
    }
}
