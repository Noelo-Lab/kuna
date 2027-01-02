use super::*;
use crate::kuna_fasthash::{FxHashMap, FxHashSet};

const ORDINARY: [fn(u128) -> u128; 5] = [|_| 0, |_| 1, |_| u128::MAX, |r| r & 0x7f, |r| r & 0xffff];
const FIRST_POINT: usize = ID_SAMPLES + 8;
const MAX_KEPT: usize = 1 << 18;
const MAX_NEW_NODES: usize = 1 << 16;

type Values = [u128; ORDINARY.len()];

#[derive(Default)]
pub(super) struct OrdinaryValues {
    of: FxHashMap<ExprId, Option<Values>>,
}

impl ExprArena {
    pub fn certain_affine(&mut self, e: ExprId) -> Option<(Option<VarId>, i128)> {
        if let Some(exact) = self.affine(e) {
            return Some(exact);
        }
        let claim = self.probe_non_affine(e)?;
        (!self.refuted_by_ordinary_values(e, claim)).then_some(claim)
    }

    fn refuted_by_ordinary_values(&mut self, e: ExprId, (base, k): (Option<VarId>, i128)) -> bool {
        let Some(values) = self.ordinary_values(e) else {
            return false;
        };
        let m = mask(self.size(e));
        let from = base.map_or([0; ORDINARY.len()], |v| self.ordinary_inputs(v));
        values != from.map(|b| b.wrapping_add(k as u128) & m)
    }

    fn ordinary_values(&mut self, e: ExprId) -> Option<Values> {
        if self.ordinary.of.len() > MAX_KEPT {
            self.ordinary.of.clear();
        }
        if let Some(&values) = self.ordinary.of.get(&e) {
            return values;
        }
        let mut known = std::mem::take(&mut self.ordinary.of);
        if let Some(new) = self.nodes_outside(e, &known) {
            self.charge(Work::Eval, (new.len() * ORDINARY.len()) as u64);
            for x in new {
                let values = self.ordinary_node(x, &known);
                known.insert(x, values);
            }
        }
        let values = known.get(&e).copied().flatten();
        self.ordinary.of = known;
        values
    }

    fn nodes_outside(
        &self,
        e: ExprId,
        known: &FxHashMap<ExprId, Option<Values>>,
    ) -> Option<Vec<ExprId>> {
        let mut new: FxHashSet<ExprId> = FxHashSet::default();
        let mut operands_first = Vec::new();
        let mut stack = vec![(e, false)];
        while let Some((x, expanded)) = stack.pop() {
            if expanded {
                operands_first.push(x);
                continue;
            }
            if known.contains_key(&x) || !new.insert(x) {
                continue;
            }
            if new.len() > MAX_NEW_NODES {
                return None;
            }
            stack.push((x, true));
            match *self.kind(x) {
                ExprKind::Const(_) | ExprKind::Var(_) => {}
                ExprKind::Un(_, a) | ExprKind::SubPiece(a, _) => stack.push((a, false)),
                ExprKind::Bin(_, a, b) | ExprKind::Piece(a, b) => {
                    stack.extend([(a, false), (b, false)])
                }
                ExprKind::Ite(c, a, b) => stack.extend([(c, false), (a, false), (b, false)]),
            }
        }
        Some(operands_first)
    }

    fn ordinary_node(
        &self,
        x: ExprId,
        known: &FxHashMap<ExprId, Option<Values>>,
    ) -> Option<Values> {
        let size = self.size(x);
        let m = mask(size);
        let of = |operand: ExprId| known.get(&operand).copied().flatten();
        let mut out = [0; ORDINARY.len()];
        match *self.kind(x) {
            ExprKind::Const(c) => out.fill(c & m),
            ExprKind::Var(v) => out = self.ordinary_inputs(v).map(|value| value & m),
            ExprKind::Un(opc, a) => {
                for (o, value) in out.iter_mut().zip(of(a)?) {
                    *o = fold_un(opc, size, value, self.size(a))?;
                }
            }
            ExprKind::Bin(opc, a, b) => {
                for (o, (left, right)) in out.iter_mut().zip(of(a)?.into_iter().zip(of(b)?)) {
                    *o = fold_bin(opc, size, left, self.size(a), right, self.size(b))?;
                }
            }
            ExprKind::SubPiece(a, off) => out = of(a)?.map(|value| (value >> (8 * off as u32)) & m),
            ExprKind::Piece(high, low) => {
                let shift = bits(self.size(low));
                for (o, (high, low)) in out.iter_mut().zip(of(high)?.into_iter().zip(of(low)?)) {
                    *o = ((high << shift) | low) & m;
                }
            }
            ExprKind::Ite(c, a, b) => {
                let arms = of(a)?.into_iter().zip(of(b)?);
                for (o, (c, (a, b))) in out.iter_mut().zip(of(c)?.into_iter().zip(arms)) {
                    *o = if c & 1 == 1 { a } else { b };
                }
            }
        }
        Some(out)
    }

    fn ordinary_inputs(&self, v: VarId) -> Values {
        let info = &self.vars[v as usize];
        let (free, ones) = self.input_bits(v as ExprId, true, self.sp_bound);
        std::array::from_fn(|i| {
            let sampled = Self::sample_bits(v as u64, FIRST_POINT + i, info.size, free, ones);
            if info.pointer {
                sampled
            } else {
                (ORDINARY[i](sampled) & free) | ones
            }
        })
    }
}

#[cfg(test)]
mod tests;
