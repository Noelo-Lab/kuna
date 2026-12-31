use std::collections::BTreeSet;

use super::expr::{BinOp, ExprId, Node};
use super::normal::{uniform_coefficient, AtomSet, Poly, MAX_PRODUCTS, UNCUT};
use super::nullpoly::MAX_DEGREE;
use super::{Algebra, Method};

const MAX_ROUNDS: usize = 4;
const MAX_RESPELLINGS: usize = 4;

struct Relation {
    atom: AtomSet,
    value: Poly,
    zero_at_the_low_bit: Option<Poly>,
}

fn only_the_low_bit(set: AtomSet, coef: u64, mask: u64) -> Poly {
    let mut coefs = vec![0; mask.count_ones() as usize];
    coefs[0] = coef & mask;
    let mut poly = Poly::default();
    poly.linear.insert(set, coefs);
    poly
}

fn parity(value: &Poly, mask: u64) -> Option<Poly> {
    let mut odd = value
        .linear
        .iter()
        .filter(|(_, coefs)| coefs[0] & 1 == 1)
        .map(|(&set, _)| set);
    let (a, b) = (odd.next(), odd.next());
    if odd.next().is_some() {
        return None;
    }
    let bit = |set| only_the_low_bit(set, 1, mask);
    let of_the_sets = match (a, b) {
        (Some(a), Some(b)) => {
            let both = only_the_low_bit(a | b, 2u64.wrapping_neg(), mask);
            bit(a).plus(bit(b), mask).plus(both, mask)
        }
        (Some(a), None) => bit(a),
        _ => Poly::constant(0),
    };
    Some(match value.constant & 1 {
        0 => of_the_sets,
        _ => of_the_sets
            .times_constant(mask, mask)
            .plus(Poly::constant(1), mask),
    })
}

fn uniform_above_the_low_bit(coefs: &[u64], mask: u64) -> Option<u64> {
    let next = *coefs.get(1)?;
    let sign = mask ^ mask >> 1;
    let wanted = if next & sign >> 1 == 0 {
        next
    } else {
        next | sign
    };
    let agree = coefs
        .iter()
        .enumerate()
        .skip(1)
        .all(|(b, &c)| c == wanted & mask >> b);
    agree.then_some(wanted)
}

fn inverse_of_odd(value: u64) -> Option<u64> {
    (value & 1 == 1).then(|| {
        (0..6).fold(value, |inverse, _| {
            inverse.wrapping_mul(2u64.wrapping_sub(value.wrapping_mul(inverse)))
        })
    })
}

impl Relation {
    fn new(atom: AtomSet, value: Poly, mask: u64) -> Self {
        let zero_at_the_low_bit = parity(&value, mask)
            .map(|parity| parity.plus(only_the_low_bit(atom, mask, mask), mask));
        Self {
            atom,
            value,
            zero_at_the_low_bit,
        }
    }

    fn with_a_uniform(&self, set: AtomSet, poly: &Poly, mask: u64) -> Option<Poly> {
        let zero = self.zero_at_the_low_bit.as_ref()?;
        let step = inverse_of_odd(zero.linear.get(&set)?[0])?;
        let coefs = poly.linear.get(&set)?;
        let missing = uniform_above_the_low_bit(coefs, mask)?.wrapping_sub(coefs[0]) & mask;
        (missing != 0).then(|| {
            let zero = zero
                .clone()
                .times_constant(missing.wrapping_mul(step), mask);
            poly.clone().plus(zero, mask)
        })
    }

    fn levelled(&self, poly: &Poly, mask: u64) -> Vec<Poly> {
        let sets = self
            .zero_at_the_low_bit
            .iter()
            .flat_map(|z| z.linear.keys());
        sets.filter_map(|&set| self.with_a_uniform(set, poly, mask))
            .collect()
    }

    fn coefficient_in(&self, poly: &Poly, mask: u64) -> u64 {
        coefficient(poly, self.atom, mask).unwrap_or(0)
    }

    fn times(&self, by: u64, mask: u64) -> Poly {
        let mut zero = self.value.clone();
        zero.add_term(vec![self.atom], mask, mask);
        zero.times_constant(by, mask)
    }

    fn expanded_in_products(&self, mut poly: Poly, mask: u64) -> Option<Poly> {
        let value = self.value.monomials(mask)?;
        for _ in 0..=MAX_DEGREE {
            let read = |key: &Vec<AtomSet>| key.contains(&self.atom);
            let keys: Vec<Vec<AtomSet>> = poly
                .products
                .keys()
                .filter(|&key| read(key))
                .cloned()
                .collect();
            if keys.is_empty() {
                return Some(poly.drop_zeros());
            }
            for mut key in keys {
                let coef = poly.products.remove(&key)?;
                key.remove(key.iter().position(|&set| set == self.atom)?);
                for (factors, part) in &value {
                    let mut factors = [&key[..], factors].concat();
                    factors.sort_unstable();
                    poly.add_term(factors, coef.wrapping_mul(*part), mask);
                }
            }
            if poly.products.len() > MAX_PRODUCTS {
                return None;
            }
        }
        None
    }

    fn cancelling_factors(&self, poly: &Poly, mask: u64) -> BTreeSet<u64> {
        let by_a_part = self.value.linear.keys().filter_map(|&set| {
            let part = coefficient(&self.value, set, mask).and_then(inverse_of_odd)?;
            let there = coefficient(poly, set, mask)?;
            Some(there.wrapping_mul(part).wrapping_neg() & mask)
        });
        let mut factors: BTreeSet<u64> = by_a_part.collect();
        factors.insert(self.coefficient_in(poly, mask));
        factors.remove(&0);
        factors
    }
}

