use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::expr::{Arena, BinOp, ExprId, Node};
use super::formulas::{literal, Formulas};
use super::normal::{moebius, uniform_coefficient, AtomSet, Poly, MAX_ATOMS, UNCUT};
use super::solve::{components, members_of, pairs, table_where};
use super::{Algebra, FUEL};

const CUTS: [u32; 4] = [2, 3, 5, UNCUT];
const MAX_MEMBERS: usize = 3;
const MAX_LITERAL: u32 = 24;
const MAX_LEVELS: usize = 3;
const MAX_SPLITS: usize = 6;
const MAX_CHOICES: usize = 6;
const MAX_FLIPPED: usize = 5;
const MAX_INLINE_TERMS: usize = 2;
const NAMED_VALUE: u32 = 4;
const MAX_TERMS: usize = 24;
const MAX_FORMS: usize = 24;
const MAX_QUOTIENT_TERMS: usize = 8;
const MAX_SPELLINGS: u32 = 4_000;

type Scaled = (u64, u16);
type Monomial = (Vec<AtomSet>, u64);

#[derive(Clone, Copy)]
struct Item {
    coef: u64,
    value: ExprId,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Cost {
    printed: u32,
    operations: usize,
    complements: usize,
}

#[derive(Default)]
pub(super) struct Spelling {
    printed: BTreeMap<ExprId, u32>,
    costs: BTreeMap<ExprId, Cost>,
    shared: BTreeSet<ExprId>,
    complements: BTreeMap<ExprId, ExprId>,
    formulas: BTreeMap<[u32; 2 * MAX_MEMBERS], Rc<Formulas>>,
    keeps_added: bool,
    left: u32,
}

struct Problem<'a> {
    atoms: &'a [ExprId],
    solved: BTreeMap<Poly, Option<ExprId>>,
}

pub(super) fn is_negative(coef: u64, full: u64) -> bool {
    coef > full >> 1
}

fn magnitude(coef: u64, full: u64) -> u64 {
    if is_negative(coef, full) {
        coef.wrapping_neg() & full
    } else {
        coef
    }
}

fn half_of(coef: u64, full: u64) -> u64 {
    coef >> 1 | (coef & full & !(full >> 1))
}

fn of_monomials(terms: impl IntoIterator<Item = Monomial>, mask: u64) -> Poly {
    let mut out = Poly {
        mask,
        ..Poly::default()
    };
    for (factors, coef) in terms {
        out.add_term(factors, coef, mask);
    }
    out.drop_zeros()
}

fn degree_order(a: &[AtomSet], b: &[AtomSet]) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn without(factors: &[AtomSet], removed: &[AtomSet]) -> Option<Vec<AtomSet>> {
    let mut kept = factors.to_vec();
    for f in removed {
        let at = kept.iter().position(|k| k == f)?;
        kept.remove(at);
    }
    Some(kept)
}

fn inverse_of_odd(value: u64) -> u64 {
    (0..6).fold(value, |inverse, _| {
        inverse.wrapping_mul(2u64.wrapping_sub(value.wrapping_mul(inverse)))
    })
}

fn quotient(dividend: &Poly, divisor: &Poly) -> Option<(Poly, Poly)> {
    let mask = dividend.mask;
    let lead = divisor
        .monomials(mask)?
        .into_iter()
        .max_by(|a, b| degree_order(&a.0, &b.0))
        .filter(|(factors, coef)| !factors.is_empty() && coef & 1 == 1)?;
    let inverse = inverse_of_odd(lead.1);
    let mut rest = dividend.clone();
    let mut out = of_monomials([], mask);
    for _ in 0..MAX_QUOTIENT_TERMS {
        let next = rest
            .monomials(mask)?
            .into_iter()
            .filter_map(|(factors, coef)| Some((without(&factors, &lead.0)?, coef, factors)))
            .max_by(|a, b| degree_order(&a.2, &b.2));
        let Some((factors, coef, _)) = next else {
            break;
        };
        let term = of_monomials([(factors, coef.wrapping_mul(inverse) & mask)], mask);
        let product = divisor.clone().times(term.clone(), mask)?;
        rest = rest.plus(product.times_constant(mask, mask), mask);
        out = out.plus(term, mask);
    }
    (!out.monomials(mask)?.is_empty()).then_some((out, rest))
}

