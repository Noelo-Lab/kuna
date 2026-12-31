use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::calc_mask;

use super::expr::{Arena, BinOp, ExprId, Node};
use super::greybox::low_mask_covering;
use super::shiftby::Toward;
use super::{size, Algebra, Tree};
use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

const MAX_SPLIT_BITS: u32 = 12;
const MAX_STEPS: u64 = 1 << 19;
const STEPS_PER_UNIT_OF_WORK: u64 = 64;
const FEW_BITS: u32 = 6;

pub(super) type AmountValues = BTreeMap<ExprId, ExprId>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Known {
    zeros: u64,
    ones: u64,
}

fn low(bits: u32) -> u64 {
    1u64.checked_shl(bits).map_or(u64::MAX, |next| next - 1)
}

impl Known {
    const NOTHING: Self = Self { zeros: 0, ones: 0 };

    fn exactly(value: u64) -> Self {
        Self {
            zeros: !value,
            ones: value,
        }
    }

    fn within(self, mask: u64) -> Self {
        Self {
            zeros: self.zeros | !mask,
            ones: self.ones & mask,
        }
    }

    fn value(self) -> Option<u64> {
        (self.zeros | self.ones == u64::MAX).then_some(self.ones)
    }

    fn may_be_set(self) -> u64 {
        !self.zeros
    }

    fn in_both(self, other: Self) -> Self {
        Self {
            zeros: self.zeros & other.zeros,
            ones: self.ones & other.ones,
        }
    }

    fn not(self) -> Self {
        Self {
            zeros: self.ones,
            ones: self.zeros,
        }
    }

    fn sum(self, other: Self) -> Self {
        let largest = self.may_be_set().wrapping_add(other.may_be_set());
        let smallest = self.ones.wrapping_add(other.ones);
        let carry_is_0 = !(largest ^ self.zeros ^ other.zeros);
        let carry_is_1 = smallest ^ self.ones ^ other.ones;
        let known =
            (self.zeros | self.ones) & (other.zeros | other.ones) & (carry_is_0 | carry_is_1);
        Self {
            zeros: !smallest & known,
            ones: smallest & known,
        }
    }

    fn product(self, other: Self) -> Self {
        let known_low = |k: Self| (k.zeros | k.ones).trailing_ones();
        let zero_low = |k: Self| k.zeros.trailing_ones();
        let bits = (known_low(self) + zero_low(other)).min(known_low(other) + zero_low(self));
        let part = |k: Self| k.ones & low(known_low(k));
        let product = part(self).wrapping_mul(part(other));
        Self {
            zeros: !product & low(bits),
            ones: product & low(bits),
        }
    }

    fn joined(self, op: BinOp, other: Self) -> Self {
        match op {
            BinOp::And => Self {
                zeros: self.zeros | other.zeros,
                ones: self.ones & other.ones,
            },
            BinOp::Or => Self {
                zeros: self.zeros & other.zeros,
                ones: self.ones | other.ones,
            },
            BinOp::Xor => Self {
                zeros: self.zeros & other.zeros | self.ones & other.ones,
                ones: self.zeros & other.ones | self.ones & other.zeros,
            },
            BinOp::Add => self.sum(other),
            BinOp::Mul => self.product(other),
        }
    }

    fn shifted(self, toward: Toward, by: u64, mask: u64) -> Self {
        if by >= u64::from(mask.count_ones()) {
            return Self::exactly(0);
        }
        match toward {
            Toward::Left => Self {
                zeros: self.zeros << by | low(by as u32),
                ones: self.ones << by,
            },
            Toward::Right => Self {
                zeros: self.zeros >> by | !(u64::MAX >> by),
                ones: self.ones >> by,
            },
        }
    }

    fn shifted_by(self, toward: Toward, by: Self, mask: u64) -> Self {
        if let Some(by) = by.value() {
            return self.shifted(toward, by, mask);
        }
        let least = by.ones;
        if least >= u64::from(mask.count_ones()) {
            return Self::exactly(0);
        }
        let zeros = match toward {
            Toward::Left => low((self.zeros.trailing_ones() + least as u32).min(u64::BITS)),
            Toward::Right => !(self.may_be_set_below() >> least),
        };
        Self { zeros, ones: 0 }
    }

    fn may_be_set_below(self) -> u64 {
        low_mask_covering(self.may_be_set())
    }
}

