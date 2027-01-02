use std::collections::{BTreeMap, BTreeSet};

use super::expr::{BinOp, ExprId, Node, Samples};
use super::normal::UNCUT;
use super::shiftby::Toward;
use super::{Algebra, Method};
use crate::kuna_fasthash::FxHashMap;

const FIRST_HORIZON: u32 = 2;
const LAST_HORIZON: u32 = 6;
const EFFORT_PER_CUT: u64 = 16;

type Rewrites = BTreeMap<ExprId, ExprId>;

pub(super) fn low_mask_covering(bits: u64) -> u64 {
    u64::MAX.checked_shr(bits.leading_zeros()).unwrap_or(0)
}

impl Algebra {
    pub(super) fn simplify(&mut self, root: ExprId) -> ExprId {
        let pushes_shifts = self.pushes_shifts;
        self.joins.clear();
        let whole = self.simplify_once(root);
        if self.method == Method::Unreduced
            || !self.multiplies_unknowns(whole)
            || !self.mixes_bitwise_and_arithmetic(whole)
        {
            return whole;
        }
        self.proofs.retain(|_, holds| *holds);
        self.splits_masked_values = true;
        self.pushes_shifts = pushes_shifts;
        let masked = self.with_masks_outermost(root);
        let split = self.simplify_once(masked);
        self.splits_masked_values = false;
        if self.multiplies_unknowns(split) {
            whole
        } else {
            self.shorter_of(whole, split)
        }
    }

    pub(super) fn simplify_once(&mut self, root: ExprId) -> ExprId {
        let demanded = self.drop_repeated_masks(root, self.arena.mask(), &mut BTreeMap::new());
        let mut e = self.merge_equal(demanded);
        for horizon in FIRST_HORIZON..=LAST_HORIZON.min(self.arena.depth(e)) {
            e = self.simplify_at(e, horizon, &mut Rewrites::new());
        }
        let whole = self.arena.depth(e).max(1);
        e = self.simplify_at(e, whole, &mut Rewrites::new());
        let e = self.merge_equal(e);
        let e = self.join_low_bits(demanded, e);
        self.respell_shifts(root, e)
    }

    fn drop_repeated_masks(
        &mut self,
        e: ExprId,
        demanded: u64,
        done: &mut BTreeMap<(ExprId, u64), ExprId>,
    ) -> ExprId {
        if let Some(&out) = done.get(&(e, demanded)) {
            return out;
        }
        let kept = match self.arena.node(e) {
            Node::Bin(BinOp::And, a, by) => self.arena.as_constant(by).map(|kept| (a, kept)),
            Node::Bin(BinOp::Or, _, by) if self.splits_masked_values => {
                let sets_every_bit = |ones: u64| ones & demanded == demanded;
                if self.arena.as_constant(by).is_some_and(sets_every_bit) {
                    return by;
                }
                None
            }
            _ => None,
        };
        let out = match kept {
            Some((a, kept)) if kept & demanded == demanded => {
                self.drop_repeated_masks(a, demanded, done)
            }
            Some((a, kept)) => {
                let below = low_mask_covering(kept & demanded);
                let a = self.drop_repeated_masks(a, below, done);
                let kept = self.arena.constant(kept);
                self.arena.bin(BinOp::And, a, kept)
            }
            None => {
                let below = match self.arena.node(e) {
                    Node::Shr(_, by) => low_mask_covering(demanded << by & self.arena.mask()),
                    Node::ShiftBy(Toward::Right, ..) => self.arena.mask(),
                    _ => demanded,
                };
                self.map_children(e, |algebra, child| {
                    algebra.drop_repeated_masks(child, below, done)
                })
            }
        };
        done.insert((e, demanded), out);
        out
    }

    fn merge_equal(&mut self, root: ExprId) -> ExprId {
        let mut smallest: FxHashMap<Samples, ExprId> = FxHashMap::default();
        let mut merged = Rewrites::new();
        for e in self.postorder(root) {
            let samples = *self.arena.samples(e);
            if samples.iter().all(|&v| v == samples[0]) {
                let constant = self.arena.constant(samples[0]);
                if self.proven_equal(e, constant) {
                    merged.insert(e, constant);
                    continue;
                }
            }
            let known = *smallest.entry(samples).or_insert(e);
            if known == e || !self.proven_equal(e, known) {
                continue;
            }
            if self.arena.size(e) < self.arena.size(known) {
                merged.insert(known, e);
                smallest.insert(samples, e);
            } else {
                merged.insert(e, known);
            }
        }
        if merged.is_empty() {
            return root;
        }
        self.replace(root, &merged, &mut Rewrites::new())
    }

    pub(super) fn inputs(&self, root: ExprId) -> usize {
        self.postorder(root)
            .into_iter()
            .filter(|&e| matches!(self.arena.node(e), Node::Leaf(_)))
            .count()
    }

    pub(super) fn reads_any(&self, root: ExprId, values: &BTreeSet<ExprId>) -> bool {
        self.postorder(root).iter().any(|e| values.contains(e))
    }

