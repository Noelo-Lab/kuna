use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode::CPUI_LOAD;
use kuna_num::pcoderaw::VarnodeData;

use super::super::super::kuna_symemu::{RawOp, Space};
use super::super::facts::{At, Facts, Loc, Val};
use super::{leaving, space_of, Exit, Successor, Walker};

pub(super) struct Choices {
    from: Loc,
    results: Vec<(u64, u64)>,
}

impl Choices {
    pub(super) fn results(&self) -> Rc<Vec<u64>> {
        let distinct: BTreeSet<u64> = self.results.iter().map(|&(_, result)| result).collect();
        Rc::new(distinct.into_iter().collect())
    }

    fn same(from: Loc, values: &[u64]) -> Self {
        let results = values.iter().map(|&value| (value, value)).collect();
        Choices { from, results }
    }
}

impl Walker<'_> {
    pub(super) fn choices_stored(&self, facts: &Facts, op: &RawOp) -> Option<Choices> {
        let from = self.location(&op.ins[2])?;
        Some(Choices::same(from, &facts.choices(from)?))
    }

    pub(super) fn choices_computed(&self, facts: &Facts, op: &RawOp) -> Option<Choices> {
        let out = op.out.as_ref()?;
        if op.opc == CPUI_LOAD {
            let from = self.slot_at(facts, &op.ins[1], out.size)?;
            return Some(Choices::same(from, &facts.choices(from)?));
        }
        let unknown = |vn: &&VarnodeData| !self.value(facts, vn).is_constant();
        let mut unknown = op.ins.iter().filter(unknown);
        let (Some(chosen), None) = (unknown.next(), unknown.next()) else {
            return None;
        };
        let too_wide = out.size > 8 || op.ins.iter().any(|vn| vn.size > 8);
        if too_wide || space_of(chosen) == Space::Const {
            return None;
        }
        let from = self.location(chosen)?;
        let result = |value: u64| {
            let inputs = op.ins.iter().map(|vn| match self.value(facts, vn) {
                Val::Const(c) => c,
                _ => value,
            });
            let inputs: Vec<u64> = inputs.collect();
            let found = (self.evaluate)(op.opc, out.size, op.ins[0].size, &inputs)?;
            Some((value, found & calc_mask(out.size as i32)))
        };
        let values = facts.choices(from)?;
        let results: Option<Vec<(u64, u64)>> = values.iter().map(|&value| result(value)).collect();
        Some(Choices {
            from,
            results: results?,
        })
    }

    pub(super) fn one_by_one(
        &self,
        to: Loc,
        on: &VarnodeData,
        choices: &Choices,
        next: At,
        facts: &Facts,
    ) -> Exit<Successor> {
        let mut sources: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for &(value, result) in &choices.results {
            sources.entry(result).or_default().push(value);
        }
        let given = |result: u64, from: &[u64]| {
            let mut facts = facts.clone();
            if let [only] = from {
                facts.write(choices.from, Val::Const(*only));
            }
            facts.write(to, Val::Const(result));
            leaving(next, facts)
        };
        let mut cases: Vec<(u64, Successor)> = sources
            .iter()
            .map(|(&result, from)| (result, given(result, from)))
            .collect();
        match cases.pop() {
            Some((_, other)) => Exit::Switch {
                on: on.clone(),
                cases,
                other,
            },
            None => Exit::Jump(leaving(next, facts.clone())),
        }
    }
}
