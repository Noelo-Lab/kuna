use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::expr::{BinOp, ExprId, Node};
use super::Algebra;

const MAX_CHAIN: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Tap {
    source: ExprId,
    distance: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct BitMap {
    constant: u64,
    taps: Vec<(Tap, u64)>,
}

#[derive(Default)]
pub(super) struct BitMaps {
    of_value: BTreeMap<ExprId, Rc<BitMap>>,
    folding: BTreeSet<ExprId>,
}

impl BitMaps {
    #[cfg(test)]
    pub(super) fn computed(&self) -> usize {
        self.of_value.len()
    }
}

type Rewrites = BTreeMap<ExprId, ExprId>;

fn moved_bits(bits: u64, distance: i32, mask: u64) -> u64 {
    if distance < 0 {
        bits >> distance.unsigned_abs()
    } else {
        bits << distance.unsigned_abs() & mask
    }
}

impl BitMap {
    fn of_constant(constant: u64) -> Self {
        Self {
            constant,
            ..Self::default()
        }
    }

    fn of_unknown(source: ExprId, mask: u64) -> Self {
        let tap = Tap {
            source,
            distance: 0,
        };
        Self {
            constant: 0,
            taps: vec![(tap, mask)],
        }
    }

    #[cfg(test)]
    pub(super) fn evaluate(&self, mask: u64, mut value_of: impl FnMut(ExprId) -> u64) -> u64 {
        self.taps.iter().fold(self.constant, |out, (tap, bits)| {
            out ^ (moved_bits(value_of(tap.source), tap.distance, mask) & bits)
        })
    }

    fn shift_distances(&self) -> usize {
        self.taps
            .iter()
            .map(|(tap, _)| tap.distance)
            .filter(|&distance| distance != 0)
            .collect::<BTreeSet<_>>()
            .len()
    }

    fn support(&self) -> u64 {
        self.taps
            .iter()
            .fold(self.constant, |all, (_, bits)| all | bits)
    }

    fn xor(&self, other: &Self, folded: &mut bool) -> Self {
        *folded |= self.constant & other.constant != 0;
        let mut taps = Vec::with_capacity(self.taps.len() + other.taps.len());
        let (mut left, mut right) = (&self.taps[..], &other.taps[..]);
        while let (Some(&(a, x)), Some(&(b, y))) = (left.first(), right.first()) {
            match a.cmp(&b) {
                Ordering::Less => {
                    taps.push((a, x));
                    left = &left[1..];
                }
                Ordering::Greater => {
                    taps.push((b, y));
                    right = &right[1..];
                }
                Ordering::Equal => {
                    *folded = true;
                    if x != y {
                        taps.push((a, x ^ y));
                    }
                    (left, right) = (&left[1..], &right[1..]);
                }
            }
        }
        taps.extend_from_slice(left);
        taps.extend_from_slice(right);
        Self {
            constant: self.constant ^ other.constant,
            taps,
        }
    }

    fn narrow_taps(&mut self, kept: u64) {
        self.taps.retain_mut(|(_, bits)| {
            *bits &= kept;
            *bits != 0
        });
    }

    fn keeping(mut self, kept: u64) -> Self {
        self.constant &= kept;
        self.narrow_taps(kept);
        self
    }

    fn setting(mut self, ones: u64) -> Self {
        self.constant |= ones;
        self.narrow_taps(!ones);
        self
    }

    fn moved(&self, distance: i32, mask: u64) -> Self {
        let taps = self
            .taps
            .iter()
            .filter_map(|&(tap, bits)| {
                let bits = moved_bits(bits, distance, mask);
                let tap = Tap {
                    distance: tap.distance + distance,
                    ..tap
                };
                (bits != 0).then_some((tap, bits))
            })
            .collect();
        Self {
            constant: moved_bits(self.constant, distance, mask),
            taps,
        }
    }
}

impl Algebra {
    pub(super) fn bit_map(&mut self, e: ExprId) -> Rc<BitMap> {
        if let Some(known) = self.bit_maps.of_value.get(&e) {
            return Rc::clone(known);
        }
        let mask = self.arena.mask();
        let mut folded = false;
        let linear = match self.arena.node(e) {
            Node::Const(c) => Some(BitMap::of_constant(c)),
            Node::Leaf(_) | Node::Amount(_) | Node::ShiftBy(..) => None,
            Node::Not(a) => Some(self.bit_map(a).xor(&BitMap::of_constant(mask), &mut folded)),
            Node::Shr(a, by) => Some(self.moved_map(a, -(by as i32))),
            Node::Shl(a, by) => Some(self.moved_map(a, by as i32)),
            Node::Bin(op, a, b) => self.joined_map(op, a, b, &mut folded),
        };
        let map = Rc::new(linear.unwrap_or_else(|| BitMap::of_unknown(e, mask)));
        self.bit_maps.of_value.insert(e, Rc::clone(&map));
        if folded {
            self.bit_maps.folding.insert(e);
        }
        map
    }

    fn moved_map(&mut self, a: ExprId, distance: i32) -> BitMap {
        self.bit_map(a).moved(distance, self.arena.mask())
    }

    fn joined_map(&mut self, op: BinOp, a: ExprId, b: ExprId, folded: &mut bool) -> Option<BitMap> {
        let owned = |map: Rc<BitMap>| Rc::unwrap_or_clone(map);
        Some(match (op, self.arena.as_constant(b)) {
            (BinOp::And, Some(kept)) => owned(self.bit_map(a)).keeping(kept),
            (BinOp::Or, Some(ones)) => owned(self.bit_map(a)).setting(ones),
            (BinOp::Mul, Some(coef)) if coef.is_power_of_two() => {
                self.moved_map(a, coef.trailing_zeros() as i32)
            }
            (BinOp::And | BinOp::Mul, _) => return None,
            (BinOp::Xor | BinOp::Or | BinOp::Add, _) => {
                let (left, right) = (self.bit_map(a), self.bit_map(b));
                if op != BinOp::Xor && left.support() & right.support() != 0 {
                    return None;
                }
                left.xor(&right, folded)
            }
        })
    }

    fn folds_bits(&mut self, root: ExprId) -> bool {
        self.postorder(root).into_iter().any(|e| {
            self.bit_map(e);
            self.bit_maps.folding.contains(&e)
        })
    }

    pub(super) fn folds_shifted_bits(&mut self, root: ExprId) -> bool {
        self.arena.has_shift() && self.folds_bits(root)
    }

    pub(super) fn respell_shifts(&mut self, root: ExprId, solved: ExprId) -> ExprId {
        if !self.arena.has_shift() {
            return solved;
        }
        let mut best = solved;
        if !self.pushes_shifts
            && (self.shifts_bitwise_values(root) || self.shifts_an_operation_by_a_variable(root))
        {
            self.pushes_shifts = true;
            self.proofs.clear();
            let pushed = self.simplify_once(root);
            best = self.shorter_of(best, pushed);
        }
        let gathered = self.gather_shifts(best);
        best = self.shorter_of(best, gathered);
        if self.folds_bits(root) || best != root && self.folds_bits(best) {
            let starts = [Some(best), Some(root).filter(|&root| root != best)];
            for from in starts.into_iter().flatten() {
                let spelled = self.respelling_of(from);
                best = self.shorter_of(best, spelled);
            }
        }
        if self.operations_of(best) < self.operations_of(root) {
            best
        } else {
            root
        }
    }

    fn shifts_bitwise_values(&self, root: ExprId) -> bool {
        self.postorder(root).into_iter().any(|e| {
            let Node::Shr(a, _) = self.arena.node(e) else {
                return false;
            };
            match self.arena.node(a) {
                Node::Not(_) => true,
                Node::Bin(op, ..) => op.is_bitwise(),
                _ => false,
            }
        })
    }

    pub(super) fn shorter_of(&self, kept: ExprId, other: ExprId) -> ExprId {
        let cost = |e| (self.operations_of(e), self.arena.size(e));
        if cost(other) < cost(kept) {
            other
        } else {
            kept
        }
    }

    pub(super) fn operations_of(&self, root: ExprId) -> usize {
        let is_free = |e| {
            matches!(self.arena.node(e), Node::Const(_) | Node::Leaf(_))
                || self.survivors.contains(&e)
        };
        let mut seen = BTreeSet::new();
        let mut subtracted = BTreeSet::new();
        let mut pending = vec![root];
        while let Some(e) = pending.pop() {
            if is_free(e) || !seen.insert(e) {
                continue;
            }
            if matches!(self.arena.node(e), Node::Bin(BinOp::Add, ..)) {
                subtracted.extend(self.arena.children(e).find(|&child| {
                    self.arena.is_negation(child) && !is_free(child) && !subtracted.contains(&child)
                }));
            }
            pending.extend(self.arena.children(e));
        }
        seen.len() - subtracted.len()
    }

    fn bottom_up(
        &mut self,
        root: ExprId,
        mut f: impl FnMut(&mut Self, ExprId, ExprId) -> ExprId,
    ) -> ExprId {
        let mut done = Rewrites::new();
        for e in self.postorder(root) {
            let out = if self.survivors.contains(&e) {
                e
            } else {
                let rebuilt = self.map_children(e, |_, child| done[&child]);
                f(self, e, rebuilt)
            };
            done.insert(e, out);
        }
        done[&root]
    }

    fn outermost_linear_values(&mut self, root: ExprId) -> BTreeSet<ExprId> {
        let mask = self.arena.mask();
        let mut values = BTreeSet::from([root]);
        for e in self.postorder(root) {
            if *self.bit_map(e) == BitMap::of_unknown(e, mask) {
                values.extend(self.arena.children(e));
            }
        }
        values
    }

    fn respelling_of(&mut self, from: ExprId) -> ExprId {
        if let Some(&known) = self.respellings.get(&from) {
            return known;
        }
        let spelled = self.respell_bits(from);
        let spelled = self.gather_shifts(spelled);
        self.respellings.insert(from, spelled);
        spelled
    }

    fn respell_bits(&mut self, root: ExprId) -> ExprId {
        let outermost = self.outermost_linear_values(root);
        self.bottom_up(root, |algebra, original, e| {
            if !outermost.contains(&original) {
                return e;
            }
            let map = algebra.bit_map(e);
            if map.shift_distances() >= algebra.operations_of(e) {
                return e;
            }
            let spelled = algebra.spell_bits(&map);
            let shorter = algebra.shorter_of(e, spelled);
            if shorter != e && algebra.bit_map(spelled) == map {
                shorter
            } else {
                e
            }
        })
    }

    fn spell_bits(&mut self, map: &BitMap) -> ExprId {
        let (mask, width) = (self.arena.mask(), self.arena.bits() as i32);
        let mut groups: BTreeMap<(i32, u64), Vec<ExprId>> = BTreeMap::new();
        for &(tap, bits) in &map.taps {
            groups
                .entry((tap.distance, bits))
                .or_default()
                .push(tap.source);
        }
        let mut constant = map.constant;
        let mut covered = 0;
        let mut out: Option<ExprId> = None;
        while let Some(((distance, mut bits), sources)) = groups.pop_last() {
            let other_half = groups
                .range((distance - width, 0)..=(distance - width, u64::MAX))
                .find(|(_, these)| **these == sources)
                .map(|(&key, _)| key);
            let value = self.chain_of(BinOp::Xor, &sources);
            let (moved, natural) = match other_half {
                Some(key) => {
                    groups.remove(&key);
                    bits |= key.1;
                    let high = self.moved_value(value, distance);
                    let low = self.moved_value(value, distance - width);
                    (self.arena.bin(BinOp::Or, high, low), mask)
                }
                None => (
                    self.moved_value(value, distance),
                    moved_bits(mask, distance, mask),
                ),
            };
            let term = if bits == natural {
                moved
            } else {
                let flipped = constant & bits == bits;
                let moved = if flipped {
                    constant &= !bits;
                    self.arena.not(moved)
                } else {
                    moved
                };
                let kept = self.arena.constant(bits);
                self.arena.bin(BinOp::And, moved, kept)
            };
            out = Some(self.disjoint_or_xor(out, covered, term, bits));
            covered |= bits;
        }
        let tail = self.arena.constant(constant);
        self.disjoint_or_xor(out, covered, tail, constant)
    }

    fn disjoint_or_xor(
        &mut self,
        out: Option<ExprId>,
        covered: u64,
        value: ExprId,
        bits: u64,
    ) -> ExprId {
        let op = if covered & bits == 0 {
            BinOp::Or
        } else {
            BinOp::Xor
        };
        out.map_or(value, |out| self.arena.bin(op, out, value))
    }

    fn moved_value(&mut self, value: ExprId, distance: i32) -> ExprId {
        let by = distance.unsigned_abs();
        if distance <= 0 {
            return self.arena.shr(value, by);
        }
        self.arena
            .known_product(value, 1 << by)
            .filter(|product| self.survivors.contains(product))
            .unwrap_or_else(|| self.arena.shl(value, by))
    }

    pub(super) fn chain_of(&mut self, op: BinOp, operands: &[ExprId]) -> ExprId {
        match operands {
            [] => self.arena.constant(0),
            [first, rest @ ..] => rest
                .iter()
                .fold(*first, |all, &next| self.arena.bin(op, all, next)),
        }
    }

    fn gather_shifts(&mut self, root: ExprId) -> ExprId {
        if self.survivors.contains(&root) {
            return root;
        }
        self.bottom_up(root, |algebra, _, rebuilt| {
            let gathered = algebra.gather(rebuilt);
            algebra.gather_shifts_by_a_variable(gathered)
        })
    }

    fn gather(&mut self, e: ExprId) -> ExprId {
        if let Some((inner, by)) = self.masked_complement_of_a_shift(e) {
            let inner = self.arena.not(inner);
            return self.arena.shr(inner, by);
        }
        let op = match self.arena.node(e) {
            Node::Bin(op, ..) if op.is_bitwise() => op,
            _ => return e,
        };
        let Some(mut operands) = self.operands_of_chain(op, e) else {
            return e;
        };
        if op == BinOp::And {
            self.drop_masks_implied_by_a_shift(&mut operands);
        }
        let mut shifted: BTreeMap<u32, Vec<ExprId>> = BTreeMap::new();
        let mut rest = Vec::new();
        for operand in operands {
            match self.arena.node(operand) {
                Node::Shr(a, by) if !self.survivors.contains(&operand) => {
                    shifted.entry(by).or_default().push(a)
                }
                _ => rest.push(operand),
            }
        }
        if op == BinOp::And {
            for operand in std::mem::take(&mut rest) {
                match self.complement_of_a_shift(operand) {
                    Some((inner, by)) if shifted.contains_key(&by) => {
                        let flipped = self.arena.not(inner);
                        shifted.entry(by).or_default().push(flipped);
                    }
                    _ => rest.push(operand),
                }
            }
        }
        if shifted.values().all(|inner| inner.len() < 2) {
            return e;
        }
        for (by, inner) in shifted {
            let inner = self.chain_of(op, &inner);
            let inner = self.gather(inner);
            rest.push(self.arena.shr(inner, by));
        }
        self.chain_of(op, &rest)
    }

    fn drop_masks_implied_by_a_shift(&self, operands: &mut Vec<ExprId>) {
        let widest = operands
            .iter()
            .filter_map(|&e| match self.arena.node(e) {
                Node::Shr(_, by) => Some(by),
                _ => None,
            })
            .max();
        if let Some(by) = widest {
            let reach = self.arena.mask() >> by;
            operands.retain(|&e| {
                self.arena
                    .as_constant(e)
                    .is_none_or(|mask| mask & reach != reach)
            });
        }
    }

    fn masked_complement_of_a_shift(&self, e: ExprId) -> Option<(ExprId, u32)> {
        let Node::Bin(BinOp::And, complement, kept) = self.arena.node(e) else {
            return None;
        };
        let (inner, by) = self.complement_of_a_shift(complement)?;
        (self.arena.as_constant(kept) == Some(self.arena.mask() >> by)).then_some((inner, by))
    }

    fn complement_of_a_shift(&self, e: ExprId) -> Option<(ExprId, u32)> {
        let Node::Not(shift) = self.arena.node(e) else {
            return None;
        };
        match self.arena.node(shift) {
            Node::Shr(inner, by) => Some((inner, by)),
            _ => None,
        }
    }

    pub(super) fn operands_of_chain(&self, op: BinOp, top: ExprId) -> Option<Vec<ExprId>> {
        let mut operands = Vec::new();
        let mut pending = vec![top];
        while let Some(e) = pending.pop() {
            match self.arena.node(e) {
                Node::Bin(inner, a, b) if inner == op && !self.survivors.contains(&e) => {
                    pending.extend([b, a])
                }
                _ => operands.push(e),
            }
            if operands.len() + pending.len() > MAX_CHAIN {
                return None;
            }
        }
        Some(operands)
    }
}
