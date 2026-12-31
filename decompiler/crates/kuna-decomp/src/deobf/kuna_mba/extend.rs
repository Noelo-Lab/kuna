use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode::{self, *};

use super::classes::Class;
use super::expr::{BinOp, ExprId, Node};
use super::shiftby::Toward;
use super::{
    computation_of, constant_value, frame_address, is_vector_lane, readers, size, unmovable,
    Method, Step, Tree, MAX_DEPTH, MAX_OPS,
};
use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

const MAX_BITWISE_LEVELS: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Extension {
    Zero,
    Sign,
}

impl Extension {
    fn of(code: OpCode) -> Option<Self> {
        match code {
            CPUI_INT_ZEXT => Some(Extension::Zero),
            CPUI_INT_SEXT => Some(Extension::Sign),
            _ => None,
        }
    }

    fn code(self) -> OpCode {
        match self {
            Extension::Zero => CPUI_INT_ZEXT,
            Extension::Sign => CPUI_INT_SEXT,
        }
    }
}

struct Source {
    extension: Extension,
    vn: VarnodeId,
    bits: u64,
}

#[derive(Default)]
pub(super) struct Extensions {
    low_bits: BTreeMap<VarnodeId, ExprId>,
    leaves: BTreeMap<(Class, Extension), ExprId>,
    source: BTreeMap<ExprId, Source>,
}

impl Extensions {
    pub(super) fn values_read(&self) -> impl Iterator<Item = VarnodeId> + '_ {
        let sources = self.source.values().map(|source| source.vn);
        self.low_bits.keys().copied().chain(sources)
    }
}

pub(super) fn sign_extended(value: u64, width: i32) -> u64 {
    let unused = u64::BITS - 8 * width as u32;
    ((value << unused) as i64 >> unused) as u64
}

fn may_be_negative(data: &Funcdata, vn: VarnodeId) -> bool {
    let all = calc_mask(size(data, vn));
    data.vbank()
        .get(vn)
        .is_none_or(|v| v.get_nz_mask() & (all ^ all >> 1) != 0)
}

fn is_sign_extended_to(data: &Funcdata, vn: VarnodeId, width: i32) -> bool {
    readers(data, vn).any(|op| {
        op.code() == CPUI_INT_SEXT && op.get_out().is_some_and(|out| size(data, out) >= width)
    })
}

fn only_changes_the_width(data: &Funcdata, vn: VarnodeId) -> bool {
    match computation_of(data, vn) {
        Some((CPUI_INT_ZEXT | CPUI_INT_SEXT, _)) => true,
        Some((CPUI_SUBPIECE, inputs)) => constant_value(data, inputs[1]) == Some(0),
        _ => false,
    }
}

pub(super) fn low_part_of_a_shift(data: &Funcdata, vn: VarnodeId, width: i32) -> Option<Step> {
    let (CPUI_SUBPIECE, inputs) = computation_of(data, vn)? else {
        return None;
    };
    let &[whole, skipped] = &inputs[..] else {
        return None;
    };
    let by = constant_value(data, skipped)?.checked_mul(8)?;
    let is_shifted_too = readers(data, whole).any(|op| {
        op.code() == CPUI_INT_RIGHT
            && op.get_in(0) == Some(whole)
            && op.get_in(1).and_then(|n| constant_value(data, n)) == Some(by)
    });
    (is_shifted_too && size(data, whole) <= width && by < 8 * size(data, whole) as u64)
        .then_some(Step::ShiftedRight(whole, by as u32))
}

impl Tree {
    pub(super) fn import_extension(
        &mut self,
        data: &Funcdata,
        vn: VarnodeId,
        depth: u32,
    ) -> Option<ExprId> {
        if self.algebra.method != Method::Full || depth >= MAX_DEPTH {
            return None;
        }
        let (code, inputs) = computation_of(data, vn)?;
        let extension = Extension::of(code)?;
        let source = *inputs.first()?;
        let known = self.expanded.len();
        self.expanded.push(vn);
        let imported = match extension {
            _ if size(data, source) >= self.width => self.import(data, source, depth + 1),
            Extension::Sign if may_be_negative(data, source) => {
                self.sign_extended(data, source, depth + 1)
            }
            _ => self.zero_extended(data, source, depth + 1),
        };
        if imported.is_none() {
            self.expanded.truncate(known);
        }
        imported
    }

    pub(super) fn extension_of_a_leaf(&self, e: ExprId) -> Option<(OpCode, VarnodeId)> {
        let source = self.extensions.source.get(&e)?;
        Some((source.extension.code(), source.vn))
    }

    fn zero_extended(&mut self, data: &Funcdata, vn: VarnodeId, depth: u32) -> Option<ExprId> {
        let low = self.with_the_low_bits_of(data, vn, depth)?;
        let kept = calc_mask(size(data, vn));
        if self.settable_bits(low, MAX_BITWISE_LEVELS) & !kept == 0 {
            return Some(low);
        }
        let arena = &mut self.algebra.arena;
        let kept = arena.constant(kept);
        Some(arena.bin(BinOp::And, low, kept))
    }

