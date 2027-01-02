use std::collections::{BTreeMap, BTreeSet};

use super::kuna_symexpr::{ExprArena, ExprId, ExprKind, VarId, VarKind};
use super::kuna_symstate::{State, SymImage};
use crate::kuna_fasthash::FxHashMap;

type Base = Option<VarId>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Placed {
    Exactly,
    Somewhere,
}

pub struct AliasRule<'a> {
    pub frame: VarId,
    pub image: &'a dyn SymImage,
}

impl AliasRule<'_> {
    pub fn store(&self, state: &mut State, arena: &mut ExprArena, bases: impl IntoIterator<Item = Base>, placed: Placed) {
        let bases: Vec<Base> = bases.into_iter().collect();
        let read_after_an_overwrite = |var: &VarId| matches!(arena.var_info(*var).kind, VarKind::CallOutputAt { .. });
        let may_point_into_globals = bases.iter().flatten().any(read_after_an_overwrite);
        let apart = apart(self.frame, !may_point_into_globals);
        let stored: BTreeSet<Base> = bases.into_iter().filter(|base| !apart.contains(base)).collect();
        if stored.is_empty() {
            return;
        }
        let written_exactly = placed == Placed::Exactly && stored.len() == 1;
        let same_names = if written_exactly { &apart | &stored } else { apart.clone() };
        let same_bytes = if written_exactly || placed == Placed::Somewhere { &apart | &stored } else { apart };
        let mut values = FrameValues::new(arena, self.frame);
        state.overwrite_regions(self.image, &same_bytes, Some(self.frame), |e| values.contains_frame(e));
        state.region_epochs.advance(fresh_epoch(arena), &same_names);
    }
}

/// During one overwrite, shared subexpressions answer the same frame
/// membership question for every cell and every affected region.
struct FrameValues<'a> {
    arena: &'a ExprArena,
    frame: VarId,
    known: FxHashMap<ExprId, bool>,
    pending: Vec<ExprId>,
}

impl<'a> FrameValues<'a> {
    fn new(arena: &'a ExprArena, frame: VarId) -> Self {
        Self { arena, frame, known: FxHashMap::default(), pending: Vec::new() }
    }

    fn contains_frame(&mut self, value: ExprId) -> bool {
        if let Some(&answer) = self.known.get(&value) {
            return answer;
        }
        self.pending.push(value);
        while let Some(&node) = self.pending.last() {
            let mut missing = None;
            let mut check = |child| match self.known.get(&child) {
                Some(&yes) => yes,
                None => {
                    missing = Some(child);
                    false
                }
            };
            let yes = match *self.arena.kind(node) {
                ExprKind::Const(_) => false,
                ExprKind::Var(v) => v == self.frame,
                ExprKind::Un(_, a) | ExprKind::SubPiece(a, _) => check(a),
                ExprKind::Bin(_, a, b) | ExprKind::Piece(a, b) => check(a) || check(b),
                ExprKind::Ite(c, a, b) => check(c) || check(a) || check(b),
            };
            if let Some(child) = missing.filter(|_| !yes) {
                self.pending.push(child);
            } else {
                self.known.insert(node, yes);
                self.pending.pop();
            }
        }
        self.known[&value]
    }
}

fn apart(frame: VarId, globals: bool) -> BTreeSet<Base> {
    std::iter::once(Some(frame)).chain(globals.then_some(None)).collect()
}

pub fn renew_overwritten(state: &mut State, frame: VarId, epoch: u64) {
    state.region_epochs.advance(epoch, &apart(frame, true));
}

pub fn fresh_epoch(arena: &mut ExprArena) -> u64 {
    let fresh = arena.unknown(1);
    (1u64 << 63) | arena.as_var(fresh).unwrap_or(0) as u64
}

#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct RegionEpochs {
    elsewhere: Option<u64>,
    by_base: BTreeMap<Base, Option<u64>>,
}

impl RegionEpochs {
    pub fn of(&self, base: Base) -> Option<u64> {
        self.by_base.get(&base).copied().unwrap_or(self.elsewhere)
    }

    pub fn advance(&mut self, epoch: u64, unchanged: &BTreeSet<Base>) {
        self.by_base = unchanged.iter().map(|&base| (base, self.of(base))).collect();
        self.elsewhere = Some(epoch);
    }

    pub fn release(&mut self, base: Base) {
        if self.of(base).is_some() {
            self.by_base.insert(base, None);
        }
    }

    pub fn joined(&self, other: &RegionEpochs, arena: &mut ExprArena) -> RegionEpochs {
        if self == other {
            return self.clone();
        }
        let epoch = fresh_epoch(arena);
        let meet = |ours: Option<u64>, theirs: Option<u64>| if ours == theirs { ours } else { Some(epoch) };
        let bases = self.by_base.keys().chain(other.by_base.keys());
        RegionEpochs {
            elsewhere: meet(self.elsewhere, other.elsewhere),
            by_base: bases.map(|&base| (base, meet(self.of(base), other.of(base)))).collect(),
        }
    }
}

#[cfg(test)]
mod tests;