fn exchanged(poly: &Poly, atom: AtomSet, sum: &Poly, coef: u64) -> Poly {
    let mask = poly.mask;
    poly.clone()
        .plus(sum.clone().times_constant(coef, mask), mask)
        .plus(
            of_monomials([(vec![atom], coef.wrapping_neg() & mask)], mask),
            mask,
        )
}

fn expand_sums(poly: &Poly, sums: &[(AtomSet, Poly)]) -> Poly {
    let mut out = poly.clone();
    for _ in 0..MAX_ATOMS {
        let before = out.clone();
        for (atom, sum) in sums {
            let read = out
                .linear
                .get(atom)
                .and_then(|coefs| uniform_coefficient(coefs, out.mask));
            if let Some(coef) = read {
                out = exchanged(&out, *atom, sum, coef);
            }
        }
        if out == before {
            break;
        }
    }
    out
}

fn forms_reading_sums(poly: &Poly, sums: &[(AtomSet, Poly)]) -> Vec<Poly> {
    let mut forms = vec![poly.clone()];
    for (atom, sum) in sums {
        let shared: BTreeSet<u64> = poly
            .linear
            .iter()
            .filter(|(&set, _)| set & atom != 0 && set != *atom)
            .filter_map(|(_, coefs)| uniform_coefficient(coefs, poly.mask))
            .flat_map(|coef| {
                let half = Some(half_of(coef, poly.mask)).filter(|_| coef & 1 == 0);
                [Some(coef), half]
            })
            .flatten()
            .flat_map(|coef| [coef, coef.wrapping_neg() & poly.mask])
            .collect();
        let more: Vec<Poly> = forms
            .iter()
            .flat_map(|form| {
                shared
                    .iter()
                    .map(|&coef| exchanged(form, *atom, sum, coef.wrapping_neg() & poly.mask))
            })
            .collect();
        forms.extend(more);
        forms.truncate(MAX_FORMS);
    }
    forms
}

fn weight(poly: &Poly) -> usize {
    usize::from(poly.constant != 0)
        + poly.linear.len()
        + poly.products.keys().map(Vec::len).sum::<usize>()
}

impl Algebra {
    pub(super) fn printed_size(&mut self, e: ExprId) -> u32 {
        if let Some(&known) = self.spelling.printed.get(&e) {
            return known;
        }
        let size = match self.arena.node(e) {
            _ if self.survivors.contains(&e) => 1,
            Node::Const(_) | Node::Leaf(_) | Node::Amount(_) => 1,
            Node::Not(a) => self.printed_size(a).saturating_add(1),
            Node::Shr(a, _) | Node::Shl(a, _) | Node::ShiftBy(_, a, _) => {
                self.printed_size(a).saturating_add(2)
            }
            Node::Bin(BinOp::Mul, a, _) if self.arena.is_negation(e) => {
                self.printed_size(a).saturating_add(1)
            }
            Node::Bin(BinOp::Add, a, b) => {
                let negated =
                    |side| self.arena.is_negation(side) && !self.survivors.contains(&side);
                let below_zero = self
                    .arena
                    .as_constant(b)
                    .is_some_and(|c| is_negative(c, self.arena.mask()));
                let subtracts = u32::from(negated(b) || negated(a) && !below_zero);
                let sides = self.printed_size(a).saturating_add(self.printed_size(b));
                sides.saturating_add(1 - subtracts)
            }
            Node::Bin(_, a, b) => {
                let sides = self.printed_size(a).saturating_add(self.printed_size(b));
                sides.saturating_add(1)
            }
        };
        self.spelling.printed.insert(e, size);
        size
    }

    fn shorter(&mut self, kept: Option<ExprId>, other: Option<ExprId>) -> Option<ExprId> {
        let (Some(a), Some(b)) = (kept, other) else {
            return kept.or(other);
        };
        Some(if self.cost(b) < self.cost(a) { b } else { a })
    }

    fn cost(&mut self, e: ExprId) -> Cost {
        if let Some(&known) = self.spelling.costs.get(&e) {
            return known;
        }
        let named = self.named_values(e, &self.spelling.shared) as u32;
        let complements = self
            .postorder(e)
            .into_iter()
            .filter(|&inner| matches!(self.arena.node(inner), Node::Not(_)))
            .count();
        let cost = Cost {
            printed: self.printed_size(e).saturating_add(named * NAMED_VALUE),
            operations: self.operations_of(e),
            complements,
        };
        self.spelling.costs.insert(e, cost);
        cost
    }

