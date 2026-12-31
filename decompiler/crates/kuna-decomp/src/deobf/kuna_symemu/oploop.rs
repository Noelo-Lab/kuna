use std::collections::BTreeSet;

use super::super::kuna_symexpr::sext;
use super::*;

const MAX_PASSES: usize = 128;

pub(super) fn max_steps(insn: &LiftedInsn) -> usize {
    MAX_PASSES * insn.ops.len() + 16
}

pub(super) fn is_relative(op: &RawOp) -> bool {
    matches!(op.opc, CPUI_BRANCH | CPUI_CBRANCH)
        && op.ins[0].space.as_ref().map(classify_space) == Some(Space::Const)
}

pub(super) fn relative_target(insn: &LiftedInsn, pc: usize) -> Option<usize> {
    let to = &insn.ops[pc].ins[0];
    let distance = sext(u128::from(to.offset), to.size.clamp(1, 8) as u8);
    let target = usize::try_from(pc as i128 + distance).ok()?;
    (target <= insn.ops.len()).then_some(target)
}

fn successors(insn: &LiftedInsn, pc: usize) -> Vec<usize> {
    let Some(op) = insn.ops.get(pc) else {
        return Vec::new();
    };
    let jumped = is_relative(op).then(|| relative_target(insn, pc)).flatten();
    let falls_through = !matches!(
        op.opc,
        CPUI_BRANCH | CPUI_BRANCHIND | CPUI_CALL | CPUI_CALLIND | CPUI_RETURN
    );
    jumped
        .into_iter()
        .chain(falls_through.then_some(pc + 1))
        .collect()
}

fn reached_from(insn: &LiftedInsn, pc: usize) -> BTreeSet<usize> {
    let mut reached = BTreeSet::new();
    let mut open = successors(insn, pc);
    while let Some(at) = open.pop() {
        if reached.insert(at) {
            open.extend(successors(insn, at));
        }
    }
    reached
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct OpLoop {
    pub(super) body: BTreeSet<usize>,
    pub(super) exits: BTreeSet<usize>,
}

impl OpLoop {
    pub(super) fn around(insn: &LiftedInsn, pc: usize) -> Option<Self> {
        let mut body = reached_from(insn, pc);
        if !body.contains(&pc) {
            return None;
        }
        body.retain(|&at| reached_from(insn, at).contains(&pc));
        let exits = body
            .iter()
            .flat_map(|&at| successors(insn, at))
            .filter(|at| !body.contains(at))
            .collect();
        Some(OpLoop { body, exits })
    }

    pub(super) fn only_computes(&self, insn: &LiftedInsn) -> bool {
        self.body.iter().all(|&at| {
            let op = &insn.ops[at];
            match op.opc {
                CPUI_BRANCH | CPUI_CBRANCH => is_relative(op),
                CPUI_STORE | CPUI_CALLOTHER => false,
                _ => op
                    .out
                    .as_ref()
                    .and_then(|out| out.space.as_ref())
                    .map(classify_space)
                    .is_some_and(|space| matches!(space, Space::Register | Space::Unique)),
            }
        })
    }
}
