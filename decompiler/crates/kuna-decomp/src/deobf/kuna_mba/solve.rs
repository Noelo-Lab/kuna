use super::expr::{BinOp, ExprId};
use super::formula::{full_table, table_ops, table_reads, Spelling, MAX_MEMBERS};
use super::normal::{moebius, AtomSet, Poly};
use super::{Algebra, Method};

const MAX_CLASSES: usize = 8;
const MAX_FLIPPED_TERMS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Scaled {
    coef: u64,
    table: u16,
}

#[derive(Clone, Debug)]
struct Term {
    coef: u64,
    members: Vec<usize>,
    table: u16,
    mask: u64,
    flip: u64,
    set: u64,
    flip_outside: u64,
}

struct Class {
    mask: u64,
    coefs: Vec<u64>,
}

struct Part {
    members: Vec<usize>,
    mask: u64,
    spellings: Vec<Vec<Scaled>>,
}

#[derive(Clone)]
pub(super) struct Sum {
    terms: Vec<Term>,
    constant: u64,
}

pub(super) fn table_where(values: &[u64], mut keep: impl FnMut(usize, u64) -> bool) -> u16 {
    values
        .iter()
        .enumerate()
        .filter(|&(row, &v)| keep(row, v))
        .fold(0, |table, (row, _)| table | 1 << row)
}

fn cost_of(members: usize, terms: &[Scaled]) -> u32 {
    terms
        .iter()
        .map(|t| 1 + table_ops(members, t.table) + u32::from(t.coef != 1))
        .sum()
}

pub(super) fn pairs(values: &[u64], modulus: u64, first: u64, second: u64) -> Vec<(u16, u16)> {
    let mut partial = vec![(0u16, 0u16)];
    for (row, &value) in values.iter().enumerate().skip(1) {
        let choices: Vec<(u16, u16)> = [(0, 0), (1, 0), (0, 1), (1, 1)]
            .into_iter()
            .filter(|&(a, b)| {
                u64::from(a)
                    .wrapping_mul(first)
                    .wrapping_add(u64::from(b).wrapping_mul(second))
                    & modulus
                    == value
            })
            .collect();
        partial = partial
            .iter()
            .flat_map(|&(s, t)| {
                choices
                    .iter()
                    .map(move |&(a, b)| (s | a << row, t | b << row))
            })
            .collect();
    }
    partial
}

fn one_or_two_terms(values: &[u64], modulus: u64, members: usize) -> Option<Vec<Scaled>> {
    let mut levels: Vec<u64> = values.iter().copied().filter(|&v| v != 0).collect();
    levels.sort_unstable();
    levels.dedup();
    match levels[..] {
        [] => return Some(Vec::new()),
        [coef] => {
            return Some(vec![Scaled {
                coef,
                table: table_where(values, |_, v| v != 0),
            }])
        }
        [_, _] | [_, _, _] => {}
        _ => return None,
    }
    let differences = levels
        .iter()
        .flat_map(|&u| levels.iter().map(move |&v| u.wrapping_sub(v) & modulus))
        .filter(|&d| d != 0);
    let mut coefs: Vec<u64> = levels.iter().copied().chain(differences).collect();
    coefs.sort_unstable();
    coefs.dedup();
    let mut best: Option<Vec<Scaled>> = None;
    for (i, &first) in coefs.iter().enumerate() {
        for &second in &coefs[i..] {
            for (s, t) in pairs(values, modulus, first, second) {
                let terms = vec![
                    Scaled {
                        coef: first,
                        table: s,
                    },
                    Scaled {
                        coef: second,
                        table: t,
                    },
                ];
                if s != 0
                    && t != 0
                    && best
                        .as_ref()
                        .is_none_or(|b| cost_of(members, &terms) < cost_of(members, b))
                {
                    best = Some(terms);
                }
            }
        }
    }
    best
}

fn decompositions(values: &[u64], modulus: u64, members: usize) -> Vec<Vec<Scaled>> {
    let mut basis = values.to_vec();
    moebius(&mut basis);
    let conjunctions: Vec<Scaled> = basis
        .iter()
        .enumerate()
        .skip(1)
        .map(|(set, c)| Scaled {
            coef: c & modulus,
            table: table_where(values, |row, _| row & set == set),
        })
        .filter(|t| t.coef != 0)
        .collect();
    let peeled = (0..members)
        .filter(|i| values[1 << i] != 0)
        .filter_map(|i| {
            let coef = values[1 << i];
            let rest: Vec<u64> = values
                .iter()
                .enumerate()
                .map(|(row, v)| {
                    if row >> i & 1 == 1 {
                        v.wrapping_sub(coef) & modulus
                    } else {
                        *v
                    }
                })
                .collect();
            let mut terms = one_or_two_terms(&rest, modulus, members)?;
            terms.push(Scaled {
                coef,
                table: table_where(values, |row, _| row >> i & 1 == 1),
            });
            Some(terms)
        });
    let mut spellings = vec![conjunctions];
    spellings.extend(one_or_two_terms(values, modulus, members));
    spellings.extend(peeled);
    spellings.sort_by_key(|terms| cost_of(members, terms));
    spellings
}