    fn is_free(&self, e: ExprId) -> bool {
        self.survivors.contains(&e) || matches!(self.arena.node(e), Node::Const(_) | Node::Leaf(_))
    }

    pub(super) fn has_bit_operations(&self, root: ExprId) -> bool {
        self.postorder(root)
            .into_iter()
            .any(|e| match self.arena.node(e) {
                Node::Not(_) => true,
                Node::Bin(op, ..) => op.is_bitwise(),
                _ => false,
            })
    }

    pub(super) fn has_few_terms(&self, e: ExprId) -> bool {
        let mut pending = vec![e];
        let mut terms = 0;
        while let Some(e) = pending.pop() {
            if self.is_free(e) {
                terms += 1;
            } else {
                pending.extend(self.arena.children(e));
            }
            if terms + pending.len() > MAX_INLINE_TERMS {
                return false;
            }
        }
        true
    }

    fn read_twice(&self, root: ExprId) -> BTreeMap<ExprId, u32> {
        let mut reads: BTreeMap<ExprId, u32> = BTreeMap::new();
        let mut pending = vec![root];
        while let Some(e) = pending.pop() {
            for child in self.arena.children(e) {
                if self.is_free(child) {
                    continue;
                }
                let count = reads.entry(child).or_default();
                *count += 1;
                if *count == 1 {
                    pending.push(child);
                }
            }
        }
        reads.retain(|_, count| *count > 1);
        reads
    }

    fn named_values(&self, root: ExprId, shared: &BTreeSet<ExprId>) -> usize {
        self.read_twice(root)
            .into_iter()
            .filter(|&(e, count)| !shared.contains(&e) && (count > 2 || !self.has_few_terms(e)))
            .count()
    }

    fn shared_in(&self, root: ExprId) -> BTreeSet<ExprId> {
        self.read_twice(root).into_keys().collect()
    }

    pub(super) fn shortest_spelling(&mut self, root: ExprId) -> ExprId {
        self.fuel = FUEL;
        let order = self.postorder(root);
        self.spelling = Spelling {
            keeps_added: !self.has_bit_operations(root),
            left: MAX_SPELLINGS,
            shared: self.shared_in(root),
            ..Spelling::default()
        };
        let mut done: BTreeMap<ExprId, ExprId> = BTreeMap::new();
        for e in order {
            let out = if self.survivors.contains(&e) && e != root {
                e
            } else {
                let rebuilt = self.map_children(e, |_, child| done[&child]);
                self.shortest_of(rebuilt)
            };
            done.insert(e, out);
        }
        done[&root]
    }

    pub(super) fn cleared_after_setting(&mut self, e: ExprId) -> Option<ExprId> {
        let Node::Bin(BinOp::Add, filled, by) = self.arena.node(e) else {
            return None;
        };
        let Node::Bin(BinOp::Or, value, fill) = self.arena.node(filled) else {
            return None;
        };
        let (by, fill) = (self.arena.as_constant(by)?, self.arena.as_constant(fill)?);
        let kept = self.arena.constant(!fill);
        let cleared = self.arena.bin(BinOp::And, value, kept);
        (by.wrapping_add(fill) & self.arena.mask() == 0 && self.proven_equal(e, cleared))
            .then_some(cleared)
    }

    fn with_one_outer_constant(&mut self, e: ExprId) -> Option<ExprId> {
        let constant_operand = |arena: &Arena, e| match arena.node(e) {
            Node::Bin(op, a, b) => Some((op, a, arena.as_constant(b)?)),
            _ => None,
        };
        let (_, masked, outside) = constant_operand(&self.arena, e)
            .filter(|(op, ..)| matches!(op, BinOp::Add | BinOp::Or | BinOp::Xor))?;
        let (op, flipped, kept) = constant_operand(&self.arena, masked)?;
        let (inner, value, flip) = constant_operand(&self.arena, flipped)?;
        if (op, inner) != (BinOp::And, BinOp::Xor) || outside & kept != 0 {
            return None;
        }
        let kept_bits = self.arena.constant(kept);
        let masked = self.arena.bin(BinOp::And, value, kept_bits);
        let outer = self.arena.constant(flip & kept | outside);
        Some(self.arena.bin(BinOp::Xor, masked, outer))
    }

