use std::collections::BTreeMap;

use super::expr::{BinOp, ExprId, Node};
use super::normal::{uniform_coefficient, AtomSet, Poly, UNCUT};
use super::shiftby::Toward;
use super::Algebra;

const MAX_MASKS: usize = 3;
const MAX_CELLS: usize = 8;
const LOW_ZEROS_DEPTH: u32 = 4;

#[derive(Clone, Copy)]
enum Lift {
    Up,
    Down,
    NearestToZero,
}

impl Lift {
    fn of(self, coef: u64, residue: u64, mask: u64, is_conjunction: bool) -> u64 {
        let lowered = coef | mask ^ residue;
        match self {
            Lift::Up => coef,
            Lift::Down => lowered,
            Lift::NearestToZero => {
                let half = residue ^ residue >> 1;
                if coef > half || coef == half && is_conjunction {
                    lowered
                } else {
                    coef
                }
            }
        }
    }
}

fn monomial(factors: Vec<AtomSet>, coef: u64, mask: u64) -> Poly {
    let mut out = Poly {
        mask,
        ..Poly::default()
    };
    out.add_term(factors, coef, mask);
    out
}

fn low_zeros_of(set: AtomSet, zeros: &[u32]) -> u32 {
    let members = zeros.iter().enumerate();
    members
        .filter(|(i, _)| set >> i & 1 == 1)
        .map(|(_, &zeros)| zeros)
        .max()
        .unwrap_or(0)
}

impl Poly {
    fn has_no_unknowns(&self) -> bool {
        self.linear.is_empty() && self.products.is_empty()
    }

    fn is_uniform(&self, mask: u64) -> bool {
        self.linear
            .values()
            .all(|coefs| uniform_coefficient(coefs, mask).is_some())
    }

    fn with_factor_replaced(&self, unknown: AtomSet, by: &Self, mask: u64) -> Option<Self> {
        let mut out = Self {
            products: BTreeMap::new(),
            ..self.clone()
        };
        for (factors, &coef) in &self.products {
            let mut product = monomial(Vec::new(), coef, mask);
            for &factor in factors {
                let next = if factor == unknown {
                    by.clone()
                } else {
                    monomial(vec![factor], 1, mask)
                };
                product = product.times(next, mask)?;
            }
            out = out.plus(product, mask);
        }
        Some(out)
    }

    fn without_bits_known_zero(mut self, zeros: &[u32], mask: u64) -> Self {
        for (factors, coef) in &mut self.products {
            let shift = factors.iter().map(|&set| low_zeros_of(set, zeros)).sum();
            let residue = mask.checked_shr(shift).unwrap_or(0);
            *coef &= residue;
            if *coef > (residue >> 1) + 1 {
                *coef |= mask ^ residue;
            }
        }
        for (&set, coefs) in &mut self.linear {
            let known = low_zeros_of(set, zeros) as usize;
            for coef in coefs.iter_mut().take(known) {
                *coef = 0;
            }
        }
        self.drop_zeros()
    }

    fn uniform_over_known_zeros(mut self, zeros: &[u32], lift: Lift, mask: u64) -> Self {
        for (&set, coefs) in &mut self.linear {
            let known = low_zeros_of(set, zeros) as usize;
            let Some(&first) = coefs.get(known).filter(|_| known > 0) else {
                continue;
            };
            let lifted = lift.of(first, mask >> known, mask, set.count_ones() > 1);
            let agrees = |(b, &c): (usize, &u64)| c == lifted & (mask >> b);
            if coefs.iter().enumerate().skip(known).all(agrees) {
                for (b, coef) in coefs.iter_mut().enumerate().take(known) {
                    *coef = lifted & (mask >> b);
                }
            }
        }
        self
    }
}

impl Algebra {
    pub(super) fn with_masks_outermost(&mut self, root: ExprId) -> ExprId {
        self.masks_moved_out(root, &mut BTreeMap::new())
    }

