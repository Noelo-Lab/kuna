use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode;

use super::expr::{ExprId, Node};
use super::{
    is_printed_inline, is_tested_for_its_sign, printed_operations, size,
    splits_into_a_shared_comparison, steps_below_root, RuleMba, Step, Tree, MAX_DEPTH,
};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::kuna_residuerules::constant_value;

const MUCH_SHORTER: usize = 3;
const WIDE_MASK: u64 = 0xffff;
const MAX_CASTS: usize = 4;
pub(super) const MAX_WORK: u64 = 1 << 22;

fn unchanged_low_bytes(data: &Funcdata, mut vn: VarnodeId) -> VarnodeId {
    for _ in 0..MAX_CASTS {
        let Some(op) = data
            .vbank()
            .get(vn)
            .and_then(|v| data.obank().get(v.get_def()?))
        else {
            break;
        };
        let keeps = match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_ZEXT => true,
            OpCode::CPUI_SUBPIECE => {
                op.get_in(1).and_then(|at| constant_value(data, at)) == Some(0)
            }
            _ => false,
        };
        let Some(source) = op.get_in(0).filter(|_| keeps) else {
            break;
        };
        vn = source;
    }
    vn
}

fn masked(data: &Funcdata, vn: VarnodeId) -> Option<(VarnodeId, u64)> {
    let low = unchanged_low_bytes(data, vn);
    let op = data.obank().get(data.vbank().get(low)?.get_def()?)?;
    if !matches!(op.code(), OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR) {
        return None;
    }
    let mask = constant_value(data, op.get_in(1)?)?;
    Some((unchanged_low_bytes(data, op.get_in(0)?), mask))
}