    fn shortest_of(&mut self, e: ExprId) -> ExprId {
        let depth = self.arena.depth(e);
        let mut best = e;
        if let Some(joined) = self.with_one_outer_constant(e) {
            if self.proven_equal(e, joined) {
                best = self.shorter(Some(best), Some(joined)).unwrap_or(best);
            }
        }
        for (i, cut) in CUTS.into_iter().enumerate() {
            if i > 0 && CUTS[i - 1] >= depth || depth == 0 {
                break;
            }
            let known: Vec<ExprId> = self
                .postorder(e)
                .into_iter()
                .filter(|&inner| inner != e && self.survivors.contains(&inner))
                .collect();
            if known.len() >= MAX_ATOMS {
                break;
            }
            if let Some(spelled) = self.proven_spelling(e, cut, known) {
                best = self.shorter(Some(best), Some(spelled)).unwrap_or(best);
            }
        }
        best
    }

    fn proven_spelling(&mut self, e: ExprId, cut: u32, mut atoms: Vec<ExprId>) -> Option<ExprId> {
        let poly = self.poly(e, cut, &mut atoms)?;
        let mask = self.arena.mask();
        let poly = Poly { mask, ..poly };
        let mut sums = Vec::new();
        for i in 0..atoms.len() {
            if let Some(sum) = self.expanded_sum(atoms[i], &mut atoms) {
                sums.push((1 << i, sum));
            }
        }
        let mut problem = Problem {
            atoms: &atoms,
            solved: BTreeMap::new(),
        };
        let expanded = expand_sums(&poly, &sums);
        let reduced = poly.without_null_terms();
        let mut spelled = None;
        for form in std::iter::once(poly)
            .chain(reduced)
            .chain(forms_reading_sums(&expanded, &sums))
        {
            let other = self.spell(&mut problem, &form);
            spelled = self.shorter(spelled, other);
        }
        let spelled = spelled.filter(|&s| s != e)?;
        if self.printed_size(spelled) >= self.printed_size(e) {
            return None;
        }
        let known = atoms.len();
        let check = self.poly(spelled, UNCUT, &mut atoms)?;
        let check = expand_sums(&Poly { mask, ..check }, &sums);
        (atoms.len() == known && check.is_the_same_function_as(&expanded)).then_some(spelled)
    }

    fn expanded_sum(&mut self, atom: ExprId, atoms: &mut Vec<ExprId>) -> Option<Poly> {
        let Node::Bin(op, a, b) = self.arena.node(atom) else {
            return None;
        };
        if op.is_bitwise() || self.survivors.contains(&atom) {
            return None;
        }
        let mask = self.arena.mask();
        let known = atoms.len();
        let left = self.poly(a, UNCUT, atoms);
        let right = self.poly(b, UNCUT, atoms);
        if atoms.len() > known {
            atoms.truncate(known);
            return None;
        }
        let whole = match op {
            BinOp::Add => left?.plus(right?, mask),
            _ => left?.times(right?, mask)?,
        };
        Some(Poly { mask, ..whole })
    }

    fn spell(&mut self, problem: &mut Problem, poly: &Poly) -> Option<ExprId> {
        if let Some(known) = problem.solved.get(poly) {
            return *known;
        }
        self.spelling.left = self.spelling.left.checked_sub(1)?;
        let mask = self.arena.mask();
        let mut best = self.spell_sum(problem, poly);
        if !poly.products.is_empty() && poly.products.len() + poly.linear.len() <= MAX_TERMS {
            let factors: BTreeSet<AtomSet> = poly.products.keys().flatten().copied().collect();
            for factor in factors.into_iter().take(MAX_SPLITS) {
                for takes_linear in [true, false] {
                    let Some((inside, rest)) = split(poly, factor, takes_linear, mask) else {
                        continue;
                    };
                    let outer = of_monomials([(vec![factor], 1)], mask);
                    let spelled = self.spell_product(problem, &outer, &inside, &rest);
                    best = self.shorter(best, spelled);
                    if let Some((more, left)) = quotient(&rest, &inside)
                        .filter(|(more, left)| weight(left) + weight(more) < weight(&rest) + 1)
                    {
                        let outer = outer.plus(more, mask);
                        let spelled = self.spell_product(problem, &outer, &inside, &left);
                        best = self.shorter(best, spelled);
                    }
                }
            }
        }
        problem.solved.insert(poly.clone(), best);
        best
    }

