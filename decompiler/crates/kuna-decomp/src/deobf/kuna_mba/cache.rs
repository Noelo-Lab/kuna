use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::rc::Rc;

use super::expr::{Arena, ExprId, Node, Shape};
use super::normal::{Poly, Relation};
use super::solve::{Sum, Ties};
use super::{Algebra, Method};

const ANSWER_BYTES: usize = 32 << 20;
const PLAN_BYTES: usize = 32 << 20;

struct Bounded<K, V> {
    entries: BTreeMap<K, V>,
    bytes: usize,
    limit: usize,
}

impl<K: Ord, V> Bounded<K, V> {
    fn new(limit: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            bytes: 0,
            limit,
        }
    }

    fn get(&self, key: &K) -> Option<&V> {
        self.entries.get(key)
    }

    fn insert(&mut self, key: K, value: V, heap_bytes: usize) {
        let bytes = mem::size_of::<(K, V)>() + heap_bytes;
        if bytes > self.limit {
            return;
        }
        if self.bytes + bytes > self.limit {
            self.entries.clear();
            self.bytes = 0;
        }
        self.bytes += bytes;
        self.entries.insert(key, value);
    }
}

pub(super) struct Plans(Bounded<Poly, (u64, Ties, Option<Rc<Sum>>)>);

impl Default for Plans {
    fn default() -> Self {
        Self(Bounded::new(PLAN_BYTES))
    }
}

impl Plans {
    pub(super) fn of(
        &mut self,
        poly: &Poly,
        full: u64,
        ties: Ties,
        plan: impl FnOnce(&Poly, u64, Ties) -> Option<Sum>,
    ) -> Option<Rc<Sum>> {
        let known = self.0.get(poly);
        if let Some((_, _, known)) = known.filter(|known| (known.0, known.1) == (full, ties)) {
            return known.clone();
        }
        let sum = plan(poly, full, ties).map(Rc::new);
        let heap_bytes = bytes_owned_by(poly) + sum.as_ref().map_or(0, |sum| sum.bytes());
        self.0
            .insert(poly.clone(), (full, ties, sum.clone()), heap_bytes);
        sum
    }
}

fn bytes_owned_by(poly: &Poly) -> usize {
    let linear = poly
        .linear
        .values()
        .map(|coefs| mem::size_of::<(u16, Vec<u64>)>() + mem::size_of_val(&coefs[..]));
    let products = poly
        .products
        .keys()
        .map(|sets| mem::size_of::<(Vec<u16>, u64)>() + mem::size_of_val(&sets[..]));
    linear.chain(products).sum()
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Question {
    arena: Shape,
    root: ExprId,
    survivors: BTreeSet<ExprId>,
    proofs: BTreeMap<(ExprId, ExprId, Relation), bool>,
    fuel: u32,
    pushes_shifts: bool,
    method: Method,
    keeps_opaque_predicates: bool,
}

impl Question {
    fn of(algebra: &Algebra, root: ExprId) -> Self {
        let Algebra {
            arena,
            proofs,
            survivors,
            fuel,
            plans: _,
            bit_maps: _,
            respellings: _,
            joins: _,
            pushes_shifts,
            method,
            keeps_opaque_predicates,
            splits_masked_values: _,
            effort: _,
            spelling: _,
        } = algebra;
        Self {
            arena: arena.shape(),
            root,
            survivors: survivors.clone(),
            proofs: proofs.clone(),
            fuel: *fuel,
            pushes_shifts: *pushes_shifts,
            method: *method,
            keeps_opaque_predicates: *keeps_opaque_predicates,
        }
    }

    fn restore_budget_of(&self, algebra: &mut Algebra) {
        algebra.fuel = self.fuel;
        algebra.pushes_shifts = self.pushes_shifts;
        algebra.proofs.clone_from(&self.proofs);
    }

    fn heap_bytes(&self) -> usize {
        self.arena.heap_bytes()
            + self.survivors.len() * mem::size_of::<ExprId>()
            + self.proofs.len() * mem::size_of::<((ExprId, ExprId, Relation), bool)>()
    }
}

struct Answer {
    added: Box<[(ExprId, Node)]>,
    best: ExprId,
    effort: u64,
}

impl Answer {
    fn of(arena: &Arena, known: usize, best: ExprId, effort: u64) -> Self {
        let mut added = BTreeMap::new();
        let mut pending = vec![best];
        while let Some(e) = pending.pop() {
            if e.index() >= known && added.insert(e, arena.node(e)).is_none() {
                pending.extend(arena.children(e));
            }
        }
        Self {
            added: added.into_iter().collect(),
            best,
            effort,
        }
    }

    fn rebuild(&self, arena: &mut Arena) -> ExprId {
        let mut renamed = BTreeMap::new();
        for &(old, node) in &self.added {
            let node = node.with_children(|child| *renamed.get(&child).unwrap_or(&child));
            renamed.insert(old, arena.intern(node));
        }
        *renamed.get(&self.best).unwrap_or(&self.best)
    }
}

pub(super) struct Cache {
    answers: Bounded<Question, Answer>,
    plans: Plans,
    #[cfg(test)]
    solved: usize,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            answers: Bounded::new(ANSWER_BYTES),
            plans: Plans::default(),
            #[cfg(test)]
            solved: 0,
        }
    }
}

impl Cache {
    pub(super) fn simplify(&mut self, algebra: &mut Algebra, root: ExprId) -> ExprId {
        let question = Question::of(algebra, root);
        if let Some(answer) = self.answers.get(&question) {
            algebra.effort += answer.effort;
            return answer.rebuild(&mut algebra.arena);
        }
        let known = algebra.arena.len();
        let effort_before = algebra.effort;
        mem::swap(&mut self.plans, &mut algebra.plans);
        let best = algebra.simplify(root);
        mem::swap(&mut self.plans, &mut algebra.plans);
        question.restore_budget_of(algebra);
        let effort = algebra.effort - effort_before;
        let answer = Answer::of(&algebra.arena, known, best, effort);
        let heap_bytes = question.heap_bytes() + mem::size_of_val(&answer.added[..]);
        self.answers.insert(question, answer, heap_bytes);
        #[cfg(test)]
        {
            self.solved += 1;
        }
        best
    }
}

#[cfg(test)]
mod tests;