fn charge(data: &Funcdata, units: usize) {
    let work = data.kuna_mba_work.get().saturating_add(units as u64);
    data.kuna_mba_work.set(work);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Method {
    Unreduced,
    Plain,
    Full,
}

pub(crate) fn switch_awaits_labels(data: &Funcdata) -> bool {
    (0..data.num_jump_tables()).any(|i| {
        let table = data.get_jump_table(i);
        !table.is_labelled()
            && table
                .get_indirect_op()
                .and_then(|op| data.obank().get(op))
                .is_some_and(|op| !op.is_dead() && op.get_parent().is_some())
    })
}

#[derive(Clone, Copy)]
pub(super) enum Stage {
    First,
    Last,
}

impl Stage {
    pub(super) fn takes_as_root(self, data: &Funcdata, vn: VarnodeId) -> bool {
        let steps = match self {
            Stage::First => steps_below_root(data, vn, |_| true),
            Stage::Last => {
                steps_below_root(data, vn, |step| !matches!(step, Step::ShiftedLeft(..)))
            }
        };
        steps.is_multiple_of(MAX_DEPTH)
    }
}

pub(super) struct Rewrite {
    pub(super) tree: Tree,
    pub(super) best: ExprId,
    pub(super) dying: BTreeSet<VarnodeId>,
    pub(super) already_shorter: bool,
    pub(super) left: usize,
}

fn bit_operations(data: &Funcdata, values: &BTreeSet<VarnodeId>) -> usize {
    values
        .iter()
        .filter_map(|&vn| Step::of(data, vn))
        .filter(|step| step.is_bitwise() || matches!(step, Step::Not(_) | Step::ShiftedRight(..)))
        .count()
}

impl Tree {
    fn reads(&self, root: ExprId) -> BTreeMap<ExprId, usize> {
        let mut reads = BTreeMap::new();
        for e in self.algebra.postorder(root) {
            for child in self.algebra.arena.children(e) {
                *reads.entry(child).or_insert(0) += 1;
            }
        }
        reads
    }

    fn added_variables_and_masks(
        &self,
        data: &Funcdata,
        best: ExprId,
        dying: &BTreeSet<VarnodeId>,
    ) -> usize {
        let kept: Vec<(VarnodeId, u64)> = dying
            .iter()
            .filter_map(|&vn| data.obank().get(data.vbank().get(vn)?.get_def()?))
            .flat_map(|op| (0..op.num_input()).filter_map(|i| op.get_in(i)))
            .filter(|input| !dying.contains(input))
            .filter_map(|input| masked(data, input))
            .collect();
        let all = calc_mask(self.width);
        let arena = &self.algebra.arena;
        let spells = |e: ExprId, source: VarnodeId| {
            self.values
                .get(&e)
                .is_some_and(|&vn| unchanged_low_bytes(data, vn) == source)
        };
        let mut added = usize::from(
            self.survivor(best, dying)
                .is_some_and(|vn| is_printed_inline(data, vn, dying)),
        );
        let mut seen = BTreeSet::new();
        let mut pending = vec![best];
        while let Some(e) = pending.pop() {
            if !seen.insert(e) || self.survivor(e, dying).is_some() {
                continue;
            }
            if matches!(arena.node(e), Node::Bin(op, ..) if op.is_bitwise()) {
                added += arena
                    .children(e)
                    .filter_map(|child| arena.as_constant(child))
                    .filter(|&mask| {
                        mask > WIDE_MASK
                            && kept.iter().any(|&(source, other)| {
                                (mask == other & all || mask == !other & all)
                                    && arena.children(e).any(|child| spells(child, source))
                            })
                    })
                    .count();
            }
            pending.extend(arena.children(e));
        }
        added
    }

    fn names_a_value(&self, data: &Funcdata, root: ExprId, best: ExprId) -> bool {
        let before = self.reads(root);
        self.reads(best).into_iter().any(|(e, count)| {
            count > 1
                && before.get(&e).is_none_or(|&earlier| earlier < 2)
                && !matches!(self.algebra.arena.node(e), Node::Const(_))
                && self.values.get(&e).is_none_or(|&vn| {
                    data.vbank().get(vn).is_some_and(|v| v.is_written())
                        && data.lone_descend(vn).is_some()
                })
        })
    }

    fn bit_operations(
        &self,
        e: ExprId,
        dying: &BTreeSet<VarnodeId>,
        seen: &mut BTreeSet<ExprId>,
    ) -> usize {
        if self.survivor(e, dying).is_some() || !seen.insert(e) {
            return 0;
        }
        let arena = &self.algebra.arena;
        let here = match arena.node(e) {
            Node::Not(_) | Node::Shr(..) => 1,
            Node::Bin(op, ..) => usize::from(op.is_bitwise()),
            Node::Const(_) | Node::Leaf(_) | Node::Shl(..) => 0,
        };
        here + arena
            .children(e)
            .map(|child| self.bit_operations(child, dying, seen))
            .sum::<usize>()
    }
}

impl RuleMba {
    pub(super) fn best_rewrite(
        &mut self,
        data: &Funcdata,
        op: OpId,
        out: VarnodeId,
    ) -> Option<Rewrite> {
        let pending = data.is_jumptable_recovery_on() || switch_awaits_labels(data);
        match self.stage {
            Stage::First if pending => self.rewrite_by(Method::Unreduced, data, op, out),
            Stage::First => {
                let plain = self.rewrite_by(Method::Plain, data, op, out)?;
                if plain.left <= 1 {
                    return Some(plain);
                }
                let full = self
                    .rewrite_by(Method::Full, data, op, out)
                    .filter(|full| full.left <= (plain.left / MUCH_SHORTER).max(1));
                Some(full.unwrap_or(plain))
            }
            Stage::Last if pending => None,
            Stage::Last => self
                .rewrite_by(Method::Full, data, op, out)
                .filter(|full| self.settled.admits(data, op, full.left)),
        }
    }

    fn rewrite_by(
        &mut self,
        method: Method,
        data: &Funcdata,
        op: OpId,
        out: VarnodeId,
    ) -> Option<Rewrite> {
        if data.kuna_mba_work.get() >= MAX_WORK {
            return None;
        }
        let mut tree = Tree::new(size(data, out), method);
        let root = tree.import(data, out, 0);
        charge(data, tree.expanded.len() + 1);
        let root = root?;
        let already_shorter =
            tree.algebra.arena.joined_at_the_top_bit() && !tree.reads_the_stack_pointer();
        let hides_an_identity = already_shorter || tree.may_hide_an_identity(root);
        let sign_tested = is_tested_for_its_sign(data, out);
        let may_cancel = tree.may_cancel_an_input() && !sign_tested;
        let takes_any_shorter = matches!(self.stage, Stage::Last)
            && data.kuna_mba_rewrote
            && !sign_tested
            && !tree.reads_the_stack_pointer();
        if !hides_an_identity && !may_cancel && !takes_any_shorter {
            return None;
        }
        let dying = tree.dying(data, out);
        tree.prefer_survivors(data, &dying);
        let printed = printed_operations(data, &dying);
        let gates = (hides_an_identity, takes_any_shorter);
        let fingerprint = tree.fingerprint(root, &dying, printed, gates);
        if self.rejected.contains(&fingerprint) {
            return None;
        }
        if printed == 1 && !tree.may_equal_a_free_value(root, &dying) {
            self.rejected.insert(fingerprint);
            return None;
        }
        charge(data, tree.algebra.arena.len());
        let best = self.cache.simplify(&mut tree.algebra, root);
        let may_respell = already_shorter && !self.respelled.contains(&op);
        let left = tree.operations(best, &dying, &mut BTreeSet::new());
        let wanted = hides_an_identity
            || tree.cancels_an_input(root, best)
            || !tree.reads_the_stack_pointer() && tree.algebra.holds_a_null_polynomial(root)
            || takes_any_shorter
                && tree.bit_operations(best, &dying, &mut BTreeSet::new())
                    < bit_operations(data, &dying);
        let needs_a_name =
            matches!(self.stage, Stage::Last) && tree.names_a_value(data, root, best);
        let cost = left + tree.added_variables_and_masks(data, best, &dying);
        if best == root && !may_respell || cost >= printed || !wanted || needs_a_name {
            self.rejected.insert(fingerprint);
            return None;
        }
        if tree.algebra.arena.as_constant(best).is_none() && splits_into_a_shared_comparison(data, out)
        {
            return None;
        }
        Some(Rewrite {
            tree,
            best,
            dying,
            already_shorter,
            left,
        })
    }
}
