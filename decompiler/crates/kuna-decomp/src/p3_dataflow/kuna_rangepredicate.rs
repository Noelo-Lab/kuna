use kuna_base::types::int4;
use kuna_num::opcodes::OpCode::{self, *};

use crate::block::BlockKind;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::op::PcodeOp;

mod valueset;
use valueset::ValueSet;

const MAX_BLOCKS: usize = 32;
const MAX_DEPTH: u32 = 6;

struct KnownBranch {
    condition: VarnodeId,
    holds: bool,
}

struct Ranges<'a> {
    data: &'a Funcdata,
    branches: Vec<KnownBranch>,
}

fn is_signed(code: OpCode) -> bool {
    matches!(code, CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL)
}

fn solutions(code: OpCode, size: int4, constant: u64, constant_is_left: bool) -> Option<ValueSet> {
    let sign = 1u64 << (size * 8 - 1);
    let k = if is_signed(code) {
        constant ^ sign
    } else {
        constant
    };
    let set = match (code, constant_is_left) {
        (CPUI_INT_EQUAL, _) => ValueSet::one(size, k),
        (CPUI_INT_NOTEQUAL, _) => ValueSet::one(size, k).complement(),
        (CPUI_INT_LESS | CPUI_INT_SLESS, false) => ValueSet::from_bottom_to(size, k.checked_sub(1)),
        (CPUI_INT_LESSEQUAL | CPUI_INT_SLESSEQUAL, false) => {
            ValueSet::from_bottom_to(size, Some(k))
        }
        (CPUI_INT_LESS | CPUI_INT_SLESS, true) => {
            ValueSet::from_bottom_to(size, Some(k)).complement()
        }
        (CPUI_INT_LESSEQUAL | CPUI_INT_SLESSEQUAL, true) => {
            ValueSet::from_bottom_to(size, k.checked_sub(1)).complement()
        }
        _ => return None,
    };
    Some(if is_signed(code) {
        set.with_flipped_sign()
    } else {
        set
    })
}

fn decide(code: OpCode, left: &ValueSet, right: &ValueSet) -> Option<bool> {
    if is_signed(code) {
        return decide_unsigned(code, &left.with_flipped_sign(), &right.with_flipped_sign());
    }
    decide_unsigned(code, left, right)
}

fn decide_unsigned(code: OpCode, left: &ValueSet, right: &ValueSet) -> Option<bool> {
    let (a, b) = (left.bounds()?, right.bounds()?);
    let ordered = |always: bool, never: bool| (always || never).then_some(always);
    match code {
        CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL => {
            let same = a.0 == a.1 && a == b;
            let apart = left.meet(right).bounds().is_none();
            ordered(same, apart).map(|equal| equal == (code == CPUI_INT_EQUAL))
        }
        CPUI_INT_LESS | CPUI_INT_SLESS => ordered(a.1 < b.0, a.0 >= b.1),
        CPUI_INT_LESSEQUAL | CPUI_INT_SLESSEQUAL => ordered(a.1 <= b.0, a.0 > b.1),
        _ => None,
    }
}

fn branch_into(data: &Funcdata, block: BlockId) -> Option<(BlockId, Option<KnownBranch>)> {
    let graph = data.bblocks_ref();
    let node = graph.block(block);
    if node.size_in() != 1 {
        return Some((node.get_immed_dom()?, None));
    }
    let before = node.get_in(0);
    let known = || {
        let BlockKind::Basic(body) = graph.block(before).kind() else {
            return None;
        };
        let branch = data.obank().get(body.op_tail?)?;
        if branch.code() != CPUI_CBRANCH || graph.block(before).size_out() != 2 {
            return None;
        }
        let takes_true_edge = node.get_in_rev_index(0) == 1;
        Some(KnownBranch {
            condition: branch.get_in(1)?,
            holds: takes_true_edge != branch.is_boolean_flip(),
        })
    };
    Some((before, known()))
}