enum Instruction {
    Is(Known),
    Split(u64),
    Same(usize),
    Not(usize),
    Bin(BinOp, usize, usize),
    Shift(Toward, usize, u32),
    ShiftBy(Toward, usize, usize),
}

#[derive(Clone, Copy)]
struct Fact {
    known: Known,
    first_is_enough: bool,
    second_is_enough: bool,
}

struct Facts(BTreeMap<ExprId, Fact>);

impl Facts {
    fn constant(&self, e: ExprId) -> Option<u64> {
        self.0.get(&e)?.known.value()
    }
}

struct Cone<'a> {
    arena: &'a Arena,
    amounts: &'a AmountValues,
    order: Vec<ExprId>,
}

impl<'a> Cone<'a> {
    fn below(arena: &'a Arena, amounts: &'a AmountValues, root: ExprId) -> Self {
        let mut cone = Self {
            arena,
            amounts,
            order: Vec::new(),
        };
        let mut seen = BTreeSet::new();
        let mut stack = vec![(root, false)];
        while let Some((e, expanded)) = stack.pop() {
            if expanded {
                cone.order.push(e);
            } else if seen.insert(e) {
                stack.push((e, true));
                stack.extend(cone.reads(e).map(|read| (read, false)));
            }
        }
        cone
    }

    fn reads(&self, e: ExprId) -> impl Iterator<Item = ExprId> {
        let amount = match self.arena.node(e) {
            Node::ShiftBy(_, _, by) => Some(by),
            Node::Amount(_) => self.amounts.get(&e).copied(),
            _ => None,
        };
        self.arena.children(e).chain(amount)
    }

    fn has_a_shift_by_a_known_value(&self) -> bool {
        self.order.iter().any(|e| self.amounts.contains_key(e))
    }

    fn split(&self, through_shifts: bool) -> Option<BTreeMap<ExprId, u64>> {
        let mask = self.arena.mask();
        let mut wanted: BTreeMap<ExprId, u64> = BTreeMap::new();
        for &e in self.order.iter().rev() {
            let bits = wanted.get(&e).copied().unwrap_or(0);
            let mut want = |read: ExprId, bits: u64| {
                *wanted.entry(read).or_insert(0) |= bits & mask;
            };
            match self.arena.node(e) {
                Node::Const(_) | Node::Leaf(_) => {}
                Node::Amount(_) => {
                    if let Some(&value) = self.amounts.get(&e) {
                        want(value, u64::MAX);
                    }
                }
                Node::Not(a) => want(a, bits),
                Node::Shl(a, by) => want(a, bits >> by),
                Node::Shr(a, by) => want(a, bits << by),
                Node::ShiftBy(toward, a, _) => {
                    if through_shifts && toward == Toward::Left {
                        want(a, low_mask_covering(bits));
                    }
                }
                Node::Bin(op, a, b) => match (op, self.arena.as_constant(b)) {
                    (BinOp::And, Some(kept)) => {
                        let few = through_shifts && kept.count_ones() <= FEW_BITS;
                        want(a, if few { kept } else { bits & kept });
                    }
                    (BinOp::Or, Some(set)) => want(a, bits & !set),
                    (BinOp::Mul, Some(by)) => {
                        want(a, low_mask_covering(bits) >> by.trailing_zeros().min(63));
                    }
                    _ => {
                        let bits = if op.is_bitwise() {
                            bits
                        } else {
                            low_mask_covering(bits)
                        };
                        want(a, bits);
                        want(b, bits);
                    }
                },
            }
        }
        wanted.retain(|&e, bits| *bits != 0 && matches!(self.arena.node(e), Node::Leaf(_)));
        let total: u32 = wanted.values().map(|bits| bits.count_ones()).sum();
        (total <= MAX_SPLIT_BITS).then_some(wanted)
    }

