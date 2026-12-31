use std::collections::BTreeMap;

use super::expr::{BinOp, ExprId, Node};
use super::Algebra;

const MAX_CHAIN: usize = 24;

type Scaled = (ExprId, u64);

impl Algebra {
    pub(super) fn fold_repeated_operands(&mut self, e: ExprId) -> ExprId {
        self.folded_at(e, None, &mut BTreeMap::new())
    }

    fn folded_at(
        &mut self,
        e: ExprId,
        reader: Option<BinOp>,
        done: &mut BTreeMap<ExprId, ExprId>,
    ) -> ExprId {
        if self.survivors.contains(&e) && reader.is_some() {
            return e;
        }
        if let Some(&known) = done.get(&e) {
            return known;
        }
        let here = match self.arena.node(e) {
            Node::Bin(op, ..) => Some(op),
            _ => None,
        };
        let children = self.map_children(e, |algebra, child| {
            algebra.folded_at(child, here.or(Some(BinOp::Mul)), done)
        });
        let out = match here {
            Some(op @ (BinOp::Xor | BinOp::Add)) if reader != Some(op) => {
                let out = self.folded_chain(op, children).unwrap_or(children);
                self.constant_beside_a_mask(out).unwrap_or(out)
            }
            _ => children,
        };
        done.insert(e, out);
        out
    }

    fn constant_beside_a_mask(&mut self, e: ExprId) -> Option<ExprId> {
        let with_constant = |algebra: &Self, e, wanted| match algebra.arena.node(e) {
            Node::Bin(op, a, by) if op == wanted => {
                let (left, right) = (algebra.arena.as_constant(a), algebra.arena.as_constant(by));
                right.map(|c| (a, c)).or_else(|| left.map(|c| (by, c)))
            }
            _ => None,
        };
        let (masked, added) = with_constant(self, e, BinOp::Add)?;
        let (value, kept) = with_constant(self, masked, BinOp::And)?;
        if added & kept != 0 {
            return None;
        }
        let (value, flipped) = with_constant(self, value, BinOp::Xor)?;
        let [kept, flipped] = [kept, flipped & kept | added].map(|c| self.arena.constant(c));
        let masked = self.arena.bin(BinOp::And, value, kept);
        Some(self.arena.bin(BinOp::Xor, masked, flipped))
    }

    fn folded_chain(&mut self, op: BinOp, e: ExprId) -> Option<ExprId> {
        let mut terms = self.terms_of_a_chain(op, e)?;
        let mut folded = false;
        while let Some((joined, repeated, value)) = self.repeated_operand(op, &terms) {
            terms[joined] = value;
            terms.remove(repeated);
            folded = true;
        }
        let minus_one = self.arena.mask();
        let is_subtracted = |&(_, c): &Scaled| op == BinOp::Add && c == minus_one;
        let subtracted = terms.iter().filter(|term| is_subtracted(term)).count();
        if !folded && (subtracted < 2 || subtracted == terms.len()) {
            return None;
        }
        terms.sort_by_key(is_subtracted);
        let terms = terms.into_iter().map(|(e, c)| self.arena.scaled(e, c));
        let terms: Vec<ExprId> = terms.collect();
        terms.into_iter().reduce(|a, b| self.arena.bin(op, a, b))
    }

    fn terms_of_a_chain(&self, op: BinOp, e: ExprId) -> Option<Vec<Scaled>> {
        let mut terms = Vec::new();
        let mut pending = vec![e];
        while let Some(e) = pending.pop() {
            match self.arena.node(e) {
                Node::Bin(here, a, b) if here == op => pending.extend([b, a]),
                Node::Bin(BinOp::Mul, a, by) if op == BinOp::Add => {
                    let scaled = self.arena.as_constant(by).map(|by| (a, by));
                    terms.push(scaled.unwrap_or((e, 1)));
                }
                _ => terms.push((e, 1)),
            }
            if terms.len() + pending.len() > MAX_CHAIN {
                return None;
            }
        }
        Some(terms)
    }

    fn repeated_operand(&mut self, op: BinOp, terms: &[Scaled]) -> Option<(usize, usize, Scaled)> {
        let negated = |c: u64| match op {
            BinOp::Add => c.wrapping_neg() & self.arena.mask(),
            _ => c,
        };
        let (joined, repeated, kept, removed, coef) =
            terms.iter().enumerate().find_map(|(joined, &(e, c))| {
                let Node::Bin(by @ (BinOp::And | BinOp::Or), x, y) = self.arena.node(e) else {
                    return None;
                };
                [(x, y), (y, x)].into_iter().find_map(|(x, y)| {
                    let repeated = terms.iter().position(|&term| term == (x, negated(c)))?;
                    Some(match by {
                        BinOp::And => (joined, repeated, x, y, negated(c)),
                        _ => (joined, repeated, y, x, c),
                    })
                })
            })?;
        let removed = self.arena.not(removed);
        let value = self.arena.bin(BinOp::And, kept, removed);
        Some((joined, repeated, (value, coef)))
    }
}
