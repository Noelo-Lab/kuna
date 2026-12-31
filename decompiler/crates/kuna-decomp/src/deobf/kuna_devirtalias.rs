use std::collections::{BTreeMap, BTreeSet};

use super::kuna_symexpr::{ExprArena, VarId, VarKind};
use super::kuna_symstate::{State, SymImage};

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
        state.overwrite_all_but(self.image, &same_bytes, |value| arena.free_vars(value).contains(&self.frame));
        state.region_epochs.advance(fresh_epoch(arena), &same_names);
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