    fn spell_product(
        &mut self,
        problem: &mut Problem,
        outer: &Poly,
        inside: &Poly,
        rest: &Poly,
    ) -> Option<ExprId> {
        let mask = self.arena.mask();
        let rest = self.spell(problem, rest)?;
        let (items, constant) = self.addends(rest);
        let left = self.either_sign(problem, outer)?;
        let right = self.either_sign(problem, inside)?;
        let mut best = None;
        for a in left {
            for b in right {
                let value = self.arena.bin(BinOp::Mul, a.value, b.value);
                let mut items = items.clone();
                items.push(Item {
                    coef: a.coef.wrapping_mul(b.coef) & mask,
                    value,
                });
                let joined = self.join(items, constant);
                best = self.shorter(best, Some(joined));
            }
        }
        best
    }

    fn either_sign(&mut self, problem: &mut Problem, poly: &Poly) -> Option<[Item; 2]> {
        let mask = self.arena.mask();
        let plain = self.spell(problem, poly)?;
        let negated = self.spell(problem, &poly.clone().times_constant(mask, mask))?;
        let mut opposite = self.item(negated);
        opposite.coef = opposite.coef.wrapping_neg() & mask;
        Some([self.item(plain), opposite])
    }

    fn item(&mut self, e: ExprId) -> Item {
        let whole = Item { coef: 1, value: e };
        let Node::Bin(BinOp::Mul, a, b) = self.arena.node(e) else {
            return whole;
        };
        if self.survivors.contains(&e) {
            return whole;
        }
        if let Some(coef) = self.arena.as_constant(b) {
            return Item { coef, value: a };
        }
        let mask = self.arena.mask();
        let mut coef = 1u64;
        let [a, b] = [a, b].map(|factor| match self.negated_sum(factor) {
            Some(opposite) => {
                coef = coef.wrapping_neg() & mask;
                opposite
            }
            None => factor,
        });
        let value = self.arena.bin(BinOp::Mul, a, b);
        Item { coef, value }
    }

    fn negated_sum(&mut self, e: ExprId) -> Option<ExprId> {
        if self.survivors.contains(&e) || !matches!(self.arena.node(e), Node::Bin(BinOp::Add, ..)) {
            return None;
        }
        let mask = self.arena.mask();
        let (mut items, constant) = self.addends(e);
        for item in &mut items {
            item.coef = item.coef.wrapping_neg() & mask;
        }
        let opposite = self.sum(&items, constant.wrapping_neg() & mask);
        (self.printed_size(opposite) < self.printed_size(e)).then_some(opposite)
    }

    fn addends(&mut self, e: ExprId) -> (Vec<Item>, u64) {
        let mut items = Vec::new();
        let mut constant = 0u64;
        let mut pending = vec![e];
        while let Some(e) = pending.pop() {
            match self.arena.node(e) {
                Node::Const(c) => constant = constant.wrapping_add(c) & self.arena.mask(),
                Node::Bin(BinOp::Add, a, b) if !self.survivors.contains(&e) => {
                    pending.extend([b, a])
                }
                _ => items.push(self.item(e)),
            }
        }
        (items, constant)
    }

    fn complement(&mut self, e: ExprId) -> ExprId {
        if let Some(&known) = self.spelling.complements.get(&e) {
            return known;
        }
        let plain = self.arena.not(e);
        let mask = self.arena.mask();
        let is_sum = matches!(self.arena.node(e), Node::Bin(BinOp::Add | BinOp::Mul, ..));
        let out = if is_sum && !self.survivors.contains(&e) {
            let (mut items, constant) = self.addends(e);
            for item in &mut items {
                item.coef = item.coef.wrapping_neg() & mask;
            }
            let sum = self.sum(&items, !constant & mask);
            self.shorter(Some(plain), Some(sum)).unwrap_or(plain)
        } else {
            plain
        };
        self.spelling.complements.insert(e, out);
        out
    }

    fn sum(&mut self, items: &[Item], constant: u64) -> ExprId {
        let full = self.arena.mask();
        let (minus, plus): (Vec<Item>, Vec<Item>) =
            items.iter().partition(|item| item.coef == full);
        let constant_leads = plus.is_empty() && constant != 0;
        let constant = self.arena.constant(constant);
        let mut out = constant_leads.then_some(constant);
        for item in plus.into_iter().chain(minus) {
            let value = self.arena.scaled(item.value, item.coef);
            out = Some(match out {
                Some(sum) => self.arena.bin(BinOp::Add, sum, value),
                None => value,
            });
        }
        match out {
            Some(sum) if constant_leads => sum,
            Some(sum) => self.arena.bin(BinOp::Add, sum, constant),
            None => constant,
        }
    }