impl<'a> Ranges<'a> {
    fn at(data: &'a Funcdata, block: BlockId) -> Self {
        let mut branches = Vec::new();
        let mut current = block;
        for _ in 0..MAX_BLOCKS {
            let Some((above, known)) = branch_into(data, current) else {
                break;
            };
            branches.extend(known);
            current = above;
        }
        Ranges { data, branches }
    }

    fn constant(&self, vn: VarnodeId) -> Option<u64> {
        self.data
            .vbank()
            .get(vn)
            .filter(|v| v.is_constant())
            .map(|v| v.get_offset())
    }

    fn definition(&self, vn: VarnodeId) -> Option<(OpCode, [Option<VarnodeId>; 2])> {
        let op = self
            .data
            .obank()
            .get(self.data.vbank().get(vn)?.get_def()?)?;
        let input = |slot: int4| (slot < op.num_input()).then(|| op.get_in(slot)).flatten();
        Some((op.code(), [input(0), input(1)]))
    }

    fn narrow(
        &self,
        set: &mut ValueSet,
        vn: VarnodeId,
        condition: VarnodeId,
        holds: bool,
        depth: u32,
    ) {
        if condition == vn {
            let zero = ValueSet::one(set.size(), 0);
            *set = set.meet(&if holds { zero.complement() } else { zero });
            return;
        }
        if depth > MAX_DEPTH {
            return;
        }
        let Some((code, [Some(first), second])) = self.definition(condition) else {
            return;
        };
        match (code, second) {
            (CPUI_COPY, _) => self.narrow(set, vn, first, holds, depth + 1),
            (CPUI_BOOL_NEGATE, _) => self.narrow(set, vn, first, !holds, depth + 1),
            (CPUI_BOOL_AND, Some(second)) if holds => {
                self.narrow(set, vn, first, true, depth + 1);
                self.narrow(set, vn, second, true, depth + 1);
            }
            (CPUI_BOOL_OR, Some(second)) if !holds => {
                self.narrow(set, vn, first, false, depth + 1);
                self.narrow(set, vn, second, false, depth + 1);
            }
            (_, Some(second)) => {
                let (constant, constant_is_left) = match (first == vn, second == vn) {
                    (true, false) => (self.constant(second), false),
                    (false, true) => (self.constant(first), true),
                    _ => return,
                };
                let allowed =
                    constant.and_then(|k| solutions(code, set.size(), k, constant_is_left));
                if let Some(allowed) = allowed {
                    *set = set.meet(&if holds { allowed } else { allowed.complement() });
                }
            }
            _ => {}
        }
    }

    fn of(&self, vn: VarnodeId, depth: u32) -> Option<ValueSet> {
        let v = self.data.vbank().get(vn)?;
        let size = v.get_size();
        if !(1..=8).contains(&size) {
            return None;
        }
        if v.is_constant() {
            return Some(ValueSet::one(size, v.get_offset()));
        }
        if v.is_free() {
            return None;
        }
        let mut set = ValueSet::from_bottom_to(size, Some(v.get_nz_mask()));
        if depth < MAX_DEPTH {
            if let Some(computed) = self.computed(vn, size, depth) {
                set = set.meet(&computed);
            }
        }
        // Two reads of a global are one Varnode here, but another thread or a
        // device may write it between them.
        if !v.is_persist() {
            for branch in &self.branches {
                self.narrow(&mut set, vn, branch.condition, branch.holds, 0);
            }
        }
        Some(set)
    }