pub(super) fn components(poly: &Poly) -> Vec<AtomSet> {
    let mut out: Vec<AtomSet> = Vec::new();
    for &set in poly.linear.keys() {
        let (touching, mut apart): (Vec<AtomSet>, Vec<AtomSet>) =
            out.into_iter().partition(|c| c & set != 0);
        apart.push(touching.into_iter().fold(set, |all, c| all | c));
        out = apart;
    }
    out.sort_by_key(|c| c.trailing_zeros());
    out
}

pub(super) fn members_of(set: AtomSet) -> Vec<usize> {
    (0..AtomSet::BITS as usize)
        .filter(|i| set >> i & 1 == 1)
        .collect()
}

fn classes(sets: &[(AtomSet, &Vec<u64>)], full: u64) -> Option<Vec<Class>> {
    let mut out: Vec<Class> = Vec::new();
    for b in 0..full.count_ones() as usize {
        let here: Vec<u64> = sets.iter().map(|(_, coefs)| coefs[b]).collect();
        let joined = out.iter().position(|class| {
            class
                .coefs
                .iter()
                .zip(&here)
                .all(|(t, &c)| t & (full >> b) == c)
        });
        match joined {
            Some(i) => out[i].mask |= 1 << b,
            None if here.iter().all(|&c| c == 0) => {}
            None if out.len() == MAX_CLASSES => return None,
            None => out.push(Class {
                mask: 1 << b,
                coefs: here,
            }),
        }
    }
    Some(out)
}

impl Term {
    fn is_complemented(&self) -> bool {
        self.flip == self.mask && self.flip_outside == 0
    }

    fn cost(&self, full: u64) -> u32 {
        let members = self.members.len();
        let body = if self.is_complemented() {
            table_ops(members, !self.table & full_table(members))
        } else {
            table_ops(members, self.table) + u32::from(self.flip != 0)
        };
        body + u32::from(self.mask | self.set != full)
            + u32::from(self.set != 0)
            + u32::from(self.coef != 1)
    }

