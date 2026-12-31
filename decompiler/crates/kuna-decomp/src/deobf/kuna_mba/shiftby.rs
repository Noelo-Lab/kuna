use std::collections::{BTreeMap, BTreeSet};

use kuna_num::opcodes::OpCode::{self, CPUI_INT_AND, CPUI_INT_LEFT, CPUI_INT_RIGHT};

use super::classes::Class;
use super::expr::{Arena, BinOp, ExprId, Node};
use super::stage::unchanged_low_bytes;
use super::{computation_of, constant_value, unmovable, Algebra, Tree, LEVELS_PER_RIGHT_SHIFT};
use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

const MAX_ZERO_BIT_LEVELS: u32 = 8;
const IN_EVERY_WIDTH: u64 = 0xff;
const MAX_AMOUNTS_READ: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Toward {
    Left,
    Right,
}

impl Toward {
    pub(super) fn apply(self, value: u64, by: u64, mask: u64) -> u64 {
        let moved = match self {
            Toward::Left => value.checked_shl(by as u32),
            Toward::Right => value.checked_shr(by as u32),
        };
        moved
            .filter(|_| by < u64::from(mask.count_ones()))
            .unwrap_or(0)
            & mask
    }

    pub(super) fn code(self) -> OpCode {
        match self {
            Toward::Left => CPUI_INT_LEFT,
            Toward::Right => CPUI_INT_RIGHT,
        }
    }
}

#[derive(Default)]
pub(super) struct Amounts {
    known: BTreeMap<(Class, u64), ExprId>,
    source: BTreeMap<ExprId, VarnodeId>,
    read: BTreeSet<ExprId>,
}

fn bits_of_an_amount(data: &Funcdata, by: VarnodeId) -> (VarnodeId, u64) {
    let masked = computation_of(data, unchanged_low_bytes(data, by)).and_then(|(code, inputs)| {
        let kept = constant_value(data, *inputs.get(1)?)?;
        (code == CPUI_INT_AND && kept <= IN_EVERY_WIDTH)
            .then(|| (unchanged_low_bytes(data, inputs[0]), kept))
    });
    masked.unwrap_or((by, u64::MAX))
}

impl Amounts {
    pub(super) fn source(&self, amount: ExprId) -> VarnodeId {
        self.source[&amount]
    }

    pub(super) fn sources(&self) -> impl Iterator<Item = (ExprId, VarnodeId)> + '_ {
        self.source.iter().map(|(&amount, &by)| (amount, by))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.source.is_empty()
    }
}

impl Arena {
    pub(super) fn shift_by(&mut self, toward: Toward, a: ExprId, by: ExprId) -> ExprId {
        self.mark_shift();
        if self.as_constant(a) == Some(0) {
            self.mark_folded();
            return a;
        }
        self.intern(Node::ShiftBy(toward, a, by))
    }

    pub(super) fn trailing_zeros(&self, e: ExprId) -> u32 {
        self.zero_bits_below(e, MAX_ZERO_BIT_LEVELS)
    }

    fn zero_bits_below(&self, e: ExprId, levels: u32) -> u32 {
        let Some(below) = levels.checked_sub(1) else {
            return 0;
        };
        let zeros = |a| self.zero_bits_below(a, below);
        let count = match self.node(e) {
            Node::Const(c) => c.trailing_zeros(),
            Node::Shl(a, by) => zeros(a) + by,
            Node::ShiftBy(Toward::Left, a, _) => zeros(a),
            Node::Bin(BinOp::Mul, a, b) => zeros(a) + zeros(b),
            Node::Bin(BinOp::And, a, b) => zeros(a).max(zeros(b)),
            Node::Bin(BinOp::Add | BinOp::Or | BinOp::Xor, a, b) => zeros(a).min(zeros(b)),
            _ => 0,
        };
        count.min(self.bits())
    }

    pub(super) fn push_shift_by_down(
        &mut self,
        toward: Toward,
        a: ExprId,
        by: ExprId,
    ) -> Option<ExprId> {
        match self.node(a) {
            Node::Not(x) => {
                let flipped = self.constant(u64::MAX);
                let (x, flipped) = (
                    self.shift_by(toward, x, by),
                    self.shift_by(toward, flipped, by),
                );
                Some(self.bin(BinOp::Xor, x, flipped))
            }
            Node::Bin(op, x, y) if op.is_bitwise() => {
                let (x, y) = (self.shift_by(toward, x, by), self.shift_by(toward, y, by));
                Some(self.bin(op, x, y))
            }
            _ => None,
        }
    }

    pub(super) fn push_shift_by_into_a_sum(
        &mut self,
        toward: Toward,
        a: ExprId,
        by: ExprId,
    ) -> Option<ExprId> {
        if toward == Toward::Right {
            return None;
        }
        match self.node(a) {
            Node::Bin(BinOp::Add, x, y) => {
                let (x, y) = (self.shift_by(toward, x, by), self.shift_by(toward, y, by));
                Some(self.bin(BinOp::Add, x, y))
            }
            Node::Bin(BinOp::Mul, x, y) => {
                let coef = self.as_constant(y)?;
                let x = self.shift_by(toward, x, by);
                Some(self.scaled(x, coef))
            }
            _ => None,
        }
    }
}