    pub(super) fn repeats_in_a_bitwise_chain(&self, root: ExprId) -> bool {
        self.postorder(root).into_iter().any(|top| {
            let chain = match self.arena.node(top) {
                Node::Bin(op, ..) if op.is_bitwise() => op,
                _ => return false,
            };
            let mut seen = BTreeSet::new();
            let mut pending = vec![top];
            while let Some(e) = pending.pop() {
                match self.arena.node(e) {
                    Node::Bin(op, a, b) if op == chain => pending.extend([a, b]),
                    Node::Const(_) => {}
                    _ if !seen.insert(e) => return true,
                    _ => {}
                }
            }
            false
        })
    }

    pub(super) fn postorder(&self, root: ExprId) -> Vec<ExprId> {
        let mut out = Vec::new();
        let mut seen = vec![false; root.index() + 1];
        let mut stack = vec![(root, false)];
        while let Some((e, expanded)) = stack.pop() {
            if expanded {
                out.push(e);
            } else if !std::mem::replace(&mut seen[e.index()], true) {
                stack.push((e, true));
                stack.extend(self.arena.children(e).map(|child| (child, false)));
            }
        }
        out
    }

    fn replace(&mut self, e: ExprId, merged: &Rewrites, done: &mut Rewrites) -> ExprId {
        if let Some(&out) = done.get(&e) {
            return out;
        }
        let mut target = e;
        while let Some(&smaller) = merged
            .get(&target)
            .filter(|&&s| self.arena.size(s) < self.arena.size(target))
        {
            target = smaller;
        }
        let out = self.map_children(target, |algebra, child| {
            algebra.replace(child, merged, done)
        });
        done.insert(e, out);
        out
    }

    pub(super) fn map_children(
        &mut self,
        e: ExprId,
        mut f: impl FnMut(&mut Self, ExprId) -> ExprId,
    ) -> ExprId {
        match self.arena.node(e) {
            Node::Const(_) | Node::Leaf(_) | Node::Amount(_) => e,
            Node::ShiftBy(toward, a, by) => {
                let a = f(self, a);
                self.arena.shift_by(toward, a, by)
            }
            Node::Not(a) => {
                let a = f(self, a);
                self.arena.not(a)
            }
            Node::Shr(a, by) => {
                let a = f(self, a);
                self.arena.shr(a, by)
            }
            Node::Shl(a, by) => {
                let a = f(self, a);
                self.arena.shl(a, by)
            }
            Node::Bin(op, a, b) => {
                let (a, b) = (f(self, a), f(self, b));
                self.arena.bin(op, a, b)
            }
        }
    }

    fn simplify_at(&mut self, e: ExprId, horizon: u32, done: &mut Rewrites) -> ExprId {
        if self.arena.depth(e) < horizon {
            return e;
        }
        if let Some(&out) = done.get(&e) {
            return out;
        }
        let solved = self.solve_truncated(e, horizon);
        let out = self.map_children(solved, |algebra, child| {
            if algebra.survivors.contains(&child) {
                child
            } else {
                algebra.simplify_at(child, horizon, done)
            }
        });
        done.insert(e, out);
        out
    }

    fn solve_truncated(&mut self, e: ExprId, horizon: u32) -> ExprId {
        let plain = self.solve_cut(e, horizon, Vec::new());
        if self.method != Method::Full {
            return plain;
        }
        let shared = self.shared_values(e, horizon);
        if shared.is_empty() {
            return plain;
        }
        let around_shared = self.solve_cut(e, horizon, shared);
        if self.arena.size(around_shared) < self.arena.size(plain) {
            around_shared
        } else {
            plain
        }
    }

    fn solve_cut(&mut self, e: ExprId, horizon: u32, mut atoms: Vec<ExprId>) -> ExprId {
        self.effort += EFFORT_PER_CUT;
        let Some(poly) = self.poly(e, horizon, &mut atoms) else {
            return e;
        };
        let related = self.solve_between_related_atoms(&poly, &atoms);
        let solved = self.solve(&poly, &atoms);
        let over_known_zeros = self.solve_over_known_zeros(&poly, &mut atoms);
        let candidates = solved.into_iter().chain(related).chain(over_known_zeros);
        let smallest = candidates.min_by_key(|&c| self.arena.size(c));
        let Some(candidate) = smallest.filter(|&c| {
            let (new, old) = (self.arena.size(c), self.arena.size(e));
            new < old
                || self.method == Method::Full
                    && new == old
                    && self.operations_of(c) < self.operations_of(e)
        }) else {
            return e;
        };
        let known = atoms.len();
        let proven = self
            .poly(candidate, UNCUT, &mut atoms)
            .is_some_and(|check| {
                atoms.len() == known && self.same_function_of_atoms(&check, &poly, &atoms)
                    || self.same_over_known_zeros(&check, &poly, &mut atoms)
            });
        if proven {
            candidate
        } else {
            e
        }
    }
}
