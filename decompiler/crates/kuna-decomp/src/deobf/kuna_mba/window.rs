use std::collections::BTreeMap;

use super::expr::{BinOp, ExprId, Node};
use super::shiftby::Toward;
use super::Algebra;

const WINDOW_BITS: u32 = 2;
const WINDOW: u8 = (1 << WINDOW_BITS) - 1;
const MAX_FREE_BITS: u32 = 10;
const MAX_WINDOW_NODES: usize = 128;
const MAX_LEVELS: u32 = 8;

#[derive(Default)]
struct Unknowns {
    free_bits: BTreeMap<ExprId, u32>,
    bits: u32,
}

impl Unknowns {
    fn note(&mut self, e: ExprId, width: u32) -> Option<()> {
        if !self.free_bits.contains_key(&e) {
            self.free_bits.insert(e, self.bits);
            self.bits += width;
        }
        (self.bits <= MAX_FREE_BITS).then_some(())
    }

    fn value(&self, e: ExprId, row: u32) -> u8 {
        (row >> self.free_bits[&e]) as u8
    }
}

impl Algebra {
    fn bits_above_the_window(&self, e: ExprId, levels: u32) -> Option<u64> {
        let below = levels.checked_sub(1)?;
        let above = self.arena.mask() & !u64::from(WINDOW);
        let of = |a| self.bits_above_the_window(a, below);
        match self.arena.node(e) {
            Node::Const(c) => Some(c & above),
            Node::Not(a) => Some(!of(a)? & above),
            Node::Bin(op, a, b) if op.is_bitwise() => match (of(a), of(b), op) {
                (Some(a), Some(b), _) => Some(op.apply(a, b)),
                (Some(0), None, BinOp::And) | (None, Some(0), BinOp::And) => Some(0),
                (Some(known), None, BinOp::Or) | (None, Some(known), BinOp::Or) => {
                    (known == above).then_some(above)
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn low_children(&self, e: ExprId) -> [Option<ExprId>; 2] {
        match self.arena.node(e) {
            Node::Not(a) | Node::Shl(a, _) => [Some(a), None],
            Node::Bin(_, a, b) => [Some(a), Some(b)],
            Node::ShiftBy(Toward::Left, a, by) => [Some(a), self.arena.value_of_an_amount(by)],
            _ => [None, None],
        }
    }

    fn low_nodes(&self, roots: [ExprId; 2]) -> Option<(Vec<ExprId>, Unknowns)> {
        let mut done = BTreeMap::new();
        let mut order = Vec::new();
        let mut unknowns = Unknowns::default();
        let mut stack: Vec<(ExprId, bool)> = roots.iter().map(|&root| (root, false)).collect();
        while let Some((e, expanded)) = stack.pop() {
            if expanded {
                order.push(e);
                continue;
            }
            if done.insert(e, ()).is_some() {
                continue;
            }
            if done.len() > MAX_WINDOW_NODES {
                return None;
            }
            match self.arena.node(e) {
                Node::Leaf(_) | Node::Shr(..) | Node::ShiftBy(Toward::Right, ..) => {
                    unknowns.note(e, WINDOW_BITS)?;
                }
                Node::ShiftBy(Toward::Left, _, by) => {
                    let low_bits_are_known = self.arena.value_of_an_amount(by).is_some();
                    unknowns.note(
                        by,
                        if low_bits_are_known {
                            1
                        } else {
                            1 + WINDOW_BITS
                        },
                    )?;
                }
                _ => {}
            }
            stack.push((e, true));
            stack.extend(
                self.low_children(e)
                    .into_iter()
                    .flatten()
                    .map(|c| (c, false)),
            );
        }
        Some((order, unknowns))
    }

    pub(super) fn equal_in_the_window(&mut self, a: ExprId, b: ExprId) -> bool {
        let above = self.bits_above_the_window(a, MAX_LEVELS);
        if above.is_none() || above != self.bits_above_the_window(b, MAX_LEVELS) {
            return false;
        }
        let Some((order, unknowns)) = self.low_nodes([a, b]) else {
            return false;
        };
        let Some(fuel) = self.fuel.checked_sub(order.len() as u32) else {
            return false;
        };
        self.fuel = fuel;
        let places: BTreeMap<ExprId, usize> =
            order.iter().enumerate().map(|(at, &e)| (e, at)).collect();
        let mut values = vec![0u8; order.len()];
        (0..1u32 << unknowns.bits).all(|row| {
            for (at, &e) in order.iter().enumerate() {
                let of = |child: ExprId| values[places[&child]];
                let value = match self.arena.node(e) {
                    Node::Const(c) => c as u8,
                    Node::Not(a) => !of(a),
                    Node::Bin(op, a, b) => op.apply(of(a).into(), of(b).into()) as u8,
                    Node::Shl(a, by) => of(a).checked_shl(by).unwrap_or(0),
                    Node::ShiftBy(Toward::Left, a, by) => {
                        let free = unknowns.value(by, row);
                        let known = self.arena.value_of_an_amount(by).map(of);
                        let low = known.unwrap_or(free >> 1) & WINDOW;
                        let is_only_its_low_bits = free & 1 == 1;
                        if is_only_its_low_bits {
                            of(a) << low
                        } else {
                            0
                        }
                    }
                    _ => unknowns.value(e, row),
                };
                values[at] = value & WINDOW;
            }
            values[places[&a]] == values[places[&b]]
        })
    }
}