impl Algebra {
    fn shifts_by_a_variable(&self, root: ExprId) -> Vec<(Toward, ExprId, ExprId)> {
        let nodes = self.postorder(root).into_iter();
        nodes
            .filter_map(|e| match self.arena.node(e) {
                Node::ShiftBy(toward, a, by) => Some((toward, a, by)),
                _ => None,
            })
            .collect()
    }

    pub(super) fn shares_an_amount(&self, root: ExprId) -> bool {
        let mut seen = BTreeSet::new();
        self.shifts_by_a_variable(root)
            .into_iter()
            .any(|(toward, _, by)| !seen.insert((toward, by)))
    }

    pub(super) fn shifts_an_operation_by_a_variable(&self, root: ExprId) -> bool {
        self.shifts_by_a_variable(root)
            .into_iter()
            .any(|(toward, a, _)| match self.arena.node(a) {
                Node::Not(_) => true,
                Node::Bin(op, ..) => op.is_bitwise() || toward == Toward::Left,
                _ => false,
            })
    }

    pub(super) fn gather_shifts_by_a_variable(&mut self, e: ExprId) -> ExprId {
        let Node::Bin(op, ..) = self.arena.node(e) else {
            return e;
        };
        if op == BinOp::Mul || !self.shares_an_amount(e) {
            return e;
        }
        let Some(operands) = self.operands_of_chain(op, e) else {
            return e;
        };
        let mut shifted: BTreeMap<(Toward, ExprId), Vec<ExprId>> = BTreeMap::new();
        let mut rest = Vec::new();
        for operand in operands {
            match self.unshifted(op, operand) {
                Some((toward, inner, by)) => shifted.entry((toward, by)).or_default().push(inner),
                None => rest.push(operand),
            }
        }
        if shifted.values().all(|inner| inner.len() < 2) {
            return e;
        }
        for ((toward, by), inner) in shifted {
            let inner = self.chain_of(op, &inner);
            let inner = self.gather_shifts_by_a_variable(inner);
            rest.push(self.arena.shift_by(toward, inner, by));
        }
        self.chain_of(op, &rest)
    }

    fn unshifted(&mut self, op: BinOp, operand: ExprId) -> Option<(Toward, ExprId, ExprId)> {
        if self.survivors.contains(&operand) {
            return None;
        }
        match self.arena.node(operand) {
            Node::ShiftBy(toward, a, by) if op.is_bitwise() || toward == Toward::Left => {
                Some((toward, a, by))
            }
            Node::Bin(BinOp::Mul, product, coef) if op == BinOp::Add => {
                let coef = self.arena.as_constant(coef)?;
                match self.arena.node(product) {
                    Node::ShiftBy(Toward::Left, a, by) => {
                        Some((Toward::Left, self.arena.scaled(a, coef), by))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

impl Tree {
    pub(super) fn reads_an_amount(&self) -> bool {
        !self.amounts.source.is_empty()
    }

    pub(super) fn import_shift_by(
        &mut self,
        data: &Funcdata,
        toward: Toward,
        shifted: VarnodeId,
        by: VarnodeId,
        depth: u32,
    ) -> Option<ExprId> {
        let shifted = self.import(data, shifted, depth + LEVELS_PER_RIGHT_SHIFT)?;
        self.shifted_by(data, toward, shifted, by)
    }

    pub(super) fn shifted_by(
        &mut self,
        data: &Funcdata,
        toward: Toward,
        shifted: ExprId,
        by: VarnodeId,
    ) -> Option<ExprId> {
        let amount = self.amount(data, by)?;
        self.count_use(shifted, false);
        Some(self.algebra.arena.shift_by(toward, shifted, amount))
    }

    pub(super) fn read_the_amounts(&mut self, data: &Funcdata) {
        let uses = std::mem::take(&mut self.uses);
        let stack_addresses = self.stack_addresses.clone();
        let flags = (self.arithmetic, self.combines_unknowns, self.truncated);
        let expanded = self.expanded.len();
        for _ in 0..MAX_AMOUNTS_READ {
            let unread = |&(amount, _): &(ExprId, VarnodeId)| !self.amounts.read.contains(&amount);
            let Some((amount, by)) = self.amounts.sources().find(unread) else {
                break;
            };
            self.amounts.read.insert(amount);
            if let Some(value) = self.with_the_low_bits_of(data, by, 1) {
                self.algebra.arena.set_value_of_an_amount(amount, value);
            }
        }
        self.uses = uses;
        self.stack_addresses = stack_addresses;
        (self.arithmetic, self.combines_unknowns, self.truncated) = flags;
        self.expanded.truncate(expanded);
    }

    fn amount(&mut self, data: &Funcdata, by: VarnodeId) -> Option<ExprId> {
        if unmovable(data, by) {
            return None;
        }
        let (source, kept) = bits_of_an_amount(data, by);
        let key = (self.classes.of(data, source), kept);
        if let Some(&known) = self.amounts.known.get(&key) {
            return Some(known);
        }
        let amount = self.algebra.arena.amount();
        self.amounts.known.insert(key, amount);
        self.amounts.source.insert(amount, by);
        Some(amount)
    }
}
