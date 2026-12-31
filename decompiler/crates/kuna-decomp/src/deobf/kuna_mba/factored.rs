use std::collections::BTreeMap;

use super::expr::{BinOp, ExprId};
use super::normal::{uniform_coefficient, AtomSet, Poly};
use super::Algebra;

fn magnitude(c: u64, mask: u64) -> u64 {
    c.min(c.wrapping_neg() & mask)
}

fn divided(c: u64, by: u64, mask: u64) -> u64 {
    let quotient = magnitude(c, mask) / by;
    if c > mask >> 1 {
        quotient.wrapping_neg() & mask
    } else {
        quotient
    }
}

impl Poly {
    fn is_zero(&self) -> bool {
        self.constant == 0 && self.linear.is_empty() && self.products.is_empty()
    }

    fn uniform_coefficients(&self) -> Option<Vec<u64>> {
        let linear = self.linear.values();
        let mut out: Vec<u64> = linear
            .map(|coefs| uniform_coefficient(coefs, self.mask))
            .collect::<Option<_>>()?;
        out.extend(self.products.values());
        Some(out)
    }

    fn without_a_common_multiplier(&self) -> Option<(u64, Self)> {
        let mask = self.mask;
        let coefs = self.uniform_coefficients()?;
        let terms = coefs.len() + usize::from(self.constant != 0);
        let by = coefs.iter().map(|&c| magnitude(c, mask)).min()?;
        let divides = |c: u64| magnitude(c, mask).is_multiple_of(by);
        if terms < 2 || by < 2 || !divides(self.constant) || !coefs.into_iter().all(divides) {
            return None;
        }
        let mut out = Self {
            constant: divided(self.constant, by, mask),
            products: self
                .products
                .iter()
                .map(|(key, &c)| (key.clone(), divided(c, by, mask)))
                .collect(),
            linear: BTreeMap::new(),
            mask,
        };
        for (&set, coefs) in &self.linear {
            let coef = uniform_coefficient(coefs, mask)?;
            out.add_term(vec![set], divided(coef, by, mask), mask);
        }
        Some((by, out))
    }

    fn split_by_a_factor(&self) -> Option<(AtomSet, Self, Self)> {
        let mask = self.mask;
        let mut readers: BTreeMap<AtomSet, usize> = BTreeMap::new();
        for key in self.products.keys() {
            for run in key.chunk_by(|a, b| a == b) {
                *readers.entry(run[0]).or_default() += 1;
            }
        }
        let alone = |set: &AtomSet| {
            self.linear
                .get(set)
                .and_then(|coefs| uniform_coefficient(coefs, mask))
        };
        let factor = readers
            .into_iter()
            .map(|(set, reads)| (reads + usize::from(alone(&set).is_some()), set))
            .filter(|&(terms, _)| terms > 1)
            .max_by_key(|&(terms, set)| (terms, std::cmp::Reverse(set)))?
            .1;
        let mut quotient = Self {
            constant: alone(&factor).unwrap_or(0),
            mask,
            ..Self::default()
        };
        let mut rest = self.clone();
        if quotient.constant != 0 {
            rest.linear.remove(&factor);
        }
        rest.products.retain(|key, &mut c| {
            let Some(at) = key.iter().position(|&set| set == factor) else {
                return true;
            };
            let mut others = key.clone();
            others.remove(at);
            quotient.add_term(others, c, mask);
            false
        });
        Some((factor, quotient, rest))
    }
}

impl Algebra {
    pub(super) fn solve_factored(&mut self, poly: &Poly, atoms: &[ExprId]) -> Option<ExprId> {
        let plain = self.solve(poly, atoms);
        let grouped = poly.split_by_a_factor().and_then(|parts| {
            let (factor, quotient, rest) = parts;
            let factor = (0..atoms.len())
                .filter(|i| factor >> i & 1 == 1)
                .map(|i| atoms[i])
                .reduce(|a, b| self.arena.bin(BinOp::And, a, b))?;
            let quotient = self.solve_factored(&quotient, atoms)?;
            let product = self.arena.bin(BinOp::Mul, factor, quotient);
            if rest.is_zero() {
                return Some(product);
            }
            let rest = self.solve_factored(&rest, atoms)?;
            Some(self.arena.bin(BinOp::Add, rest, product))
        });
        let scaled = poly
            .without_a_common_multiplier()
            .and_then(|(by, quotient)| {
                let quotient = self.solve_factored(&quotient, atoms)?;
                Some(self.arena.scaled(quotient, by))
            });
        [plain, grouped, scaled]
            .into_iter()
            .flatten()
            .min_by_key(|&e| self.arena.size(e))
    }
}
