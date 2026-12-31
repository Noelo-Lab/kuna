use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

use super::shiftby::Toward;
use crate::kuna_fasthash::FxHashMap;

pub(super) const SAMPLES: usize = 16;
pub(super) type Samples = [u64; SAMPLES];

const SAMPLE_SEED: u64 = 0x5eed_6772_6579_6d62;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct ExprId(u32);

impl ExprId {
    pub(super) fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum BinOp {
    Add,
    Mul,
    And,
    Or,
    Xor,
}

impl BinOp {
    pub(super) fn apply(self, a: u64, b: u64) -> u64 {
        match self {
            BinOp::Add => a.wrapping_add(b),
            BinOp::Mul => a.wrapping_mul(b),
            BinOp::And => a & b,
            BinOp::Or => a | b,
            BinOp::Xor => a ^ b,
        }
    }

    pub(super) fn is_bitwise(self) -> bool {
        matches!(self, BinOp::And | BinOp::Or | BinOp::Xor)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Node {
    Const(u64),
    Leaf(u32),
    Not(ExprId),
    Bin(BinOp, ExprId, ExprId),
    Shr(ExprId, u32),
    Shl(ExprId, u32),
    Amount(u32),
    ShiftBy(Toward, ExprId, ExprId),
}

impl Node {
    pub(super) fn with_children(self, mut f: impl FnMut(ExprId) -> ExprId) -> Self {
        match self {
            Node::Const(_) | Node::Leaf(_) | Node::Amount(_) => self,
            Node::Not(a) => Node::Not(f(a)),
            Node::Bin(op, a, b) => Node::Bin(op, f(a), f(b)),
            Node::Shr(a, by) => Node::Shr(f(a), by),
            Node::Shl(a, by) => Node::Shl(f(a), by),
            Node::ShiftBy(toward, a, by) => Node::ShiftBy(toward, f(a), by),
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Shape {
    mask: u64,
    joined_at_the_top_bit: bool,
    has_shift: bool,
    left_shifts: BTreeMap<ExprId, u32>,
    amount_values: BTreeMap<ExprId, ExprId>,
    nodes: Box<[Node]>,
}

impl Shape {
    pub(super) fn heap_bytes(&self) -> usize {
        std::mem::size_of_val(&self.nodes[..])
            + self.left_shifts.len() * std::mem::size_of::<(ExprId, u32)>()
            + self.amount_values.len() * std::mem::size_of::<(ExprId, ExprId)>()
    }
}

struct Entry {
    node: Node,
    samples: Samples,
    size: u32,
    depth: u32,
}

pub(super) struct Arena {
    mask: u64,
    entries: Vec<Entry>,
    index: FxHashMap<Node, ExprId>,
    leaves: u32,
    amounts: u32,
    amount_values: BTreeMap<ExprId, ExprId>,
    folded_on_import: bool,
    joined_at_the_top_bit: bool,
    has_shift: bool,
    left_shifts: BTreeMap<ExprId, u32>,
}

fn splitmix(seed: u64) -> u64 {
    let z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl Arena {
    pub(super) fn new(mask: u64) -> Self {
        Self {
            mask,
            entries: Vec::new(),
            index: FxHashMap::default(),
            leaves: 0,
            amounts: 0,
            amount_values: BTreeMap::new(),
            folded_on_import: false,
            joined_at_the_top_bit: false,
            has_shift: false,
            left_shifts: BTreeMap::new(),
        }
    }

    pub(super) fn has_shift(&self) -> bool {
        self.has_shift
    }

    pub(super) fn written_as_left_shift(&self, e: ExprId) -> Option<u32> {
        self.left_shifts.get(&e).copied()
    }

    pub(super) fn is_left_shift(&self, e: ExprId) -> bool {
        matches!(self.node(e), Node::Shl(..)) || self.written_as_left_shift(e).is_some()
    }

    pub(super) fn mask(&self) -> u64 {
        self.mask
    }

    pub(super) fn bits(&self) -> u32 {
        self.mask.count_ones()
    }

    pub(super) fn joined_at_the_top_bit(&self) -> bool {
        self.joined_at_the_top_bit
    }

    fn entry(&self, e: ExprId) -> &Entry {
        &self.entries[e.0 as usize]
    }

    pub(super) fn node(&self, e: ExprId) -> Node {
        self.entry(e).node
    }

    pub(super) fn samples(&self, e: ExprId) -> &Samples {
        &self.entry(e).samples
    }

    pub(super) fn size(&self, e: ExprId) -> u32 {
        self.entry(e).size
    }

    pub(super) fn depth(&self, e: ExprId) -> u32 {
        self.entry(e).depth
    }

    pub(super) fn as_constant(&self, e: ExprId) -> Option<u64> {
        match self.node(e) {
            Node::Const(c) => Some(c),
            _ => None,
        }
    }

    pub(super) fn hash_nodes(&self, state: &mut impl Hasher) {
        for entry in &self.entries {
            entry.node.hash(state);
        }
        self.amount_values.hash(state);
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn shape(&self) -> Shape {
        let Arena {
            mask,
            entries,
            index: _,
            leaves: _,
            amounts: _,
            folded_on_import: _,
            amount_values,
            joined_at_the_top_bit,
            has_shift,
            left_shifts,
        } = self;
        Shape {
            mask: *mask,
            joined_at_the_top_bit: *joined_at_the_top_bit,
            has_shift: *has_shift,
            left_shifts: left_shifts.clone(),
            amount_values: amount_values.clone(),
            nodes: entries.iter().map(|entry| entry.node).collect(),
        }
    }

    pub(super) fn is_negation(&self, e: ExprId) -> bool {
        matches!(self.node(e), Node::Bin(BinOp::Mul, _, by) if self.as_constant(by) == Some(self.mask))
    }

    pub(super) fn children(&self, e: ExprId) -> impl Iterator<Item = ExprId> {
        let (a, b) = match self.node(e) {
            Node::Const(_) | Node::Leaf(_) | Node::Amount(_) => (None, None),
            Node::Not(a) | Node::Shr(a, _) | Node::Shl(a, _) | Node::ShiftBy(_, a, _) => {
                (Some(a), None)
            }
            Node::Bin(_, a, b) => (Some(a), Some(b)),
        };
        a.into_iter().chain(b)
    }

    pub(super) fn intern(&mut self, node: Node) -> ExprId {
        if let Some(&e) = self.index.get(&node) {
            return e;
        }
        let mask = self.mask;
        let samples = match node {
            Node::Const(c) => [c; SAMPLES],
            Node::Leaf(i) => std::array::from_fn(|s| {
                splitmix(SAMPLE_SEED ^ (u64::from(i) << 32) ^ s as u64) & mask
            }),
            Node::Not(a) => self.samples(a).map(|v| !v & mask),
            Node::Bin(op, a, b) => {
                let (va, vb) = (self.samples(a), self.samples(b));
                std::array::from_fn(|s| op.apply(va[s], vb[s]) & mask)
            }
            Node::Shr(a, by) => self.samples(a).map(|v| v >> by),
            Node::Shl(a, by) => self.samples(a).map(|v| v << by & mask),
            Node::Amount(i) => {
                let nonzero = u64::from(self.bits()) - 1;
                std::array::from_fn(|s| {
                    1 + splitmix(!SAMPLE_SEED ^ (u64::from(i) << 32) ^ s as u64) % nonzero
                })
            }
            Node::ShiftBy(toward, a, by) => {
                let (va, vb) = (self.samples(a), self.samples(by));
                std::array::from_fn(|s| toward.apply(va[s], vb[s], mask))
            }
        };
        let (size, depth) = match node {
            Node::ShiftBy(_, a, _) => (self.size(a).saturating_add(2), self.depth(a) + 1),
            Node::Const(_) | Node::Leaf(_) | Node::Amount(_) => (1, 0),
            Node::Not(a) | Node::Shr(a, _) | Node::Shl(a, _) => {
                (self.size(a).saturating_add(1), self.depth(a) + 1)
            }
            Node::Bin(_, a, b) => (
                self.size(a).saturating_add(self.size(b)).saturating_add(1),
                self.depth(a).max(self.depth(b)) + 1,
            ),
        };
        let e = ExprId(self.entries.len() as u32);
        self.entries.push(Entry {
            node,
            samples,
            size,
            depth,
        });
        self.index.insert(node, e);
        e
    }

    pub(super) fn constant(&mut self, value: u64) -> ExprId {
        self.intern(Node::Const(value & self.mask))
    }

    pub(super) fn leaf(&mut self) -> ExprId {
        let e = self.intern(Node::Leaf(self.leaves));
        self.leaves += 1;
        e
    }

    pub(super) fn amount(&mut self) -> ExprId {
        let e = self.intern(Node::Amount(self.amounts));
        self.amounts += 1;
        e
    }

    pub(super) fn value_of_an_amount(&self, amount: ExprId) -> Option<ExprId> {
        self.amount_values.get(&amount).copied()
    }

    pub(super) fn set_value_of_an_amount(&mut self, amount: ExprId, value: ExprId) {
        self.amount_values.insert(amount, value);
    }

    pub(super) fn mark_folded(&mut self) {
        self.folded_on_import = true;
    }

    pub(super) fn folded_on_import(&self) -> bool {
        self.folded_on_import
    }

    pub(super) fn mark_shift(&mut self) {
        self.has_shift = true;
    }

    pub(super) fn not(&mut self, a: ExprId) -> ExprId {
        match self.node(a) {
            Node::Const(c) => self.constant(!c),
            Node::Not(x) => x,
            _ => self.intern(Node::Not(a)),
        }
    }

    pub(super) fn bin(&mut self, op: BinOp, a: ExprId, b: ExprId) -> ExprId {
        let (a, b) = match (self.as_constant(a), self.as_constant(b)) {
            (Some(x), Some(y)) => return self.constant(op.apply(x, y)),
            (Some(_), None) => (b, a),
            (None, Some(_)) => (a, b),
            (None, None) => (a.min(b), a.max(b)),
        };
        if let Some(c) = self.as_constant(b) {
            return self.bin_constant(op, a, c);
        }
        self.folded_on_import |= a == b && op.is_bitwise();
        match op {
            BinOp::And | BinOp::Or if a == b => a,
            BinOp::Xor if a == b => self.constant(0),
            _ => self.intern(Node::Bin(op, a, b)),
        }
    }

    fn bin_constant(&mut self, op: BinOp, a: ExprId, c: u64) -> ExprId {
        match (op, c) {
            (BinOp::Add | BinOp::Or | BinOp::Xor, 0) | (BinOp::Mul, 1) => return a,
            (BinOp::And | BinOp::Mul, 0) => return self.constant(0),
            (BinOp::And, c) if c == self.mask => return a,
            (BinOp::Or, c) if c == self.mask => return self.constant(c),
            (BinOp::Xor, c) if c == self.mask => return self.not(a),
            (BinOp::And, c) if c.checked_shr(self.trailing_zeros(a)).unwrap_or(0) == 0 => {
                self.folded_on_import = true;
                return self.constant(0);
            }
            _ => {}
        }
        if let Node::Bin(inner, x, y) = self.node(a) {
            let top_bit = self.mask ^ (self.mask >> 1);
            let flips_the_top_bit = c == top_bit
                && matches!(
                    (op, inner),
                    (BinOp::Add, BinOp::Xor) | (BinOp::Xor, BinOp::Add)
                );
            if let Some(d) = self
                .as_constant(y)
                .filter(|_| inner == op || flips_the_top_bit)
            {
                self.joined_at_the_top_bit |= flips_the_top_bit;
                return self.bin_constant(inner, x, inner.apply(c, d) & self.mask);
            }
        }
        let c = self.constant(c);
        self.intern(Node::Bin(op, a, c))
    }

    pub(super) fn scaled(&mut self, a: ExprId, coef: u64) -> ExprId {
        let coef = self.constant(coef);
        self.bin(BinOp::Mul, a, coef)
    }

    pub(super) fn shifted_left(&mut self, a: ExprId, by: u64) -> ExprId {
        self.has_shift = true;
        let out = self.scaled(a, 1 << by);
        if matches!(self.node(out), Node::Bin(BinOp::Mul, kept, _) if kept == a) {
            self.left_shifts.insert(out, by as u32);
        }
        out
    }

    pub(super) fn shr(&mut self, a: ExprId, by: u32) -> ExprId {
        self.has_shift = true;
        if by == 0 {
            return a;
        }
        if by >= self.bits() {
            return self.constant(0);
        }
        match self.node(a) {
            Node::Const(c) => self.constant(c >> by),
            Node::Shr(x, earlier) => self.shr(x, earlier + by),
            _ => self.intern(Node::Shr(a, by)),
        }
    }

    pub(super) fn shl(&mut self, a: ExprId, by: u32) -> ExprId {
        if by == 0 {
            return a;
        }
        if by >= self.bits() {
            return self.constant(0);
        }
        match self.node(a) {
            Node::Const(c) => self.constant(c << by),
            _ => self.intern(Node::Shl(a, by)),
        }
    }

    pub(super) fn known_product(&mut self, a: ExprId, coef: u64) -> Option<ExprId> {
        let coef = self.constant(coef);
        self.index.get(&Node::Bin(BinOp::Mul, a, coef)).copied()
    }

    pub(super) fn push_shift_down(&mut self, a: ExprId, by: u32) -> Option<ExprId> {
        match self.node(a) {
            Node::Not(x) => {
                let x = self.shr(x, by);
                let flipped = self.not(x);
                let kept = self.constant(self.mask >> by);
                Some(self.bin(BinOp::And, flipped, kept))
            }
            Node::Bin(op, x, y) if op.is_bitwise() => {
                let (x, y) = (self.shr(x, by), self.shr(y, by));
                Some(self.bin(op, x, y))
            }
            _ => None,
        }
    }
}
