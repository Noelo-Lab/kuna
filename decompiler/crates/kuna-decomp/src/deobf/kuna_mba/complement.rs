use std::collections::BTreeSet;

use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode::CPUI_INT_NEGATE;

use super::expr::{BinOp, ExprId, Node};
use super::{constant_value, set_op, size, switch_awaits_labels, Algebra, Step};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

impl Algebra {
    pub(super) fn complements_meet_through_a_sum(&self, root: ExprId) -> bool {
        self.postorder(root).into_iter().any(|e| {
            let sum = match self.arena.node(e) {
                Node::Not(sum) => sum,
                Node::Bin(_, sum, _) if self.arena.is_negation(e) => sum,
                _ => return false,
            };
            matches!(self.arena.node(sum), Node::Bin(BinOp::Add, ..))
                && self.adds_a_complement_or_a_negation(sum)
        })
    }

    pub(super) fn may_unfold_a_complement(&self, root: ExprId) -> bool {
        let values = self.postorder(root);
        let complemented: BTreeSet<ExprId> = values
            .iter()
            .filter_map(|&e| match self.arena.node(e) {
                Node::Not(a) => Some(a),
                _ => None,
            })
            .collect();
        complemented.len() > 1
            || values.iter().any(|&e| {
                !matches!(self.arena.node(e), Node::Not(_))
                    && self.arena.children(e).any(|a| complemented.contains(&a))
            })
    }

    pub(super) fn reads_of_inputs(&self, root: ExprId) -> usize {
        let is_input = |e: &ExprId| matches!(self.arena.node(*e), Node::Leaf(_));
        self.postorder(root)
            .into_iter()
            .map(|e| self.arena.children(e).filter(is_input).count())
            .sum()
    }

    fn adds_a_complement_or_a_negation(&self, sum: ExprId) -> bool {
        let mut seen = BTreeSet::new();
        let mut pending = vec![sum];
        while let Some(e) = pending.pop() {
            match self.arena.node(e) {
                Node::Bin(BinOp::Add, a, b) if seen.insert(e) => pending.extend([a, b]),
                Node::Bin(BinOp::Add, ..) => {}
                Node::Not(_) => return true,
                _ if self.arena.is_negation(e) => return true,
                _ => {}
            }
        }
        false
    }
}

fn flipped_value(data: &Funcdata, vn: VarnodeId) -> Option<VarnodeId> {
    let is_minus_one = |v| constant_value(data, v) == Some(calc_mask(size(data, vn)));
    match Step::of(data, vn)? {
        Step::Bin(BinOp::Xor, value, ones) if is_minus_one(ones) => Some(value),
        _ if !data.kuna_mba_rewrote => None,
        Step::Sub(ones, value) if is_minus_one(ones) => Some(value),
        Step::Bin(BinOp::Add, negated, ones)
            if is_minus_one(ones) && data.lone_descend(negated).is_some() =>
        {
            match Step::of(data, negated)? {
                Step::Neg(value) => Some(value),
                Step::Bin(BinOp::Mul, value, by) if is_minus_one(by) => Some(value),
                _ => None,
            }
        }
        _ => None,
    }
}

pub(super) fn spell_a_full_flip_as_a_complement(data: &mut Funcdata, op: OpId) -> bool {
    let flipped = data
        .obank()
        .get(op)
        .and_then(|o| o.get_out())
        .and_then(|out| flipped_value(data, out))
        .filter(|_| !data.is_jumptable_recovery_on() && !switch_awaits_labels(data));
    let Some(value) = flipped else {
        return false;
    };
    set_op(data, op, CPUI_INT_NEGATE, &[value]);
    true
}