    fn masks_moved_out(&mut self, e: ExprId, done: &mut BTreeMap<ExprId, ExprId>) -> ExprId {
        if self.survivors.contains(&e) {
            return e;
        }
        if let Some(&out) = done.get(&e) {
            return out;
        }
        let rebuilt = self.map_children(e, |algebra, child| algebra.masks_moved_out(child, done));
        let out = self.mask_moved_out(rebuilt);
        done.insert(e, out);
        out
    }

    fn mask_moved_out(&mut self, e: ExprId) -> ExprId {
        let Node::Bin(op, a, b) = self.arena.node(e) else {
            return e;
        };
        if !op.is_bitwise() || self.arena.as_constant(b).is_some() {
            return e;
        }
        for (masked, other) in [(a, b), (b, a)] {
            let Node::Bin(inner, value, by) = self.arena.node(masked) else {
                continue;
            };
            if inner == op && self.arena.as_constant(by).is_some() {
                let joined = self.arena.bin(op, value, other);
                let joined = self.mask_moved_out(joined);
                return self.arena.bin(op, joined, by);
            }
        }
        e
    }

    pub(super) fn product(
        &mut self,
        left: Poly,
        right: Poly,
        atoms: &mut Vec<ExprId>,
    ) -> Option<Poly> {
        let mask = self.arena.mask();
        let one_is_constant = left.has_no_unknowns() || right.has_no_unknowns();
        let uniform = left.is_uniform(mask) && right.is_uniform(mask);
        if one_is_constant || uniform || !self.splits_masked_values {
            return left.times(right, mask);
        }
        let left = self.with_masked_unknowns(left, atoms)?;
        let right = self.with_masked_unknowns(right, atoms)?;
        left.times(right, mask)
    }

    fn with_masked_unknowns(&mut self, poly: Poly, atoms: &mut Vec<ExprId>) -> Option<Poly> {
        let mask = self.arena.mask();
        let mut out = Poly {
            constant: poly.constant,
            products: poly.products,
            mask,
            ..Poly::default()
        };
        for (set, coefs) in poly.linear {
            let base = coefs[0];
            let mut parts: Vec<(u64, u64)> = Vec::new();
            for (b, &coef) in coefs.iter().enumerate() {
                let rest = coef.wrapping_sub(base) & (mask >> b);
                let known = parts.iter().position(|(c, _)| c & (mask >> b) == rest);
                match known {
                    _ if rest == 0 => {}
                    Some(at) => parts[at].1 |= 1 << b,
                    None if parts.len() == MAX_MASKS => return None,
                    None => parts.push((rest, 1 << b)),
                }
            }
            out = out.plus(monomial(vec![set], base, mask), mask);
            for (coef, bits) in parts {
                let whole = self.conjunction(set, atoms);
                let part = self.part_of(whole, bits, atoms)?;
                out = out.plus(part.times_constant(coef, mask), mask);
            }
        }
        Some(out)
    }

    fn part_of(&mut self, whole: ExprId, bits: u64, atoms: &mut Vec<ExprId>) -> Option<Poly> {
        let bits = self.arena.constant(bits);
        let part = self.arena.bin(BinOp::And, whole, bits);
        self.atom_poly(part, atoms)
    }

    fn mask_and_whole(&self, e: ExprId) -> Option<(ExprId, u64)> {
        match self.arena.node(e) {
            Node::Bin(BinOp::And, whole, by) => {
                self.arena.as_constant(by).map(|bits| (whole, bits))
            }
            _ => None,
        }
    }

