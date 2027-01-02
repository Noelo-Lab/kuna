use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use kuna_num::opcodes::OpCode::{CPUI_INT_SEXT, CPUI_INT_ZEXT};

use super::super::kuna_symexpr::{ExprArena, ExprId, ExprKind, VarId, VarKind};
use crate::kuna_fasthash::FxHashMap;

const MAX_DEPTH: u32 = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Origins {
    pub(super) entry: bool,
    pub(super) leftover: bool,
}

pub(super) struct Lane<'a> {
    arena: &'a ExprArena,
    sources: &'a BTreeMap<VarId, Option<BTreeSet<ExprId>>>,
    returned: &'a [(u64, u8)],
    seen: BTreeSet<(VarId, u8, u8, u64)>,
    deepest_held: FxHashMap<(ExprId, u8, u8, u64), u32>,
    met: Origins,
}

impl<'a> Lane<'a> {
    pub(super) fn never_defined(
        arena: &'a ExprArena,
        sources: &'a BTreeMap<VarId, Option<BTreeSet<ExprId>>>,
        returned: &'a [(u64, u8)],
        e: ExprId,
        at: u64,
    ) -> Option<Origins> {
        let mut lane = Lane { arena, sources, returned, seen: BTreeSet::new(), deepest_held: FxHashMap::default(), met: Origins::default() };
        lane.holds_nothing(e, 0..arena.size(e), at, 0).then_some(lane.met)
    }

    fn returns_in(&self, byte: u64) -> bool {
        self.returned.iter().any(|&(start, size)| (start..start + size as u64).contains(&byte))
    }

    fn holds_nothing(&mut self, e: ExprId, bytes: Range<u8>, at: u64, depth: u32) -> bool {
        if depth > MAX_DEPTH || bytes.end > self.arena.size(e) {
            return false;
        }
        if matches!(self.arena.kind(e), ExprKind::Var(_) | ExprKind::Const(_)) {
            return self.check_value(e, bytes, at, depth);
        }
        // A successful visit has already contributed all its origins. A
        // deeper visit has less budget left and must be checked again.
        let key = (e, bytes.start, bytes.end, at);
        if self.deepest_held.get(&key).is_some_and(|&held| depth <= held) {
            return true;
        }
        if !self.check_value(e, bytes, at, depth) {
            return false;
        }
        let held = self.deepest_held.entry(key).or_insert(depth);
        *held = depth.max(*held);
        true
    }

    fn check_value(&mut self, e: ExprId, bytes: Range<u8>, at: u64, depth: u32) -> bool {
        match *self.arena.kind(e) {
            ExprKind::Var(v) => match self.arena.var_info(v).kind {
                VarKind::InitReg { offset } if offset + bytes.start as u64 == at => {
                    self.met.entry = true;
                    true
                }
                VarKind::CallClobber { .. } => {
                    self.met.leftover = true;
                    true
                }
                VarKind::CallClobberAt { offset, .. } if !self.returns_in(offset + bytes.start as u64) => {
                    self.met.leftover = true;
                    true
                }
                VarKind::Merged { .. } => {
                    if !self.seen.insert((v, bytes.start, bytes.end, at)) {
                        return true;
                    }
                    let sources = self.sources;
                    let Some(Some(values)) = sources.get(&v) else { return false };
                    values.iter().all(|&value| self.holds_nothing(value, bytes.clone(), at, depth + 1))
                }
                _ => false,
            },
            ExprKind::Piece(high, low) => {
                let split = self.arena.size(low);
                let high_at = at + split.saturating_sub(bytes.start) as u64;
                (bytes.end <= split || self.holds_nothing(high, bytes.start.saturating_sub(split)..bytes.end - split, high_at, depth + 1))
                    && (bytes.start >= split || self.holds_nothing(low, bytes.start..bytes.end.min(split), at, depth + 1))
            }
            ExprKind::SubPiece(x, off) => self.holds_nothing(x, bytes.start + off..bytes.end + off, at, depth + 1),
            ExprKind::Un(CPUI_INT_ZEXT | CPUI_INT_SEXT, x) => self.holds_nothing(x, bytes, at, depth + 1),
            ExprKind::Ite(_, a, b) => [a, b].into_iter().all(|arm| self.holds_nothing(arm, bytes.clone(), at, depth + 1)),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests;