    fn compiled(&self, split: &BTreeMap<ExprId, u64>) -> Vec<Instruction> {
        let places: BTreeMap<ExprId, usize> = self
            .order
            .iter()
            .enumerate()
            .map(|(at, &e)| (e, at))
            .collect();
        let mask = self.arena.mask();
        let compile = |&e: &ExprId| match self.arena.node(e) {
            Node::Const(c) => Instruction::Is(Known::exactly(c)),
            Node::Leaf(_) => match split.get(&e) {
                Some(&bits) => Instruction::Split(bits),
                None => Instruction::Is(Known::NOTHING.within(mask)),
            },
            Node::Amount(_) => match self.amounts.get(&e) {
                Some(value) => Instruction::Same(places[value]),
                None => Instruction::Is(Known::NOTHING.within(mask)),
            },
            Node::Not(a) => Instruction::Not(places[&a]),
            Node::Bin(op, a, b) => Instruction::Bin(op, places[&a], places[&b]),
            Node::Shl(a, by) => Instruction::Shift(Toward::Left, places[&a], by),
            Node::Shr(a, by) => Instruction::Shift(Toward::Right, places[&a], by),
            Node::ShiftBy(toward, a, by) => Instruction::ShiftBy(toward, places[&a], places[&by]),
        };
        self.order.iter().map(compile).collect()
    }

    fn facts(&self, split: &BTreeMap<ExprId, u64>, steps: &mut u64) -> Option<Facts> {
        let mask = self.arena.mask();
        let bits: u32 = split.values().map(|bits| bits.count_ones()).sum();
        *steps = steps.checked_sub((self.order.len() as u64) << bits)?;
        let program = self.compiled(split);
        let mut known = vec![Known::NOTHING; program.len()];
        let mut facts: Vec<Option<Fact>> = vec![None; program.len()];
        for case in 0..1u64 << bits {
            let mut unread = case;
            let mut any_holds = false;
            for (at, instruction) in program.iter().enumerate() {
                let (mut first_is_enough, mut second_is_enough) = (false, false);
                let here = match *instruction {
                    Instruction::Is(known) => known,
                    Instruction::Split(bits) => {
                        let mut chosen = 0;
                        let mut left = bits;
                        while left != 0 {
                            let bit = left & left.wrapping_neg();
                            chosen |= if unread & 1 == 1 { bit } else { 0 };
                            unread >>= 1;
                            left ^= bit;
                        }
                        Known {
                            zeros: bits & !chosen,
                            ones: chosen,
                        }
                    }
                    Instruction::Same(a) => known[a],
                    Instruction::Not(a) => known[a].not(),
                    Instruction::Bin(op, a, b) => {
                        let (a, b) = (known[a], known[b]);
                        let adds_nothing = |to: Known, more: Known| match op {
                            BinOp::Or => more.may_be_set() & !to.ones == 0,
                            BinOp::And => !more.ones & mask & !to.zeros == 0,
                            _ => false,
                        };
                        first_is_enough = adds_nothing(a, b);
                        second_is_enough = adds_nothing(b, a);
                        a.joined(op, b)
                    }
                    Instruction::Shift(toward, a, by) => known[a].shifted(toward, by.into(), mask),
                    Instruction::ShiftBy(toward, a, by) => {
                        known[a].shifted_by(toward, known[by], mask)
                    }
                }
                .within(mask);
                known[at] = here;
                let fact = match facts[at] {
                    Some(earlier) => Fact {
                        known: earlier.known.in_both(here),
                        first_is_enough: earlier.first_is_enough && first_is_enough,
                        second_is_enough: earlier.second_is_enough && second_is_enough,
                    },
                    None => Fact {
                        known: here,
                        first_is_enough,
                        second_is_enough,
                    },
                };
                any_holds |= !matches!(instruction, Instruction::Is(_))
                    && (fact.known.value().is_some()
                        || fact.first_is_enough
                        || fact.second_is_enough);
                facts[at] = Some(fact);
            }
            if !any_holds {
                return None;
            }
        }
        let facts = self.order.iter().copied().zip(facts);
        Some(Facts(
            facts.filter_map(|(e, fact)| Some((e, fact?))).collect(),
        ))
    }
}