fn coefficient(poly: &Poly, set: AtomSet, mask: u64) -> Option<u64> {
    uniform_coefficient(poly.linear.get(&set)?, mask)
}

fn terms(poly: &Poly) -> usize {
    poly.linear.len() + poly.products.len() + usize::from(poly.constant != 0)
}

impl Algebra {
    fn relations_between(&mut self, atoms: &[ExprId]) -> Vec<Relation> {
        if self.method != Method::Full {
            return Vec::new();
        }
        let mask = self.arena.mask();
        let mut known = atoms.to_vec();
        let mut relations = Vec::new();
        for (index, &atom) in atoms.iter().enumerate() {
            let value = self.sum_below(atom, &mut known);
            known.truncate(atoms.len());
            let value = value.filter(|value| {
                value.products.is_empty()
                    && value.linear.keys().all(|&set| {
                        u32::BITS - u32::from(set).leading_zeros() <= atoms.len() as u32
                            && set & 1 << index == 0
                    })
            });
            if let Some(value) = value {
                relations.push(Relation::new(1 << index, value, mask));
            }
        }
        relations.sort_by_key(|relation| {
            std::cmp::Reverse(atoms[relation.atom.trailing_zeros() as usize])
        });
        relations
    }

    fn sum_below(&mut self, e: ExprId, atoms: &mut Vec<ExprId>) -> Option<Poly> {
        let mask = self.arena.mask();
        match self.arena.node(e) {
            Node::Bin(BinOp::Add, a, b) => {
                let left = self.poly(a, UNCUT, atoms)?;
                Some(left.plus(self.poly(b, UNCUT, atoms)?, mask))
            }
            Node::Bin(BinOp::Mul, a, b) => {
                let coef = self.arena.as_constant(b)?;
                Some(self.poly(a, UNCUT, atoms)?.times_constant(coef, mask))
            }
            Node::Not(a) => {
                let negated = self.sum_below(a, atoms)?.times_constant(mask, mask);
                Some(negated.plus(Poly::constant(mask), mask))
            }
            _ => None,
        }
    }

    fn without_computed_atoms(&self, poly: &Poly, relations: &[Relation]) -> Poly {
        let mask = self.arena.mask();
        relations.iter().fold(poly.clone(), |poly, relation| {
            let poly = relation
                .expanded_in_products(poly.clone(), mask)
                .unwrap_or(poly);
            match relation.coefficient_in(&poly, mask) {
                0 => poly,
                by => poly.plus(relation.times(by, mask), mask),
            }
        })
    }

    pub(super) fn same_function_of_atoms(&mut self, a: &Poly, b: &Poly, atoms: &[ExprId]) -> bool {
        if self.same_function(a, b) {
            return true;
        }
        let relations = self.relations_between(atoms);
        if relations.is_empty() {
            return false;
        }
        let (left, right) = (
            self.without_computed_atoms(a, &relations),
            self.without_computed_atoms(b, &relations),
        );
        if self.same_function(&left, &right) {
            return true;
        }
        let mask = self.arena.mask();
        let difference = a.clone().plus(b.clone().times_constant(mask, mask), mask);
        let levelled = relations.iter().fold(difference, |poly, relation| {
            let poly = relation
                .with_a_uniform(relation.atom, &poly, mask)
                .unwrap_or(poly);
            self.without_computed_atoms(&poly, std::slice::from_ref(relation))
        });
        self.same_function(&levelled, &Poly::constant(0))
    }

    pub(super) fn solve_between_related_atoms(
        &mut self,
        poly: &Poly,
        atoms: &[ExprId],
    ) -> Option<ExprId> {
        let mask = self.arena.mask();
        let relations = self.relations_between(atoms);
        let mut found: Vec<Poly> = Vec::new();
        if !relations.is_empty() && !poly.products.is_empty() {
            let expanded = self.without_computed_atoms(poly, &relations);
            found.extend((terms(&expanded) < terms(poly)).then_some(expanded));
        }
        let levelled = relations
            .iter()
            .flat_map(|relation| relation.levelled(poly, mask))
            .take(MAX_RESPELLINGS);
        for start in std::iter::once(poly.clone()).chain(levelled) {
            found.extend((terms(&start) < terms(poly)).then(|| start.clone()));
            let mut from = start;
            for _ in 0..MAX_ROUNDS {
                let mut others: Vec<Poly> = relations
                    .iter()
                    .flat_map(|relation| {
                        let factors = relation.cancelling_factors(&from, mask);
                        let from = &from;
                        factors
                            .into_iter()
                            .map(move |by| from.clone().plus(relation.times(by, mask), mask))
                    })
                    .filter(|other| terms(other) <= terms(&from).min(terms(poly)))
                    .collect();
                others.sort_by_key(terms);
                others.truncate(MAX_RESPELLINGS);
                let Some(first) = others.first().cloned() else {
                    break;
                };
                let shrinks = terms(&first) < terms(&from);
                found.append(&mut others);
                if !shrinks {
                    break;
                }
                from = first;
            }
        }
        let solved: Vec<ExprId> = found
            .iter()
            .filter_map(|other| self.solve(other, atoms))
            .collect();
        solved.into_iter().min_by_key(|&e| self.arena.size(e))
    }
}