    fn computed(&self, vn: VarnodeId, size: int4, depth: u32) -> Option<ValueSet> {
        let (code, [first, second]) = self.definition(vn)?;
        let input = || self.of(first?, depth + 1);
        let constant = || self.constant(second?);
        match code {
            CPUI_COPY => input(),
            CPUI_INT_ZEXT => Some(input()?.zero_extended(size)),
            CPUI_INT_SEXT => Some(input()?.sign_extended(size)),
            CPUI_SUBPIECE if constant()? == 0 => input()?.truncated(size),
            CPUI_INT_NEGATE => Some(input()?.inverted()),
            CPUI_INT_2COMP => Some(input()?.inverted().plus(1)),
            CPUI_INT_ADD => {
                let k = constant()?;
                Some(input()?.plus(k))
            }
            CPUI_INT_OR => {
                Some(ValueSet::from_bottom_to(size, constant()?.checked_sub(1)).complement())
            }
            CPUI_INT_REM => {
                let top = constant()?.checked_sub(1)?;
                Some(ValueSet::from_bottom_to(size, Some(top)))
            }
            CPUI_INT_SREM => {
                let modulus = constant()?;
                let sign = 1u64 << (size * 8 - 1);
                let top = modulus.checked_sub(1).filter(|_| modulus <= sign)?;
                Some(ValueSet::from_bottom_to(size, Some(2 * top)).plus(top.wrapping_neg()))
            }
            CPUI_INT_DIV => {
                let divisor = constant().filter(|&k| k != 0)?;
                Some(input()?.mapped_in_order(|v| v / divisor))
            }
            CPUI_INT_RIGHT => {
                let shift = u32::try_from(constant()?).ok().filter(|&s| s < 64)?;
                Some(input()?.mapped_in_order(|v| v >> shift))
            }
            _ => None,
        }
    }
}

fn is_read_by(data: &Funcdata, vn: VarnodeId, wanted: impl Fn(&PcodeOp) -> bool) -> bool {
    data.vbank().get(vn).is_some_and(|v| {
        v.descend_iter()
            .filter_map(|reader| data.obank().get(reader))
            .any(wanted)
    })
}

fn meets_an_overflow_flag(data: &Funcdata, sign: VarnodeId) -> bool {
    let definition = |vn: VarnodeId| data.obank().get(data.vbank().get(vn)?.get_def()?);
    let is_overflow = |vn| {
        definition(vn).is_some_and(|op| matches!(op.code(), CPUI_INT_SBORROW | CPUI_INT_SCARRY))
    };
    is_read_by(data, sign, |reader| {
        matches!(
            reader.code(),
            CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_BOOL_XOR
        ) && (0..2)
            .filter_map(|slot| reader.get_in(slot))
            .any(is_overflow)
    })
}

fn reaches_a_join(data: &Funcdata, result: VarnodeId) -> bool {
    is_read_by(data, result, |reader| reader.code() == CPUI_MULTIEQUAL)
}

pub(crate) fn proven_result(data: &Funcdata, op: OpId) -> Option<bool> {
    let o = data.obank().get(op)?;
    let (code, left, right) = (o.code(), o.get_in(0)?, o.get_in(1)?);
    let out = o.get_out()?;
    if meets_an_overflow_flag(data, out) {
        return None;
    }
    let ranges = if reaches_a_join(data, out) {
        Ranges {
            data,
            branches: Vec::new(),
        }
    } else {
        Ranges::at(data, o.get_parent()?)
    };
    decide(code, &ranges.of(left, 0)?, &ranges.of(right, 0)?)
}

/// The value that `vn` copies, and whether it is negated on the way.
fn origin(data: &Funcdata, mut vn: VarnodeId) -> (VarnodeId, bool) {
    let mut negated = false;
    for _ in 0..MAX_DEPTH {
        let def = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|id| data.obank().get(id));
        let Some(op) = def.filter(|op| matches!(op.code(), CPUI_COPY | CPUI_BOOL_NEGATE)) else { break };
        let Some(from) = op.get_in(0) else { break };
        negated ^= op.code() == CPUI_BOOL_NEGATE;
        vn = from;
    }
    (vn, negated)
}

/// The condition of the CBRANCH `op`, if a branch on every path to it decided the same value.
pub(crate) fn decided_above(data: &Funcdata, op: OpId) -> Option<bool> {
    let branch = data.obank().get(op)?;
    let (value, negated) = origin(data, branch.get_in(1)?);
    let v = data.vbank().get(value)?;
    if v.is_constant() || v.is_free() || v.is_persist() {
        return None;
    }
    Ranges::at(data, branch.get_parent()?).branches.iter().find_map(|above| {
        let (other, flipped) = origin(data, above.condition);
        (other == value).then_some(above.holds != (negated != flipped))
    })
}

#[cfg(test)]
mod tests;
