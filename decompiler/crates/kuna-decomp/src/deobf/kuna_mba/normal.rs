use std::collections::BTreeMap;

use super::expr::{BinOp, ExprId, Node};
use super::Algebra;

pub(super) const UNCUT: u32 = u32::MAX;

pub(super) const MAX_ATOMS: usize = 16;
const MAX_TERM_INPUTS: usize = 4;
const MAX_PRODUCTS: usize = 64;
const INPUT_COLUMNS: [u16; MAX_TERM_INPUTS] = [0xaaaa, 0xcccc, 0xf0f0, 0xff00];

pub(super) type AtomSet = u16;
type Columns = [u16; 64];

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Poly {
    pub(super) constant: u64,
    pub(super) linear: BTreeMap<AtomSet, Vec<u64>>,
    pub(super) products: BTreeMap<Vec<AtomSet>, u64>,
    pub(super) mask: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Relation {
    Equal,
    Complement,
}

struct AtomRef {
    index: usize,
    complemented: bool,
}

pub(super) fn uniform_coefficient(coefs: &[u64], mask: u64) -> Option<u64> {
    let first = *coefs.first()?;
    coefs
        .iter()
        .enumerate()
        .all(|(b, &c)| c == first & (mask >> b))
        .then_some(first)
}

impl Poly {
    fn constant(value: u64) -> Self {
        Self {
            constant: value,
            ..Self::default()
        }
    }

    pub(super) fn is_the_same_function_as(&self, other: &Self) -> bool {
        self.reduced().has_the_terms_of(&other.reduced())
    }

    pub(super) fn has_the_terms_of(&self, other: &Self) -> bool {
        (self.constant, &self.linear, &self.products)
            == (other.constant, &other.linear, &other.products)
    }

    fn is_constant(&self, value: u64) -> bool {
        self.constant == value && self.linear.is_empty() && self.products.is_empty()
    }

    fn add_uniform(&mut self, set: AtomSet, coef: u64, mask: u64) {
        let coefs = self
            .linear
            .entry(set)
            .or_insert_with(|| vec![0; mask.count_ones() as usize]);
        for (b, c) in coefs.iter_mut().enumerate() {
            *c = c.wrapping_add(coef) & (mask >> b);
        }
    }

    pub(super) fn drop_zeros(mut self) -> Self {
        self.linear.retain(|_, coefs| coefs.iter().any(|&c| c != 0));
        self.products.retain(|_, c| *c != 0);
        self
    }

    pub(super) fn add_term(&mut self, factors: Vec<AtomSet>, coef: u64, mask: u64) {
        match factors[..] {
            [] => self.constant = self.constant.wrapping_add(coef) & mask,
            [set] => self.add_uniform(set, coef, mask),
            _ => {
                let sum = self.products.entry(factors).or_insert(0);
                *sum = sum.wrapping_add(coef) & mask;
            }
        }
    }

    fn plus(mut self, other: Self, mask: u64) -> Self {
        self.mask = mask;
        self.constant = self.constant.wrapping_add(other.constant) & mask;
        for (set, coefs) in other.linear {
            let sums = self
                .linear
                .entry(set)
                .or_insert_with(|| vec![0; coefs.len()]);
            for (b, (sum, c)) in sums.iter_mut().zip(coefs).enumerate() {
                *sum = sum.wrapping_add(c) & (mask >> b);
            }
        }
        for (key, c) in other.products {
            let sum = self.products.entry(key).or_insert(0);
            *sum = sum.wrapping_add(c) & mask;
        }
        self.drop_zeros()
    }

    fn times_constant(mut self, k: u64, mask: u64) -> Self {
        self.constant = self.constant.wrapping_mul(k) & mask;
        for coefs in self.linear.values_mut() {
            for (b, c) in coefs.iter_mut().enumerate() {
                *c = c.wrapping_mul(k) & (mask >> b);
            }
        }
        for c in self.products.values_mut() {
            *c = c.wrapping_mul(k) & mask;
        }
        self.drop_zeros()
    }

    fn monomial_count(&self) -> usize {
        usize::from(self.constant != 0)
            + self.linear.values().filter(|coefs| coefs[0] != 0).count()
            + self.products.values().filter(|&&c| c != 0).count()
    }

    fn monomials(&self, mask: u64) -> Option<Vec<(Vec<AtomSet>, u64)>> {
        let mut out = vec![(Vec::new(), self.constant)];
        for (&set, coefs) in &self.linear {
            out.push((vec![set], uniform_coefficient(coefs, mask)?));
        }
        out.extend(self.products.iter().map(|(key, &c)| (key.clone(), c)));
        out.retain(|(_, c)| *c != 0);
        Some(out)
    }

    fn times(self, other: Self, mask: u64) -> Option<Self> {
        if self.linear.is_empty() && self.products.is_empty() {
            return Some(other.times_constant(self.constant, mask));
        }
        if other.linear.is_empty() && other.products.is_empty() {
            return Some(self.times_constant(other.constant, mask));
        }
        if self.monomial_count() * other.monomial_count() > MAX_PRODUCTS {
            return None;
        }
        let (left, right) = (self.monomials(mask)?, other.monomials(mask)?);
        let mut out = Self {
            mask,
            ..Self::default()
        };
        for (key_a, a) in &left {
            for (key_b, b) in &right {
                let mut key: Vec<AtomSet> = key_a.iter().chain(key_b).copied().collect();
                key.sort_unstable();
                out.add_term(key, a.wrapping_mul(*b), mask);
            }
        }
        Some(out.drop_zeros())
    }
}

pub(super) fn moebius(values: &mut [u64]) {
    let mut step = 1;
    while step < values.len() {
        for row in 0..values.len() {
            if row & step != 0 {
                values[row] = values[row].wrapping_sub(values[row ^ step]);
            }
        }
        step <<= 1;
    }
}

impl Algebra {
    pub(super) fn poly(&mut self, e: ExprId, cut: u32, atoms: &mut Vec<ExprId>) -> Option<Poly> {
        self.fuel = self.fuel.checked_sub(1)?;
        let mask = self.arena.mask();
        let node = self.arena.node(e);
        if let Node::Const(c) = node {
            return Some(Poly::constant(c));
        }
        if cut == 0 || matches!(node, Node::Leaf(_)) || atoms.contains(&e) {
            return self.atom_poly(e, atoms);
        }
        let known = atoms.len();
        let expanded = match node {
            Node::Bin(BinOp::Add, a, b) => {
                let left = self.poly(a, cut - 1, atoms)?;
                return Some(left.plus(self.poly(b, cut - 1, atoms)?, mask));
            }
            Node::Not(a)
                if matches!(self.arena.node(a), Node::Bin(BinOp::Add | BinOp::Mul, ..)) =>
            {
                let negated = self.poly(a, cut - 1, atoms)?.times_constant(mask, mask);
                return Some(negated.plus(Poly::constant(mask), mask));
            }
            Node::Bin(BinOp::Mul, a, b) => self
                .poly(a, cut - 1, atoms)
                .and_then(|left| Some((left, self.poly(b, cut - 1, atoms)?)))
                .and_then(|(left, right)| left.times(right, mask)),
            _ => self.bitwise_poly(e, cut, atoms),
        };
        expanded.or_else(|| {
            atoms.truncate(known);
            self.atom_poly(e, atoms)
        })
    }

    fn atom_poly(&mut self, e: ExprId, atoms: &mut Vec<ExprId>) -> Option<Poly> {
        let mask = self.arena.mask();
        let atom = self.atom(e, atoms)?;
        let mut poly = Poly::default();
        let coef = if atom.complemented { mask } else { 1 };
        poly.constant = if atom.complemented { mask } else { 0 };
        poly.add_uniform(1 << atom.index, coef, mask);
        Some(poly)
    }

    fn atom(&mut self, e: ExprId, atoms: &mut Vec<ExprId>) -> Option<AtomRef> {
        for (index, &known) in atoms.iter().enumerate() {
            if known == e || self.proven(e, known, Relation::Equal) {
                return Some(AtomRef {
                    index,
                    complemented: false,
                });
            }
            if self.proven(e, known, Relation::Complement) {
                return Some(AtomRef {
                    index,
                    complemented: true,
                });
            }
        }
        if atoms.len() == MAX_ATOMS {
            return None;
        }
        atoms.push(e);
        Some(AtomRef {
            index: atoms.len() - 1,
            complemented: false,
        })
    }

    fn bitwise_poly(&mut self, e: ExprId, cut: u32, atoms: &mut Vec<ExprId>) -> Option<Poly> {
        let mask = self.arena.mask();
        let bits = self.arena.bits() as usize;
        let mut inputs = Vec::new();
        let columns = self.columns(e, cut, atoms, &mut inputs)?;
        let rows = 1usize << inputs.len();
        let mut sets = [0 as AtomSet; 1 << MAX_TERM_INPUTS];
        for (row, set) in sets.iter_mut().enumerate().take(rows) {
            *set = inputs
                .iter()
                .enumerate()
                .filter(|(i, _)| row >> i & 1 == 1)
                .fold(0, |set, (_, &atom)| set | 1 << atom);
        }
        let sets = &sets[..rows];
        let mut out = Poly::default();
        let coefficients = |column: u16| {
            let mut values = [0u64; 1 << MAX_TERM_INPUTS];
            for (row, value) in values.iter_mut().enumerate().take(rows) {
                *value = u64::from(column >> row & 1);
            }
            moebius(&mut values[..rows]);
            values
        };
        let columns = &columns[..bits];
        if columns.iter().all(|&column| column == columns[0]) {
            let coefs = coefficients(columns[0]);
            out.constant = coefs[0].wrapping_mul(mask) & mask;
            for (&set, &c) in sets.iter().zip(&coefs).skip(1).filter(|(_, &c)| c != 0) {
                out.add_uniform(set, c, mask);
            }
        } else {
            let mut solved: Option<(u16, [u64; 1 << MAX_TERM_INPUTS])> = None;
            for (b, &column) in columns.iter().enumerate() {
                let coefs = match solved.take() {
                    Some((seen, coefs)) if seen == column => coefs,
                    _ => coefficients(column),
                };
                out.constant = out.constant.wrapping_add(coefs[0] << b) & mask;
                for (&set, &c) in sets.iter().zip(&coefs).skip(1).filter(|(_, &c)| c != 0) {
                    out.linear.entry(set).or_insert_with(|| vec![0; bits])[b] = c & (mask >> b);
                }
                solved = Some((column, coefs));
            }
        }
        Some(out.drop_zeros())
    }

    fn columns(
        &mut self,
        e: ExprId,
        cut: u32,
        atoms: &mut Vec<ExprId>,
        inputs: &mut Vec<usize>,
    ) -> Option<Columns> {
        self.fuel = self.fuel.checked_sub(1)?;
        let node = self.arena.node(e);
        if let Node::Const(c) = node {
            return Some(std::array::from_fn(|b| {
                if c >> b & 1 == 1 {
                    u16::MAX
                } else {
                    0
                }
            }));
        }
        if cut > 0 && !atoms.contains(&e) {
            match node {
                Node::Not(a) => return Some(self.columns(a, cut - 1, atoms, inputs)?.map(|c| !c)),
                Node::Bin(op, a, b) if op.is_bitwise() => {
                    let left = self.columns(a, cut - 1, atoms, inputs)?;
                    let right = self.columns(b, cut - 1, atoms, inputs)?;
                    return Some(std::array::from_fn(|i| match op {
                        BinOp::And => left[i] & right[i],
                        BinOp::Or => left[i] | right[i],
                        _ => left[i] ^ right[i],
                    }));
                }
                Node::Shr(a, by) if self.pushes_shifts => {
                    if let Some(pushed) = self.arena.push_shift_down(a, by) {
                        return self.columns(pushed, cut, atoms, inputs);
                    }
                }
                _ => {}
            }
        }
        let atom = self.atom(e, atoms)?;
        let position = match inputs.iter().position(|&i| i == atom.index) {
            Some(position) => position,
            None if inputs.len() < MAX_TERM_INPUTS => {
                inputs.push(atom.index);
                inputs.len() - 1
            }
            None => return None,
        };
        let column = INPUT_COLUMNS[position];
        Some([if atom.complemented { !column } else { column }; 64])
    }

    pub(super) fn proven_equal(&mut self, a: ExprId, b: ExprId) -> bool {
        a == b || self.proven(a, b, Relation::Equal)
    }

    fn proven(&mut self, a: ExprId, b: ExprId, relation: Relation) -> bool {
        let mask = self.arena.mask();
        let suggested =
            self.arena.samples(a).iter().zip(self.arena.samples(b)).all(
                |(&x, &y)| match relation {
                    Relation::Equal => x == y,
                    Relation::Complement => x == !y & mask,
                },
            );
        if !suggested {
            return false;
        }
        let key = (a.min(b), a.max(b), relation);
        if let Some(&known) = self.proofs.get(&key) {
            return known;
        }
        self.proofs.insert(key, false);
        let mut atoms = Vec::new();
        let left = self.poly(a, UNCUT, &mut atoms);
        let right = self.poly(b, UNCUT, &mut atoms);
        let holds = left.zip(right).is_some_and(|(left, right)| match relation {
            Relation::Equal => self.same_function(&left, &right),
            Relation::Complement => self.reduction_of(&left.plus(right, mask)).is_constant(mask),
        });
        self.proofs.insert(key, holds);
        holds
    }
}