    fn low_zeros(&self, e: ExprId, depth: u32) -> u32 {
        if depth == 0 {
            return 0;
        }
        let zeros = match self.arena.node(e) {
            Node::Const(c) => c.trailing_zeros(),
            Node::Shl(a, by) => self.low_zeros(a, depth - 1) + by,
            Node::ShiftBy(Toward::Left, a, _) => self.low_zeros(a, depth - 1),
            Node::Bin(op, a, b) => {
                let (a, b) = (self.low_zeros(a, depth - 1), self.low_zeros(b, depth - 1));
                match op {
                    BinOp::Mul => a + b,
                    BinOp::And => a.max(b),
                    BinOp::Add | BinOp::Or | BinOp::Xor => a.min(b),
                }
            }
            _ => 0,
        };
        zeros.min(self.arena.bits())
    }

    fn zeros_below(&self, atoms: &[ExprId]) -> Vec<u32> {
        atoms
            .iter()
            .map(|&e| self.low_zeros(e, LOW_ZEROS_DEPTH))
            .collect()
    }

    fn over_disjoint_masks(&mut self, poly: &Poly, atoms: &mut Vec<ExprId>) -> Poly {
        let mask = self.arena.mask();
        let mut groups: BTreeMap<ExprId, Vec<(AtomSet, u64)>> = BTreeMap::new();
        for (at, &e) in atoms.iter().enumerate() {
            let unknown: AtomSet = 1 << at;
            let read = poly.products.keys().any(|key| key.contains(&unknown));
            if let Some((whole, bits)) = self.mask_and_whole(e).filter(|_| read) {
                groups.entry(whole).or_default().push((unknown, bits));
            }
        }
        let mut out = poly.clone();
        for (whole, masked) in groups {
            if let Some(split) = self.split_factors(&out, whole, &masked, atoms) {
                out = split;
            }
        }
        for at in 0..atoms.len() {
            let unknown: AtomSet = 1 << at;
            let coef = out
                .linear
                .get(&unknown)
                .and_then(|coefs| uniform_coefficient(coefs, mask));
            let form = coef.and_then(|_| self.masked_form(atoms[at], atoms));
            if let (Some(coef), Some(form)) = (coef, form) {
                out.linear.remove(&unknown);
                out = out.plus(form.times_constant(coef, mask), mask);
            }
        }
        out
    }

    fn masked_form(&mut self, e: ExprId, atoms: &mut Vec<ExprId>) -> Option<Poly> {
        let (whole, bits) = self.mask_and_whole(e)?;
        let known = atoms.len();
        let mut inputs = Vec::new();
        let Some(mut columns) = self.columns(whole, UNCUT, atoms, &mut inputs) else {
            atoms.truncate(known);
            return None;
        };
        for (b, column) in columns.iter_mut().enumerate() {
            if bits >> b & 1 == 0 {
                *column = 0;
            }
        }
        Some(Self::poly_of_columns(&columns, &inputs, self.arena.mask()))
    }

    fn split_factors(
        &mut self,
        poly: &Poly,
        whole: ExprId,
        masked: &[(AtomSet, u64)],
        atoms: &mut Vec<ExprId>,
    ) -> Option<Poly> {
        let mask = self.arena.mask();
        let mut cells = vec![mask];
        for &(_, bits) in masked {
            cells = cells
                .into_iter()
                .flat_map(|cell| [cell & bits, cell & !bits])
                .filter(|&cell| cell != 0)
                .collect();
            if cells.len() > MAX_CELLS {
                return None;
            }
        }
        let mut lowest = self.expanded(whole, atoms)?;
        let mut forms: Vec<(u64, Poly)> = Vec::new();
        for &cell in cells.iter().filter(|&&cell| cell & 1 == 0) {
            let form = self.part_of(whole, cell, atoms)?;
            lowest = lowest.plus(form.clone().times_constant(mask, mask), mask);
            forms.push((cell, form));
        }
        let low = cells.into_iter().find(|cell| cell & 1 == 1)?;
        forms.push((low, lowest));
        let mut out = poly.clone();
        for &(unknown, bits) in masked {
            let sum = forms
                .iter()
                .filter(|(cell, _)| cell & bits != 0)
                .fold(monomial(Vec::new(), 0, mask), |sum, (_, form)| {
                    sum.plus(form.clone(), mask)
                });
            if !sum.has_the_terms_of(&monomial(vec![unknown], 1, mask)) {
                out = out.with_factor_replaced(unknown, &sum, mask)?;
            }
        }
        Some(out)
    }