    fn operands(&self, full: u64) -> u32 {
        let members = self.members.len();
        let (table, flips) = if self.is_complemented() {
            (!self.table & full_table(members), 0)
        } else {
            (self.table, u32::from(self.flip != 0))
        };
        let complements_one_member =
            table_ops(members, table) == 1 && table_reads(members, table) == 1;
        table_reads(members, table)
            + u32::from(complements_one_member)
            + flips
            + u32::from(self.mask | self.set != full)
            + u32::from(self.set != 0)
            + u32::from(self.coef != 1 && self.coef != full)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ties {
    KeepTheFirst,
    TakeFewestOperands,
}

impl Sum {
    pub(super) fn bytes(&self) -> usize {
        let members: usize = self
            .terms
            .iter()
            .map(|t| std::mem::size_of_val(&t.members[..]))
            .sum();
        std::mem::size_of::<Self>() + std::mem::size_of_val(&self.terms[..]) + members
    }

    fn cost(&self, full: u64, ties: Ties) -> (u32, u32) {
        let constants = u32::from(self.constant != 0);
        let joins = self.terms.len() as u32 + constants;
        let operations =
            self.terms.iter().map(|t| t.cost(full)).sum::<u32>() + joins.saturating_sub(1);
        let operands = match ties {
            Ties::KeepTheFirst => 0,
            Ties::TakeFewestOperands => {
                self.terms.iter().map(|t| t.operands(full)).sum::<u32>() + constants
            }
        };
        (operations, operands)
    }

    fn push(&mut self, new: Term, full: u64) {
        let lowest = new.mask & new.mask.wrapping_neg();
        let agrees = |coef: u64| coef.wrapping_sub(new.coef).wrapping_mul(lowest) & full == 0;
        let twin = self.terms.iter_mut().find(|t| {
            t.members == new.members
                && t.table == new.table
                && t.mask & new.mask == 0
                && (agrees(t.coef) || agrees(t.coef.wrapping_neg()))
        });
        let Some(twin) = twin else {
            self.terms.push(new);
            return;
        };
        twin.mask |= new.mask;
        if !agrees(twin.coef) {
            twin.flip |= new.mask;
            self.constant = self.constant.wrapping_sub(twin.coef.wrapping_mul(new.mask)) & full;
        }
    }

    fn drop_idle_bits(&mut self, full: u64) {
        for term in &mut self.terms {
            let live = full >> term.coef.trailing_zeros();
            term.mask &= live;
            term.flip &= live;
            let outside = !term.mask & full;
            if term.coef.wrapping_mul(outside & outside.wrapping_neg()) & full == 0 {
                term.mask = full;
            }
            let modulus = full >> term.mask.trailing_zeros();
            if term.coef > (modulus >> 1) + 1 {
                term.coef |= full & !modulus;
            }
        }
    }

    fn complement_term(&mut self, i: usize, full: u64) {
        let term = &mut self.terms[i];
        self.constant = self
            .constant
            .wrapping_add(term.coef.wrapping_mul(term.mask))
            & full;
        term.coef = term.coef.wrapping_neg() & full;
        term.flip ^= term.mask;
    }

    fn absorb_constant(&mut self, full: u64) {
        let constant = self.constant;
        let fits = |t: &&mut Term| {
            t.mask != full && t.coef.wrapping_mul(!t.mask & full) & full == constant
        };
        if constant == 0 {
            return;
        }
        if let Some(term) = self.terms.iter_mut().find(fits) {
            term.set = !term.mask & full;
            self.constant = 0;
            return;
        }
        let flips_beside_it = |t: &&mut Term| t.coef == 1 && t.flip != 0 && t.mask & constant == 0;
        if let Some(term) = self.terms.iter_mut().find(flips_beside_it) {
            term.flip_outside = constant;
            self.constant = 0;
        }
    }

    fn cancel_top_bits(&mut self, full: u64) {
        let top = full & !(full >> 1);
        if self.constant & top == 0 {
            return;
        }
        let flips_it_too =
            |t: &&mut Term| t.coef & 1 == 1 && t.mask & t.flip & top != 0 && t.flip != t.mask;
        if let Some(term) = self.terms.iter_mut().find(flips_it_too) {
            term.flip ^= top;
            self.constant ^= top;
        }
    }

    fn cheapest_form(self, full: u64, ties: Ties) -> Self {
        let flippable = self.terms.len().min(MAX_FLIPPED_TERMS);
        let forms = (0..1u32 << flippable).map(|flips| {
            let mut form = self.clone();
            for i in (0..flippable).filter(|i| flips >> i & 1 == 1) {
                form.complement_term(i, full);
            }
            form.absorb_constant(full);
            form.cancel_top_bits(full);
            form
        });
        forms
            .min_by_key(|form| form.cost(full, ties))
            .unwrap_or(self)
    }
}

impl Algebra {
    pub(super) fn solve(&mut self, poly: &Poly, atoms: &[ExprId]) -> Option<ExprId> {
        let spelled = self.spell_poly(poly, atoms);
        let reduced = (self.method != Method::Unreduced)
            .then(|| poly.without_null_terms())
            .flatten()
            .and_then(|reduced| self.spell_poly(&reduced, atoms));
        spelled
            .into_iter()
            .chain(reduced)
            .min_by_key(|&e| self.arena.size(e))
    }

    pub(super) fn spell_poly(&mut self, poly: &Poly, atoms: &[ExprId]) -> Option<ExprId> {
        let full = self.arena.mask();
        let ties = match self.method {
            Method::Full => Ties::TakeFewestOperands,
            _ => Ties::KeepTheFirst,
        };
        let sum = self.plans.of(poly, full, ties, Self::plan)?;
        let is_one_formula_of_two = poly.constant == 0
            && poly.products.is_empty()
            && matches!(&sum.terms[..], [term] if term.coef == 1 && term.members.len() <= 2);
        let spelling = if is_one_formula_of_two {
            Spelling::FirstFound
        } else {
            Spelling::FewestReads
        };
        let mut out: Option<ExprId> = None;
        for term in &sum.terms {
            let value = self.build_term(term, atoms, full, spelling);
            out = Some(self.add(out, value));
        }
        for (factors, &coef) in &poly.products {
            let mut value: Option<ExprId> = None;
            for &set in factors {
                let factor = self.conjunction(set, atoms);
                value = Some(match value {
                    Some(v) => self.arena.bin(BinOp::Mul, v, factor),
                    None => factor,
                });
            }
            let value = self.arena.scaled(value?, coef);
            out = Some(self.add(out, value));
        }
        let constant = self.arena.constant(sum.constant);
        Some(self.add(out, constant))
    }

    fn plan(poly: &Poly, full: u64, ties: Ties) -> Option<Sum> {
        let parts = Self::parts(poly, full)?;
        let choices = match poly.constant {
            0 => 1,
            _ => parts.iter().map(|p| p.spellings.len()).max().unwrap_or(1),
        };
        (0..choices)
            .map(|choice| {
                let mut sum = Self::sum_of(&parts, choice, poly.constant, full);
                sum = sum.cheapest_form(full, ties);
                sum.terms.sort_by_key(|t| t.coef != 1);
                sum
            })
            .min_by_key(|sum| sum.cost(full, ties))
    }

    fn sum_of(parts: &[Part], choice: usize, constant: u64, full: u64) -> Sum {
        let mut sum = Sum {
            terms: Vec::new(),
            constant,
        };
        for part in parts {
            for &Scaled { coef, table } in &part.spellings[choice.min(part.spellings.len() - 1)] {
                sum.push(
                    Term {
                        coef,
                        members: part.members.clone(),
                        table,
                        mask: part.mask,
                        flip: 0,
                        set: 0,
                        flip_outside: 0,
                    },
                    full,
                );
            }
        }
        sum.drop_idle_bits(full);
        sum
    }

    fn parts(poly: &Poly, full: u64) -> Option<Vec<Part>> {
        let mut parts = Vec::new();
        for component in components(poly) {
            let sets: Vec<(AtomSet, &Vec<u64>)> = poly
                .linear
                .iter()
                .filter(|(&set, _)| set & component != 0)
                .map(|(&set, coefs)| (set, coefs))
                .collect();
            if component.count_ones() as usize <= MAX_MEMBERS {
                Self::solve_component(&sets, component, full, &mut parts)?;
            } else {
                for single in sets.chunks(1) {
                    let set = single[0].0;
                    if set.count_ones() as usize > MAX_MEMBERS {
                        return None;
                    }
                    Self::solve_component(single, set, full, &mut parts)?;
                }
            }
        }
        Some(parts)
    }

    fn solve_component(
        sets: &[(AtomSet, &Vec<u64>)],
        component: AtomSet,
        full: u64,
        parts: &mut Vec<Part>,
    ) -> Option<()> {
        let members = members_of(component);
        for class in classes(sets, full)? {
            let modulus = full >> class.mask.trailing_zeros();
            let values: Vec<u64> = (0..1usize << members.len())
                .map(|row| {
                    let present = members
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| row >> i & 1 == 1)
                        .fold(0, |s, (_, &m)| s | 1 << m);
                    let inside = sets
                        .iter()
                        .zip(&class.coefs)
                        .filter(|((set, _), _)| set & present == *set);
                    inside.fold(0u64, |v, (_, &c)| v.wrapping_add(c)) & modulus
                })
                .collect();
            parts.push(Part {
                members: members.clone(),
                mask: class.mask,
                spellings: decompositions(&values, modulus, members.len()),
            });
        }
        Some(())
    }

    fn add(&mut self, sum: Option<ExprId>, value: ExprId) -> ExprId {
        match sum {
            Some(sum) => self.arena.bin(BinOp::Add, sum, value),
            None => value,
        }
    }

    pub(super) fn conjunction(&mut self, set: AtomSet, atoms: &[ExprId]) -> ExprId {
        let every = self.arena.constant(u64::MAX);
        members_of(set)
            .into_iter()
            .fold(every, |all, i| self.arena.bin(BinOp::And, all, atoms[i]))
    }

    fn build_term(
        &mut self,
        term: &Term,
        atoms: &[ExprId],
        full: u64,
        spelling: Spelling,
    ) -> ExprId {
        let members = term.members.len();
        let complemented = term.is_complemented();
        let table = if complemented {
            !term.table & full_table(members)
        } else {
            term.table
        };
        let mut value = self.build_formula(spelling, table, &term.members, atoms);
        let mut combine = |op: BinOp, constant: u64| {
            let constant = self.arena.constant(constant);
            value = self.arena.bin(op, value, constant);
        };
        if term.flip_outside != 0 {
            combine(BinOp::And, term.mask);
            combine(BinOp::Xor, term.flip | term.flip_outside);
            return value;
        }
        if !complemented {
            combine(BinOp::Xor, term.flip);
        }
        if term.mask | term.set != full {
            combine(BinOp::And, term.mask);
        }
        combine(BinOp::Or, term.set);
        combine(BinOp::Mul, term.coef);
        value
    }
}