    fn join(&mut self, items: Vec<Item>, constant: u64) -> ExprId {
        let full = self.arena.mask();
        let mut merged: Vec<Item> = Vec::new();
        for item in items {
            match merged.iter_mut().find(|known| known.value == item.value) {
                Some(known) => known.coef = known.coef.wrapping_add(item.coef) & full,
                None => merged.push(item),
            }
        }
        merged.retain(|item| item.coef != 0);
        let mut best = self.absorbed(&merged, constant);
        let sizes: BTreeSet<u64> = merged
            .iter()
            .map(|item| magnitude(item.coef, full))
            .filter(|&size| size != 1)
            .collect();
        for size in sizes {
            let (alike, mut rest): (Vec<Item>, Vec<Item>) = merged
                .iter()
                .partition(|item| magnitude(item.coef, full) == size);
            if alike.len() < 2 {
                continue;
            }
            for sign in [1, full] {
                let signs: Vec<Item> = alike
                    .iter()
                    .map(|item| Item {
                        coef: if item.coef == size {
                            sign
                        } else {
                            sign.wrapping_neg() & full
                        },
                        value: item.value,
                    })
                    .collect();
                let coef = size.wrapping_mul(sign) & full;
                for inside in [0, 1, full] {
                    let outside = constant.wrapping_sub(coef.wrapping_mul(inside)) & full;
                    if inside != 0 && outside != 0 {
                        continue;
                    }
                    let value = self.absorbed(&signs, inside);
                    let mut item = self.item(value);
                    item.coef = item.coef.wrapping_mul(coef) & full;
                    rest.push(item);
                    let whole = self.absorbed(&rest, outside);
                    rest.pop();
                    best = self.shorter(Some(best), Some(whole)).unwrap_or(best);
                }
            }
        }
        best
    }

    fn absorbed(&mut self, items: &[Item], constant: u64) -> ExprId {
        let full = self.arena.mask();
        let mut best = self.sum(items, constant);
        if constant == 0 || self.spelling.keeps_added && !is_negative(constant, full) {
            return best;
        }
        let flippable = items.len().min(MAX_FLIPPED);
        for chosen in 1u32..1 << flippable {
            let is_chosen = |i: usize| i < flippable && chosen >> i & 1 == 1;
            let total = items
                .iter()
                .enumerate()
                .filter(|&(i, _)| is_chosen(i))
                .fold(0u64, |sum, (_, item)| sum.wrapping_add(item.coef));
            if total & full != constant {
                continue;
            }
            let mut flipped = items.to_vec();
            for (_, item) in flipped
                .iter_mut()
                .enumerate()
                .filter(|&(i, _)| is_chosen(i))
            {
                item.coef = item.coef.wrapping_neg() & full;
                item.value = self.complement(item.value);
            }
            let other = self.sum(&flipped, 0);
            best = self.shorter(Some(best), Some(other)).unwrap_or(best);
        }
        if magnitude(constant, full) != 1 {
            return best;
        }
        for (i, item) in items.iter().enumerate() {
            let ratio = item.coef.wrapping_mul(constant) & full;
            let twice = ratio == 2;
            let value = self.arena.scaled(item.value, ratio);
            let mut flipped = items.to_vec();
            flipped[i] = Item {
                coef: constant.wrapping_neg() & full,
                value: self.complement(value),
            };
            let other = self.sum(&flipped, 0);
            best = self.shorter(Some(best), Some(other)).unwrap_or(best);
            if twice {
                flipped[i].value = self.complement(item.value);
                flipped.push(Item {
                    coef: constant,
                    value: item.value,
                });
                let other = self.sum(&flipped, 0);
                best = self.shorter(Some(best), Some(other)).unwrap_or(best);
            }
        }
        best
    }

