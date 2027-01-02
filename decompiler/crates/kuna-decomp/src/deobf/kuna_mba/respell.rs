use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode::*;

use super::expr::{BinOp, ExprId, Node};
use super::spell::is_negative;
use super::stage::{charge, has_spent_its_budget, Method, Rewrite};
use super::{
    computation_of, constant_value, is_negation, is_tested_for_its_sign, printed_operations,
    readers, size, splits_into_a_shared_comparison, RuleMba, Step, Tree,
};
use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

const MAX_ADDRESS_STEPS: usize = 8;

fn is_an_address_or_compared(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut seen = BTreeSet::from([vn]);
    let mut pending = vec![(vn, 0)];
    while let Some((vn, steps)) = pending.pop() {
        for user in readers(data, vn) {
            match user.code() {
                CPUI_LOAD | CPUI_STORE if user.get_in(1) == Some(vn) => return true,
                CPUI_PTRADD | CPUI_PTRSUB | CPUI_BRANCHIND | CPUI_CALLIND => return true,
                CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_LESS | CPUI_INT_LESSEQUAL
                | CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL => return true,
                CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_ZEXT | CPUI_INT_SEXT | CPUI_INT_MULT
                | CPUI_COPY | CPUI_CAST | CPUI_MULTIEQUAL
                    if steps < MAX_ADDRESS_STEPS =>
                {
                    pending.extend(
                        user.get_out()
                            .filter(|&out| seen.insert(out))
                            .map(|out| (out, steps + 1)),
                    );
                }
                _ => {}
            }
        }
    }
    false
}

fn extended_value(data: &Funcdata, vn: VarnodeId) -> Option<VarnodeId> {
    match computation_of(data, vn)? {
        (CPUI_INT_ZEXT | CPUI_INT_SEXT, inputs) => inputs.first().copied(),
        _ => None,
    }
}

fn written_size(
    data: &Funcdata,
    vn: VarnodeId,
    dying: &BTreeSet<VarnodeId>,
    known: &mut BTreeMap<VarnodeId, u32>,
) -> u32 {
    if let Some(&size) = known.get(&vn) {
        return size;
    }
    let extended = extended_value(data, vn).filter(|_| dying.contains(&vn));
    if let Some(source) = extended {
        let size = written_size(data, source, dying, known);
        known.insert(vn, size);
        return size;
    }
    let step = dying.contains(&vn).then(|| Step::of(data, vn)).flatten();
    let size = step.map_or(1, |step| {
        let below: u32 = step
            .operands()
            .map(|operand| written_size(data, operand, dying, known))
            .fold(0, u32::saturating_add);
        let own = match step {
            Step::Low(_) | Step::Copy(_) => 0,
            Step::ShiftedLeft(..) | Step::ShiftedRight(..) | Step::ShiftedBy(..) => 2,
            Step::Bin(BinOp::Mul, ..) if is_negation(data, vn) => 0,
            Step::Bin(BinOp::Add, a, b) => {
                let negated = |side| dying.contains(&side) && is_negation(data, side);
                let below_zero = constant_value(data, b)
                    .is_some_and(|c| is_negative(c, calc_mask(size(data, vn))));
                u32::from(!(negated(b) || negated(a) && !below_zero))
            }
            _ => 1,
        };
        below.saturating_add(own)
    });
    known.insert(vn, size);
    size
}

impl Tree {
    fn needs_a_variable(&self, data: &Funcdata, root: ExprId, best: ExprId) -> bool {
        let before = self.reads(root);
        let is_printed_in_place = |vn: VarnodeId| {
            data.vbank().get(vn).is_some_and(|v| v.is_written()) && data.lone_descend(vn).is_some()
        };
        self.reads(best).into_iter().any(|(e, count)| {
            if count < 2 || before.get(&e).is_some_and(|&earlier| earlier > 1) {
                return false;
            }
            match self.algebra.arena.node(e) {
                Node::Const(_) => false,
                Node::Leaf(_) => self
                    .values
                    .get(&e)
                    .or_else(|| self.wide_leaves.get(&e))
                    .copied()
                    .or_else(|| Some(self.extension_of_a_leaf(e)?.1))
                    .is_none_or(is_printed_in_place),
                _ if self.algebra.survivors.contains(&e) => self
                    .values
                    .get(&e)
                    .is_none_or(|&vn| is_printed_in_place(vn)),
                _ => count > 2 || !self.algebra.has_few_terms(e),
            }
        })
    }
}

impl RuleMba {
    pub(super) fn respelled(&mut self, data: &Funcdata, out: VarnodeId) -> Option<Rewrite> {
        if has_spent_its_budget(data)
            || is_tested_for_its_sign(data, out)
            || is_an_address_or_compared(data, out)
            || splits_into_a_shared_comparison(data, out)
        {
            return None;
        }
        if let Some(work) = self
            .unchanged
            .work_of_a_rejected_tree(data, out, Method::Full)
        {
            charge(data, work);
            return None;
        }
        self.respell_a_new_tree(data, out)
    }

    fn respell_a_new_tree(&mut self, data: &Funcdata, out: VarnodeId) -> Option<Rewrite> {
        let mut tree = Tree::of_value(data, out, Method::Full);
        let root = tree.import(data, out, 0);
        charge(data, tree.expanded.len() + 1);
        let root = root.filter(|_| !tree.reads_the_stack_pointer())?;
        let dying = tree.dying(data, out);
        tree.prefer_survivors(data, &dying);
        tree.algebra.survivors.remove(&root);
        let in_source_code = if data.kuna_mba_rewrote {
            None
        } else {
            let cleared = tree.algebra.cleared_after_setting(root);
            if cleared.is_none() {
                return self.unchanged.reject(data, out, &tree);
            }
            cleared
        };
        let operations = printed_operations(data, &dying);
        let written = written_size(data, out, &dying, &mut BTreeMap::new());
        let mut state = DefaultHasher::new();
        (written, data.kuna_mba_rewrote).hash(&mut state);
        tree.fingerprint(root, &dying, operations, (true, true))
            .hash(&mut state);
        let fingerprint = state.finish();
        if self.rejected.contains(&fingerprint) {
            return self.unchanged.reject(data, out, &tree);
        }
        charge(data, tree.algebra.arena.len());
        let best = in_source_code.unwrap_or_else(|| tree.algebra.shortest_spelling(root));
        let printed = tree.algebra.printed_size(best);
        let left = tree.operations(best, &dying, &mut BTreeSet::new());
        let added = tree.added_variables_and_masks(data, best, &dying);
        if printed >= written
            || left + added > operations + usize::from(added == 0)
            || tree.splits_an_input_into_masks(root, best)
            || tree.needs_a_variable(data, root, best)
        {
            self.rejected.insert(fingerprint);
            return self.unchanged.reject(data, out, &tree);
        }
        tree.values.retain(|_, vn| !dying.contains(vn));
        Some(Rewrite {
            tree,
            best,
            dying,
            already_shorter: false,
            left: printed as usize,
        })
    }
}