impl Algebra {
    fn rewritten_by(&mut self, facts: &Facts, e: ExprId, done: &mut AmountValues) -> ExprId {
        if let Some(&out) = done.get(&e) {
            return out;
        }
        let fact = facts.0.get(&e).copied();
        let out = match (self.arena.node(e), facts.constant(e)) {
            (Node::Const(_), _) => e,
            (_, Some(value)) => self.arena.constant(value),
            (Node::Bin(_, a, _), _) if fact.is_some_and(|f| f.first_is_enough) => {
                self.rewritten_by(facts, a, done)
            }
            (Node::Bin(_, _, b), _) if fact.is_some_and(|f| f.second_is_enough) => {
                self.rewritten_by(facts, b, done)
            }
            (Node::ShiftBy(toward, a, by), _) if facts.constant(by).is_some() => {
                let a = self.rewritten_by(facts, a, done);
                let by = facts.constant(by).unwrap_or(0);
                match toward {
                    _ if by >= u64::from(self.arena.bits()) => self.arena.constant(0),
                    _ if by == 0 => a,
                    Toward::Left => self.arena.shifted_left(a, by),
                    Toward::Right => self.arena.shr(a, by as u32),
                }
            }
            _ => self.map_children(e, |algebra, child| algebra.rewritten_by(facts, child, done)),
        };
        done.insert(e, out);
        out
    }

    pub(super) fn settled_in_every_case(
        &mut self,
        amounts: &AmountValues,
        e: ExprId,
        steps: &mut u64,
        done: &mut AmountValues,
    ) -> ExprId {
        if let Some(&out) = done.get(&e) {
            return out;
        }
        let mut is_too_wide = false;
        for through_shifts in [false, true] {
            let cone = Cone::below(&self.arena, amounts, e);
            if !cone.has_a_shift_by_a_known_value() {
                return e;
            }
            let Some(split) = cone.split(through_shifts) else {
                is_too_wide = true;
                break;
            };
            let Some(facts) = cone.facts(&split, steps) else {
                continue;
            };
            let out = self.rewritten_by(&facts, e, &mut BTreeMap::new());
            if out != e {
                done.insert(e, out);
                return out;
            }
        }
        let mut out = e;
        if is_too_wide {
            out = self.map_children(e, |algebra, child| {
                algebra.settled_in_every_case(amounts, child, steps, done)
            });
        }
        done.insert(e, out);
        out
    }
}

impl Tree {
    fn whole_amounts(&mut self, data: &Funcdata) -> AmountValues {
        let sources: Vec<(ExprId, VarnodeId)> = self.amounts.sources().collect();
        let mut values = AmountValues::new();
        for (amount, by) in sources {
            let Some(value) = self.algebra.arena.value_of_an_amount(amount) else {
                continue;
            };
            if size(data, by) <= self.width {
                let arena = &mut self.algebra.arena;
                let kept = arena.constant(calc_mask(size(data, by)));
                values.insert(amount, arena.bin(BinOp::And, value, kept));
            }
        }
        values
    }

    pub(super) fn settle_shifts(&mut self, data: &Funcdata, root: ExprId) -> ExprId {
        if self.amounts.is_empty() || self.reads_the_stack_pointer() {
            return root;
        }
        self.read_the_amounts(data);
        let mut amounts = self.whole_amounts(data);
        let is_kept = |&e: &ExprId| self.algebra.may_hold_a_kept_predicate(e);
        if is_kept(&root) || amounts.values().any(is_kept) {
            return root;
        }
        let mut steps = MAX_STEPS;
        let innermost_first: Vec<ExprId> = amounts.keys().rev().copied().collect();
        for amount in innermost_first {
            let value = amounts[&amount];
            let value = self.algebra.settled_in_every_case(
                &amounts,
                value,
                &mut steps,
                &mut BTreeMap::new(),
            );
            amounts.insert(amount, value);
        }
        let settled =
            self.algebra
                .settled_in_every_case(&amounts, root, &mut steps, &mut BTreeMap::new());
        super::stage::charge(
            data,
            ((MAX_STEPS - steps) / STEPS_PER_UNIT_OF_WORK) as usize,
        );
        settled
    }

    pub(super) fn amounts_no_longer_read(
        &self,
        data: &Funcdata,
        before: ExprId,
        after: ExprId,
    ) -> usize {
        let read = |root| -> BTreeSet<ExprId> {
            let nodes = self.algebra.postorder(root).into_iter();
            nodes
                .filter_map(|e| match self.algebra.arena.node(e) {
                    Node::ShiftBy(_, _, by) => Some(by),
                    _ => None,
                })
                .collect()
        };
        read(before)
            .difference(&read(after))
            .map(|&amount| self.amounts.source(amount))
            .filter(|&by| {
                data.lone_descend(by).is_some()
                    && data.vbank().get(by).is_some_and(|v| v.is_written())
            })
            .count()
    }
}