    fn spell_sum(&mut self, problem: &Problem, poly: &Poly) -> Option<ExprId> {
        let full = self.arena.mask();
        let mut fixed = Vec::new();
        for (factors, &coef) in &poly.products {
            let mut value = self.arena.constant(1);
            for &set in factors {
                let factor = self.conjunction(set, problem.atoms);
                value = self.arena.bin(BinOp::Mul, value, factor);
            }
            let mut item = self.item(value);
            item.coef = item.coef.wrapping_mul(coef) & full;
            fixed.push(item);
        }
        let mut masked = Poly {
            mask: full,
            ..Poly::default()
        };
        let mut choices: Vec<Vec<Vec<Item>>> = Vec::new();
        for component in components(poly) {
            let sets: Vec<(AtomSet, &Vec<u64>)> = poly
                .linear
                .iter()
                .filter(|(&set, _)| set & component != 0)
                .map(|(&set, coefs)| (set, coefs))
                .collect();
            let uniform: Option<Vec<(AtomSet, u64)>> = sets
                .iter()
                .map(|&(set, coefs)| Some((set, uniform_coefficient(coefs, full)?)))
                .collect();
            match uniform {
                Some(uniform) => {
                    let found =
                        self.linear_choices(problem.atoms, component, &uniform, poly.constant)?;
                    choices.push(found);
                }
                None => masked
                    .linear
                    .extend(sets.into_iter().map(|(set, coefs)| (set, coefs.clone()))),
            }
        }
        let mut starts = vec![(fixed, poly.constant)];
        if !masked.linear.is_empty() {
            let mut with = Vec::new();
            for inside in BTreeSet::from([0, poly.constant]) {
                masked.constant = inside;
                let spelled = self.spell_poly(&masked, problem.atoms)?;
                let (items, constant) = self.addends(spelled);
                let outside = poly.constant.wrapping_sub(inside).wrapping_add(constant) & full;
                with.push(([starts[0].0.clone(), items].concat(), outside));
            }
            starts = with;
        }
        for found in choices {
            starts = starts
                .into_iter()
                .flat_map(|(items, constant)| {
                    found
                        .iter()
                        .map(|more| ([&items[..], &more[..]].concat(), constant))
                        .collect::<Vec<_>>()
                })
                .take(MAX_CHOICES * MAX_CHOICES)
                .collect();
        }
        let mut best = None;
        for (items, constant) in starts {
            let joined = self.join(items, constant);
            best = self.shorter(best, Some(joined));
        }
        best
    }

    fn formulas_of(&mut self, atoms: &[ExprId]) -> Rc<Formulas> {
        let mut key = [0; 2 * MAX_MEMBERS];
        for (i, &atom) in atoms.iter().enumerate() {
            let complement = self.complement(atom);
            key[2 * i] = self.printed_size(atom).min(MAX_LITERAL);
            key[2 * i + 1] = self.printed_size(complement).min(MAX_LITERAL + 1);
        }
        Rc::clone(
            self.spelling
                .formulas
                .entry(key)
                .or_insert_with(|| Rc::new(Formulas::of(atoms.len(), &key))),
        )
    }

    fn linear_choices(
        &mut self,
        atoms: &[ExprId],
        component: AtomSet,
        sets: &[(AtomSet, u64)],
        constant: u64,
    ) -> Option<Vec<Vec<Item>>> {
        let full = self.arena.mask();
        let members = members_of(component);
        if members.len() > MAX_MEMBERS {
            return None;
        }
        let local: Vec<ExprId> = members.iter().map(|&m| atoms[m]).collect();
        let formulas = self.formulas_of(&local);
        let values: Vec<u64> = (0..1usize << members.len())
            .map(|row| {
                let present = members
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| row >> i & 1 == 1)
                    .fold(0, |set: AtomSet, (_, &m)| set | 1 << m);
                sets.iter()
                    .filter(|&&(set, _)| set & present == set)
                    .fold(0u64, |v, &(_, c)| v.wrapping_add(c))
                    & full
            })
            .collect();
        let every = ((1u32 << values.len()) - 1) as u16;
        let cost = |terms: &[Scaled]| {
            let plain: u32 = terms
                .iter()
                .map(|&(coef, table)| {
                    1 + formulas.size(table) + 2 * u32::from(magnitude(coef, full) != 1)
                })
                .sum();
            let absorbs = terms
                .iter()
                .filter(|&&(coef, _)| constant != 0 && coef == constant)
                .map(|&(_, table)| {
                    2 + formulas.size(table)
                        - formulas.size(!table & every).min(2 + formulas.size(table))
                })
                .max();
            plain - absorbs.unwrap_or(0).min(plain)
        };
        let mut found: Vec<(u32, Vec<Scaled>)> = decompositions(&values, full, members.len())
            .into_iter()
            .map(|terms| (cost(&terms), terms))
            .collect();
        found.sort();
        found.dedup();
        found.truncate(MAX_CHOICES);
        let mut out = Vec::new();
        for (_, terms) in found {
            let mut items = Vec::new();
            for (coef, table) in terms {
                let value = self.of_table(&formulas, table, &local);
                let complement = self.of_table(&formulas, !table & every, &local);
                self.spelling.complements.insert(value, complement);
                items.push(Item { coef, value });
            }
            out.push(items);
        }
        Some(out)
    }

    fn of_table(&mut self, formulas: &Formulas, table: u16, atoms: &[ExprId]) -> ExprId {
        let every = ((1u32 << (1 << atoms.len())) - 1) as u16;
        if table == 0 || table == every {
            let value = if table == 0 { 0 } else { u64::MAX };
            return self.arena.constant(value);
        }
        if let Some((i, complemented)) = literal(atoms.len(), table) {
            return if complemented {
                self.complement(atoms[i])
            } else {
                atoms[i]
            };
        }
        match formulas.step(table) {
            Some((op, a, b)) => {
                let a = self.of_table(formulas, a, atoms);
                let b = self.of_table(formulas, b, atoms);
                self.arena.bin(op, a, b)
            }
            None => {
                let inner = self.of_table(formulas, !table & every, atoms);
                self.arena.not(inner)
            }
        }
    }
}

