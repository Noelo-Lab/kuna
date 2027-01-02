use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode;

use super::expr::{BinOp, ExprId, Node};
use super::shiftby::Toward;
use super::{
    is_printed_inline, is_tested_for_its_sign, printed_operations, splits_into_a_shared_comparison,
    steps_below_root, RuleMba, Step, Tree, MAX_DEPTH,
};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::kuna_residuerules::constant_value;

const MUCH_SHORTER: usize = 3;
const WIDE_MASK: u64 = 0xffff;
const MAX_CASTS: usize = 4;
pub(super) const MAX_WORK: u64 = 1 << 22;
pub(super) const MAX_EFFORT: u64 = 20_000_000;

pub(super) fn unchanged_low_bytes(data: &Funcdata, mut vn: VarnodeId) -> VarnodeId {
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

pub(super) fn has_spent_its_budget(data: &Funcdata) -> bool {
    data.kuna_mba_work.get() >= MAX_WORK || data.kuna_mba_effort.get() >= MAX_EFFORT
}

pub(super) fn charge(data: &Funcdata, units: usize) {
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
    Spelling,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Round {
    shrank: bool,
    spelling: bool,
    asked_for_types: bool,
}

fn types_still_move(data: &Funcdata) -> bool {
    let decided = data.kuna_infertypes_settled() || data.is_type_recovery_exceeded();
    data.is_type_recovery_on() && !(data.has_type_recovery_started() && decided)
}

impl Stage {
    pub(super) fn asks_for_types(self, data: &Funcdata) -> bool {
        let asks = matches!(self, Stage::Spelling) && types_still_move(data);
        if asks {
            data.kuna_mba_round.set(Round {
                asked_for_types: true,
                ..data.kuna_mba_round.get()
            });
        }
        asks
    }

    pub(super) fn may_act(self, data: &Funcdata) -> bool {
        let round = data.kuna_mba_round.get();
        match self {
            Stage::First => true,
            Stage::Last => {
                data.kuna_mba_round.set(Round {
                    shrank: round.shrank && !round.spelling,
                    ..Round::default()
                });
                true
            }
            Stage::Spelling => {
                data.kuna_mba_round.set(Round {
                    spelling: true,
                    ..round
                });
                !round.shrank && !round.asked_for_types
            }
        }
    }

    pub(super) fn note_rewrite(self, data: &Funcdata) {
        if matches!(self, Stage::Last) {
            data.kuna_mba_round.set(Round {
                shrank: true,
                ..data.kuna_mba_round.get()
            });
        }
    }

    pub(super) fn takes_as_root(self, data: &Funcdata, vn: VarnodeId) -> bool {
        let steps = match self {
            Stage::First => steps_below_root(data, vn, |_| true),
            Stage::Last | Stage::Spelling => {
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
        .filter(|step| {
            step.is_bitwise()
                || matches!(
                    step,
                    Step::Not(_) | Step::ShiftedRight(..) | Step::ShiftedBy(Toward::Right, ..)
                )
        })
        .count()
}

impl Tree {
    pub(super) fn reads(&self, root: ExprId) -> BTreeMap<ExprId, usize> {
        let mut reads = BTreeMap::new();
        for e in self.algebra.postorder(root) {
            for child in self.algebra.arena.children(e) {
                *reads.entry(child).or_insert(0) += 1;
            }
        }
        reads
    }

    pub(super) fn added_variables_and_masks(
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

    fn mask_of(&self, e: ExprId) -> Option<u64> {
        let arena = &self.algebra.arena;
        let Node::Bin(op @ (BinOp::And | BinOp::Or), _, by) = arena.node(e) else {
            return None;
        };
        let mask = arena.as_constant(by)?;
        let truncates = op == BinOp::And && [0xff, 0xffff, 0xffff_ffff].contains(&mask);
        (!truncates).then_some(mask)
    }

    pub(super) fn splits_an_input_into_masks(&self, written: ExprId, best: ExprId) -> bool {
        let arena = &self.algebra.arena;
        let mut mixed = BTreeSet::new();
        for e in self.algebra.postorder(written).into_iter().rev() {
            let meets_another = matches!(arena.node(e), Node::Bin(op, _, by)
                if op.is_bitwise() && arena.as_constant(by).is_none());
            if meets_another || self.mask_of(e).is_some() {
                mixed.insert(e);
            }
            if mixed.contains(&e) {
                mixed.extend(arena.children(e));
            }
        }
        let mut masks_above: BTreeMap<ExprId, BTreeSet<u64>> = BTreeMap::new();
        self.algebra.postorder(best).into_iter().rev().any(|e| {
            let mut masks = masks_above.remove(&e).unwrap_or_default();
            if matches!(arena.node(e), Node::Leaf(_)) {
                return masks.len() > 1 && !mixed.contains(&e);
            }
            masks.extend(self.mask_of(e));
            for child in arena.children(e) {
                masks_above
                    .entry(child)
                    .or_default()
                    .extend(masks.iter().take(2));
            }
            false
        })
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
            Node::ShiftBy(toward, ..) => usize::from(toward == Toward::Right),
            Node::Const(_) | Node::Leaf(_) | Node::Amount(_) | Node::Shl(..) => 0,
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
            Stage::Spelling if pending => None,
            Stage::Spelling => self
                .respelled(data, out)
                .filter(|spelled| self.settled.admits(data, op, spelled.left)),
        }
    }

    fn rewrite_by(
        &mut self,
        method: Method,
        data: &Funcdata,
        op: OpId,
        out: VarnodeId,
    ) -> Option<Rewrite> {
        if has_spent_its_budget(data) {
            return None;
        }
        if let Some(work) = self.unchanged.work_of_a_rejected_tree(data, out, method) {
            charge(data, work);
            return None;
        }
        self.rewrite_a_new_tree(method, data, op, out)
    }

    fn rewrite_a_new_tree(
        &mut self,
        method: Method,
        data: &Funcdata,
        op: OpId,
        out: VarnodeId,
    ) -> Option<Rewrite> {
        let mut tree = Tree::of_value(data, out, method);
        let root = tree.import(data, out, 0);
        charge(data, tree.expanded.len() + 1);
        let root = root?;
        let last = matches!(self.stage, Stage::Last);
        let arena = &tree.algebra.arena;
        let already_shorter = (arena.joined_at_the_top_bit() || last && arena.folded_on_import())
            && !tree.reads_the_stack_pointer();
        let written = root;
        let root = if last {
            tree.settle_shifts(data, written)
        } else {
            written
        };
        let settles = root != written;
        let hides_an_identity = settles || already_shorter || tree.may_hide_an_identity(root);
        let sign_tested = is_tested_for_its_sign(data, out);
        let may_cancel = tree.may_cancel_an_input() && !sign_tested;
        let takes_any_shorter = matches!(self.stage, Stage::Last)
            && data.kuna_mba_rewrote
            && !sign_tested
            && !tree.reads_the_stack_pointer();
        let may_unfold = last
            && !sign_tested
            && !tree.reads_the_stack_pointer()
            && (tree.algebra.complements_meet_through_a_sum(root)
                || !tree.arithmetic && tree.algebra.may_unfold_a_complement(root));
        if !hides_an_identity && !may_cancel && !takes_any_shorter && !may_unfold {
            return self.unchanged.reject(data, out, &tree);
        }
        tree.read_the_amounts(data);
        let dying = tree.dying(data, out);
        tree.prefer_survivors(data, &dying);
        let printed =
            printed_operations(data, &dying) + tree.amounts_no_longer_read(data, written, root);
        let may_respell = already_shorter && !self.respelled.contains(&op);
        let gates = [
            hides_an_identity,
            takes_any_shorter,
            may_unfold,
            may_respell,
        ];
        let fingerprint = tree.fingerprint(root, &dying, printed, gates);
        if self.rejected.contains(&fingerprint) {
            return self.unchanged.reject(data, out, &tree);
        }
        if printed == 1 && !settles && !tree.may_equal_a_free_value(root, &dying) {
            self.rejected.insert(fingerprint);
            return self.unchanged.reject(data, out, &tree);
        }
        charge(data, tree.algebra.arena.len());
        let best = self.cache.simplify(&mut tree.algebra, root);
        let effort = data.kuna_mba_effort.get() + tree.algebra.effort;
        data.kuna_mba_effort.set(effort);
        let left = tree.operations(best, &dying, &mut BTreeSet::new());
        let wanted = hides_an_identity
            || may_unfold
                && (left + 2 <= printed
                    || tree.algebra.reads_of_inputs(best) < tree.algebra.reads_of_inputs(root))
            || tree.cancels_an_input(root, best)
            || !tree.reads_the_stack_pointer() && tree.algebra.holds_a_null_polynomial(root)
            || takes_any_shorter
                && tree.bit_operations(best, &dying, &mut BTreeSet::new())
                    < bit_operations(data, &dying);
        let needs_a_name =
            matches!(self.stage, Stage::Last) && tree.names_a_value(data, root, best);
        let cost = left + tree.added_variables_and_masks(data, best, &dying);
        let too_long = cost >= printed
            || tree.saves_only_casts(data, best, &dying, printed, cost)
            || tree.splits_an_input_into_masks(written, best);
        if best == written && !may_respell || too_long || !wanted || needs_a_name {
            self.rejected.insert(fingerprint);
            return self.unchanged.reject(data, out, &tree);
        }
        if tree.algebra.arena.as_constant(best).is_none()
            && splits_into_a_shared_comparison(data, out)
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