    fn sign_extended(&mut self, data: &Funcdata, vn: VarnodeId, depth: u32) -> Option<ExprId> {
        if let Some(value) = constant_value(data, vn) {
            let value = sign_extended(value, size(data, vn));
            return Some(self.algebra.arena.constant(value));
        }
        if depth < MAX_DEPTH && self.expanded.len() < MAX_OPS {
            let (code, inputs) = computation_of(data, vn).unzip();
            let inputs = inputs.unwrap_or_default();
            let op = match code {
                Some(CPUI_INT_AND) => Some(BinOp::And),
                Some(CPUI_INT_OR) => Some(BinOp::Or),
                Some(CPUI_INT_XOR) => Some(BinOp::Xor),
                _ => None,
            };
            if let (Some(op), &[a, b]) = (op, &inputs[..]) {
                self.expanded.push(vn);
                let a = self.sign_extended(data, a, depth + 1)?;
                let b = self.sign_extended(data, b, depth + 1)?;
                return self.joined(&Step::Bin(op, vn, vn), &[a, b]);
            }
            if let (Some(CPUI_INT_NEGATE), &[a]) = (code, &inputs[..]) {
                self.expanded.push(vn);
                let a = self.sign_extended(data, a, depth + 1)?;
                return self.joined(&Step::Not(vn), &[a]);
            }
        }
        self.extended_leaf(data, vn, Extension::Sign)
    }

    pub(super) fn with_the_low_bits_of(
        &mut self,
        data: &Funcdata,
        vn: VarnodeId,
        depth: u32,
    ) -> Option<ExprId> {
        if let Some(value) = constant_value(data, vn) {
            return Some(self.algebra.arena.constant(value));
        }
        if size(data, vn) >= self.width {
            return self.import(data, vn, depth);
        }
        if let Some(&known) = self.extensions.low_bits.get(&vn) {
            return Some(known);
        }
        let step =
            (depth < MAX_DEPTH && self.expanded.len() < MAX_OPS && !is_vector_lane(data, vn))
                .then(|| Step::of(data, vn).or_else(|| low_part_of_a_shift(data, vn, self.width)))
                .flatten();
        let e = match step {
            Some(Step::ShiftedRight(a, by)) => {
                self.expanded.push(vn);
                let below = Step::ShiftedRight(a, by).levels();
                let a = self.zero_extended(data, a, depth + below)?;
                self.joined(&Step::ShiftedRight(vn, by), &[a])?
            }
            Some(Step::ShiftedBy(toward, a, by)) => {
                self.expanded.push(vn);
                let below = depth + Step::ShiftedBy(toward, a, by).levels();
                let a = match toward {
                    Toward::Left => self.with_the_low_bits_of(data, a, below)?,
                    Toward::Right => self.zero_extended(data, a, below)?,
                };
                self.shifted_by(data, toward, a, by)?
            }
            Some(step) => {
                self.expanded.push(vn);
                let operands = step
                    .operands()
                    .map(|o| self.with_the_low_bits_of(data, o, depth + 1))
                    .collect::<Option<Vec<_>>>()?;
                self.joined(&step, &operands)?
            }
            None => self.extended_leaf(data, vn, Extension::Zero)?,
        };
        self.extensions.low_bits.insert(vn, e);
        Some(e)
    }

    fn extended_leaf(
        &mut self,
        data: &Funcdata,
        vn: VarnodeId,
        wanted: Extension,
    ) -> Option<ExprId> {
        if unmovable(data, vn) || frame_address(data, vn) {
            return None;
        }
        let extension = if is_sign_extended_to(data, vn, self.width) {
            Extension::Sign
        } else {
            wanted
        };
        let class = self.classes.of(data, vn);
        if let Some(&known) = self.extensions.leaves.get(&(class, extension)) {
            return Some(known);
        }
        let e = self.algebra.arena.leaf();
        self.extensions.leaves.insert((class, extension), e);
        let source = Source {
            extension,
            vn,
            bits: calc_mask(size(data, vn)),
        };
        self.extensions.source.insert(e, source);
        Some(e)
    }

    fn settable_bits(&self, e: ExprId, levels: u32) -> u64 {
        let arena = &self.algebra.arena;
        let Some(below) = levels.checked_sub(1) else {
            return arena.mask();
        };
        match arena.node(e) {
            Node::Const(c) => c,
            Node::Leaf(_) => match self.extensions.source.get(&e) {
                Some(source) if source.extension == Extension::Zero => source.bits,
                _ => arena.mask(),
            },
            Node::Shr(a, by) => self.settable_bits(a, below) >> by,
            Node::Bin(BinOp::And, a, b) => {
                self.settable_bits(a, below) & self.settable_bits(b, below)
            }
            Node::Bin(BinOp::Or | BinOp::Xor, a, b) => {
                self.settable_bits(a, below) | self.settable_bits(b, below)
            }
            _ => arena.mask(),
        }
    }

    pub(super) fn saves_only_casts(
        &self,
        data: &Funcdata,
        best: ExprId,
        dying: &BTreeSet<VarnodeId>,
        printed: usize,
        cost: usize,
    ) -> bool {
        if self.extensions.source.is_empty() && self.extensions.low_bits.is_empty() {
            return false;
        }
        let casts_before = dying
            .iter()
            .filter(|&&vn| only_changes_the_width(data, vn))
            .count();
        let casts_after = self
            .algebra
            .postorder(best)
            .into_iter()
            .filter(|&e| matches!(self.algebra.arena.node(e), Node::Leaf(_)))
            .filter(|&e| self.survivor(e, dying).is_none())
            .count();
        cost - casts_after.min(cost) >= printed - casts_before.min(printed)
    }
}