fn split(poly: &Poly, factor: AtomSet, takes_linear: bool, mask: u64) -> Option<(Poly, Poly)> {
    let mut inside = Vec::new();
    let mut rest = Poly {
        constant: poly.constant,
        linear: poly.linear.clone(),
        products: BTreeMap::new(),
        mask,
    };
    for (factors, &coef) in &poly.products {
        match without(factors, &[factor]) {
            Some(kept) => inside.push((kept, coef)),
            None => {
                rest.products.insert(factors.clone(), coef);
            }
        }
    }
    let linear = poly
        .linear
        .get(&factor)
        .and_then(|coefs| uniform_coefficient(coefs, mask));
    match linear {
        Some(coef) if takes_linear => {
            rest.linear.remove(&factor);
            inside.push((Vec::new(), coef));
        }
        None if !takes_linear => return None,
        _ => {}
    }
    (inside.len() > 1).then(|| (of_monomials(inside, mask), rest))
}

fn decompositions(values: &[u64], full: u64, members: usize) -> Vec<Vec<Scaled>> {
    let mut basis = values.to_vec();
    moebius(&mut basis);
    let mut out = vec![basis
        .iter()
        .enumerate()
        .skip(1)
        .map(|(set, c)| (c & full, table_where(values, |row, _| row & set == set)))
        .filter(|&(c, _)| c != 0)
        .collect::<Vec<_>>()];
    out.extend(up_to_two_terms(values, full));
    for i in (0..members).filter(|&i| values[1 << i] != 0) {
        let coef = values[1 << i];
        let holds = |row: usize| row >> i & 1 == 1;
        let rest: Vec<u64> = values
            .iter()
            .enumerate()
            .map(|(row, v)| v.wrapping_sub(if holds(row) { coef } else { 0 }) & full)
            .collect();
        for mut terms in up_to_two_terms(&rest, full) {
            terms.push((coef, table_where(values, |row, _| holds(row))));
            out.push(terms);
        }
    }
    out
}

fn up_to_two_terms(values: &[u64], full: u64) -> Vec<Vec<Scaled>> {
    let levels: BTreeSet<u64> = values.iter().copied().filter(|&v| v != 0).collect();
    let mut out = Vec::new();
    match levels.len() {
        0 => return vec![Vec::new()],
        1 => out.extend(
            levels
                .iter()
                .map(|&coef| vec![(coef, table_where(values, |_, v| v != 0))]),
        ),
        n if n > MAX_LEVELS => return out,
        _ => {}
    }
    let mut coefs = levels.clone();
    for &u in &levels {
        coefs.extend(
            levels
                .iter()
                .map(|&v| u.wrapping_sub(v) & full)
                .filter(|&d| d != 0),
        );
    }
    let coefs: Vec<u64> = coefs.into_iter().collect();
    for (i, &first) in coefs.iter().enumerate() {
        for &second in &coefs[i..] {
            out.extend(
                pairs(values, full, first, second)
                    .into_iter()
                    .filter(|&(s, t)| s != 0 && t != 0)
                    .map(|(s, t)| vec![(first, s), (second, t)]),
            );
        }
    }
    out
}