    fn expanded(&mut self, whole: ExprId, atoms: &mut Vec<ExprId>) -> Option<Poly> {
        let mask = self.arena.mask();
        match self.arena.node(whole) {
            Node::Bin(BinOp::Add, a, b) => {
                let left = self.poly(a, UNCUT, atoms)?;
                Some(left.plus(self.poly(b, UNCUT, atoms)?, mask))
            }
            Node::Bin(BinOp::Mul, a, b) => {
                let left = self.poly(a, UNCUT, atoms)?;
                left.times(self.poly(b, UNCUT, atoms)?, mask)
            }
            _ => self.poly(whole, UNCUT, atoms),
        }
    }

    fn over_known_zeros(&mut self, poly: &Poly, atoms: &mut Vec<ExprId>) -> Option<Poly> {
        if !self.splits_masked_values {
            return None;
        }
        let hides_a_part =
            !poly.products.is_empty() && atoms.iter().any(|&e| self.mask_and_whole(e).is_some());
        if !hides_a_part && self.zeros_below(atoms).iter().all(|&zeros| zeros == 0) {
            return None;
        }
        let split = if hides_a_part {
            self.over_disjoint_masks(poly, atoms)
        } else {
            poly.clone()
        };
        let joined = self.with_multiples_joined(split, atoms);
        let mask = self.arena.mask();
        Some(joined.without_bits_known_zero(&self.zeros_below(atoms), mask))
    }

    fn with_multiples_joined(&self, mut poly: Poly, atoms: &[ExprId]) -> Poly {
        let mask = self.arena.mask();
        for (at, &multiple) in atoms.iter().enumerate() {
            let Some((value, factor)) = self.value_and_factor(multiple) else {
                continue;
            };
            let Some(of) = atoms.iter().position(|&atom| atom == value) else {
                continue;
            };
            let unknown: AtomSet = 1 << of;
            let coef = poly
                .linear
                .get(&unknown)
                .and_then(|coefs| uniform_coefficient(coefs, mask));
            if coef == Some(factor) {
                poly.linear.remove(&unknown);
                poly = poly.plus(monomial(vec![1 << at], 1, mask), mask);
            }
        }
        poly
    }

    fn value_and_factor(&self, e: ExprId) -> Option<(ExprId, u64)> {
        match self.arena.node(e) {
            Node::Bin(BinOp::Mul, value, by) => {
                self.arena.as_constant(by).map(|factor| (value, factor))
            }
            Node::Shl(value, by) => Some((value, 1 << by)),
            _ => None,
        }
    }

    pub(super) fn solve_over_known_zeros(
        &mut self,
        poly: &Poly,
        atoms: &mut Vec<ExprId>,
    ) -> Option<ExprId> {
        let mask = self.arena.mask();
        let known = self.over_known_zeros(poly, atoms)?;
        let zeros = self.zeros_below(atoms);
        let spelled = [Lift::Up, Lift::Down, Lift::NearestToZero].map(|lift| {
            let lifted = known.clone().uniform_over_known_zeros(&zeros, lift, mask);
            self.solve(&lifted, atoms)
        });
        let smallest = spelled.into_iter().flatten();
        smallest.min_by_key(|&e| self.arena.size(e))
    }

    pub(super) fn same_over_known_zeros(
        &mut self,
        a: &Poly,
        b: &Poly,
        atoms: &mut Vec<ExprId>,
    ) -> bool {
        let left = self.over_known_zeros(a, atoms);
        let right = self.over_known_zeros(b, atoms);
        left.zip(right)
            .is_some_and(|(left, right)| self.same_function(&left, &right))
    }
}
