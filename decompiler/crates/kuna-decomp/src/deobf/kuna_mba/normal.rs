use std::collections::btree_map::{BTreeMap, Entry};

use super::expr::{BinOp, ExprId, Node};
use super::Algebra;
use crate::kuna_fasthash::FxHashMap;

pub(super) const UNCUT: u32 = u32::MAX;

pub(super) const MAX_ATOMS: usize = 16;
pub(super) const MAX_TERM_INPUTS: usize = 4;
pub(super) const MAX_PRODUCTS: usize = 64;
pub(super) const MAX_FACTORS: usize = 64;
pub(super) const INPUT_COLUMNS: [u16; MAX_TERM_INPUTS] = [0xaaaa, 0xcccc, 0xf0f0, 0xff00];

pub(super) type AtomSet = u16;
pub(super) type Columns = [u16; 64];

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

struct SharedSum {
    atoms: usize,
    proofs: usize,
    fuel: u32,
    poly: Poly,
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
    pub(super) fn constant(value: u64) -> Self {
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
        let is_zero = |coefs: &Vec<u64>| coefs.iter().all(|&c| c == 0);
        if self.linear.values().any(is_zero) {
            self.linear.retain(|_, coefs| !is_zero(coefs));
        }
        if self.products.values().any(|&c| c == 0) {
            self.products.retain(|_, c| *c != 0);
        }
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

    pub(super) fn plus(mut self, other: Self, mask: u64) -> Self {
        self.mask = mask;
        self.constant = self.constant.wrapping_add(other.constant) & mask;
        for (set, mut coefs) in other.linear {
            match self.linear.entry(set) {
                Entry::Occupied(sums) => {
                    for (b, (sum, c)) in sums.into_mut().iter_mut().zip(coefs).enumerate() {
                        *sum = sum.wrapping_add(c) & (mask >> b);
                    }
                }
                Entry::Vacant(free) => {
                    for (b, c) in coefs.iter_mut().enumerate() {
                        *c &= mask >> b;
                    }
                    free.insert(coefs);
                }
            }
        }
        for (key, c) in other.products {
            let sum = self.products.entry(key).or_insert(0);
            *sum = sum.wrapping_add(c) & mask;
        }
        self.drop_zeros()
    }

    pub(super) fn times_constant(mut self, k: u64, mask: u64) -> Self {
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

    fn most_factors(&self) -> usize {
        self.products.keys().map(Vec::len).max().unwrap_or(1)
    }

    pub(super) fn monomials(&self, mask: u64) -> Option<Vec<(Vec<AtomSet>, u64)>> {
        let mut out = vec![(Vec::new(), self.constant)];
        for (&set, coefs) in &self.linear {
            out.push((vec![set], uniform_coefficient(coefs, mask)?));
        }
        out.extend(self.products.iter().map(|(key, &c)| (key.clone(), c)));
        out.retain(|(_, c)| *c != 0);
        Some(out)
    }

    pub(super) fn times(self, other: Self, mask: u64) -> Option<Self> {
        if self.linear.is_empty() && self.products.is_empty() {
            return Some(other.times_constant(self.constant, mask));
        }
        if other.linear.is_empty() && other.products.is_empty() {
            return Some(self.times_constant(other.constant, mask));
        }
        if self.monomial_count() * other.monomial_count() > MAX_PRODUCTS
            || self.most_factors() + other.most_factors() > MAX_FACTORS
        {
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
        if cut == 0 || matches!(node, Node::Leaf(_)) || self.is_known(e, atoms) {
            return self.atom_poly(e, atoms);
        }
        if let (true, Node::ShiftBy(toward, a, by)) = (self.pushes_shifts, node) {
            if let Some(pushed) = self.arena.push_shift_by_into_a_sum(toward, a, by) {
                return self.poly(pushed, cut, atoms);
            }
        }
        let known = atoms.len();
        let expanded = match node {
            Node::Bin(BinOp::Add, a, b) => {
                // A full expansion can visit exponentially many paths through a
                // shared sum. A tree larger than its arena prefix must share nodes.
                if cut >= self.arena.depth(e)
                    && self.arena.size(e) as usize > (e.index() + 1).max(64)
                {
                    return self.shared_sum(a, b, cut - 1, atoms);
                }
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
                .and_then(|(left, right)| self.product(left, right, atoms)),
            _ => self.bitwise_poly(e, cut, atoms),
        };
        expanded.or_else(|| {
            atoms.truncate(known);
            self.atom_poly(e, atoms)
        })
    }

    #[inline(never)]
    fn shared_sum(
        &mut self,
        a: ExprId,
        b: ExprId,
        cut: u32,
        atoms: &mut Vec<ExprId>,
    ) -> Option<Poly> {
        let mut sums = FxHashMap::default();
        let (left, _) = self.summand(a, cut, atoms, &mut sums)?;
        let (right, _) = self.summand(b, cut, atoms, &mut sums)?;
        Some(left.plus(right, self.arena.mask()))
    }

    // Within this full-depth sum, atoms and proofs only grow. Reuse a pure
    // sum only if its evaluation changed neither and the same prefixes remain.
    // Other operations can fall back to atoms on low fuel, so replay those.
    fn summand(
        &mut self,
        e: ExprId,
        cut: u32,
        atoms: &mut Vec<ExprId>,
        sums: &mut FxHashMap<ExprId, SharedSum>,
    ) -> Option<(Poly, bool)> {
        let node = self.arena.node(e);
        let Node::Bin(BinOp::Add, a, b) = node else {
            let pure = matches!(node, Node::Const(_) | Node::Leaf(_));
            return Some((self.poly(e, cut, atoms)?, pure));
        };
        let known = atoms.len();
        let proofs = self.proofs.len();
        if let Some(sum) = sums.get(&e) {
            if sum.atoms == known && sum.proofs == proofs && self.fuel >= sum.fuel {
                self.fuel -= sum.fuel;
                return Some((sum.poly.clone(), true));
            }
        }
        let before = self.fuel;
        self.fuel = self.fuel.checked_sub(1)?;
        if self.is_known(e, atoms) {
            return Some((self.atom_poly(e, atoms)?, true));
        }
        let (left, left_pure) = self.summand(a, cut - 1, atoms, sums)?;
        let (right, right_pure) = self.summand(b, cut - 1, atoms, sums)?;
        let poly = left.plus(right, self.arena.mask());
        let pure = left_pure && right_pure;
        if pure && known == atoms.len() && proofs == self.proofs.len() {
            sums.insert(
                e,
                SharedSum {
                    atoms: known,
                    proofs,
                    fuel: before - self.fuel,
                    poly: poly.clone(),
                },
            );
        }
        Some((poly, pure))
    }

    pub(super) fn atom_poly(&mut self, e: ExprId, atoms: &mut Vec<ExprId>) -> Option<Poly> {
        let mask = self.arena.mask();
        let atom = self.atom(e, atoms)?;
        let mut poly = Poly::default();
        let coef = if atom.complemented { mask } else { 1 };
        poly.constant = if atom.complemented { mask } else { 0 };
        poly.add_uniform(1 << atom.index, coef, mask);
        Some(poly)
    }

    fn is_known(&mut self, e: ExprId, atoms: &[ExprId]) -> bool {
        atoms.contains(&e)
            || self.splits_masked_values
                && atoms
                    .iter()
                    .any(|&known| self.proven(e, known, Relation::Complement))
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
        let mut inputs = Vec::new();
        let columns = self.columns(e, cut, atoms, &mut inputs)?;
        Some(Self::poly_of_columns(&columns, &inputs, self.arena.mask()))
    }

    pub(super) fn poly_of_columns(columns: &Columns, inputs: &[usize], mask: u64) -> Poly {
        let bits = mask.count_ones() as usize;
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
            let mut linear: [Vec<u64>; 1 << MAX_TERM_INPUTS] = Default::default();
            let mut solved = (columns[0], coefficients(columns[0]));
            for (b, &column) in columns.iter().enumerate() {
                if column != solved.0 {
                    solved = (column, coefficients(column));
                }
                let coefs = &solved.1;
                out.constant = out.constant.wrapping_add(coefs[0] << b) & mask;
                for (of_set, &c) in linear.iter_mut().zip(coefs).skip(1) {
                    if c != 0 {
                        if of_set.is_empty() {
                            of_set.resize(bits, 0);
                        }
                        of_set[b] = c & (mask >> b);
                    }
                }
            }
            let read = sets.iter().copied().zip(linear);
            out.linear = read.filter(|(_, coefs)| !coefs.is_empty()).collect();
        }
        out.drop_zeros()
    }

    pub(super) fn columns(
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
        if cut > 0 && !self.is_known(e, atoms) {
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
                Node::ShiftBy(toward, a, by) if self.pushes_shifts => {
                    if let Some(pushed) = self.arena.push_shift_by_down(toward, a, by) {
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
            Relation::Equal => {
                self.same_function_of_atoms(&left, &right, &atoms)
                    || self.same_over_known_zeros(&left, &right, &mut atoms)
            }
            Relation::Complement => self.reduction_of(&left.plus(right, mask)).is_constant(mask),
        });
        let holds = holds
            || relation == Relation::Equal
                && !self.must_stay_a_predicate(a, b)
                && !self.must_stay_a_predicate(b, a)
                && self.equal_in_the_window(a, b);
        self.proofs.insert(key, holds);
        holds
    }
}
