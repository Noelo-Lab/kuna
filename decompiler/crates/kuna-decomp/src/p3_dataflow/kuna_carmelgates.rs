//! (kuna `carmelc tasking`) The one enable that a conditional issue tests.
//!
//! Carmel keeps the enables of the last issues in one word, two bits for each, and an issue
//! under `ifexe` tests one of them. The lift moves the word on with sums of shifted copies and XORs, in
//! which the other enables cancel: for `x` of two bits, `(x * 0x5555 & 3) ^ x ^ y` is `y`. While
//! that is not seen, each test keeps all older enables alive, with the table that
//! gave them and the flags that the table was asked with.
//!
//! Follow the tested bit alone. If it is a bit of one other word, or its opposite, test that word.

use crate::action::{ActionGroupList, Rule};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::universalaction::RuleRow;
use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode::{self, *};
use std::collections::BTreeSet;

pub(crate) const RULE: RuleRow = RuleRow { name: "carmelgates", group: "analysis", ctor: || Box::new(Gate) };

struct Gate;

const MAX_DEPTH: u32 = 24;
const MAX_NODES: u32 = 256;

/// An XOR of single bits, and one if `odd`.
#[derive(Clone, Debug, Default, PartialEq)]
struct Sum { bits: BTreeSet<(VarnodeId, u32)>, odd: bool }

impl Sum {
    fn exact(odd: bool) -> Self { Self { bits: BTreeSet::new(), odd } }

    fn one(vn: VarnodeId, bit: u32) -> Self { Self { bits: BTreeSet::from([(vn, bit)]), odd: false } }

    fn constant(&self) -> Option<bool> { self.bits.is_empty().then_some(self.odd) }

    /// A bit that is there twice cancels.
    fn xor(self, other: Self) -> Self {
        Self { bits: self.bits.symmetric_difference(&other.bits).copied().collect(), odd: self.odd ^ other.odd }
    }

    fn not(self) -> Self { Self { odd: !self.odd, ..self } }

    /// `None` if the two do not decide it.
    fn and(self, other: Self) -> Option<Self> {
        match (self.constant(), other.constant()) {
            (Some(false), _) | (_, Some(false)) => Some(Self::exact(false)),
            (Some(true), _) => Some(other),
            (_, Some(true)) => Some(self),
            _ => (self == other).then_some(self),
        }
    }

    fn or(self, other: Self) -> Option<Self> { self.not().and(other.not()).map(Self::not) }
}

/// The places in a product with `factor` that bit `bit` can come from. `None` if copies of a word
/// with the possible bits `mask` overlap, so that a sum could carry.
fn copy_of(factor: u64, mask: u64, size: i32, bit: u32) -> Option<Option<u32>> {
    let (mut taken, mut from) = (0u64, None);
    for shift in (0..64).filter(|shift| factor >> shift & 1 != 0) {
        let copy = mask << shift & calc_mask(size);
        if taken & copy != 0 { return None; }
        taken |= copy;
        if copy >> bit & 1 != 0 { from = Some(bit - shift); }
    }
    Some(from)
}

fn follow(data: &Funcdata, vn: VarnodeId, bit: u32, depth: u32, nodes: &mut u32) -> Sum {
    let itself = Sum::one(vn, bit);
    let Some(v) = data.vbank().get(vn) else { return itself };
    if bit >= 8 * v.get_size() as u32 { return Sum::exact(false); }
    if v.is_constant() { return Sum::exact(v.get_offset() >> bit & 1 != 0); }
    if v.get_size() <= 8 && v.get_nz_mask() >> bit & 1 == 0 { return Sum::exact(false); }
    let Some(op) = v.get_def().and_then(|id| data.obank().get(id)) else { return itself };
    if v.get_size() > 8 || depth == MAX_DEPTH || *nodes == 0 { return itself; }
    *nodes -= 1;
    let word = |slot: i32| data.vbank().get(op.get_in(slot).unwrap()).unwrap();
    let constant = |slot: i32| Some(word(slot)).filter(|v| v.is_constant()).map(|v| v.get_offset());
    let mut input = |slot: i32, bit: u32| follow(data, op.get_in(slot).unwrap(), bit, depth + 1, nodes);
    let found = match op.code() {
        CPUI_COPY | CPUI_INT_ZEXT => Some(input(0, bit)),
        CPUI_SUBPIECE => constant(1).filter(|&low| low < 8).map(|low| input(0, bit + 8 * low as u32)),
        CPUI_INT_NEGATE => Some(input(0, bit).not()),
        CPUI_INT_XOR => { let a = input(0, bit); Some(a.xor(input(1, bit))) }
        CPUI_INT_AND => { let a = input(0, bit); a.and(input(1, bit)) }
        CPUI_INT_OR => { let a = input(0, bit); a.or(input(1, bit)) }
        CPUI_INT_ADD if word(0).get_nz_mask() & word(1).get_nz_mask() == 0 => { let a = input(0, bit); a.or(input(1, bit)) }
        CPUI_INT_LEFT => constant(1).map(|count| if u64::from(bit) < count { Sum::exact(false) } else { input(0, bit - count as u32) }),
        CPUI_INT_RIGHT => constant(1).map(|count| if count > 63 { Sum::exact(false) } else { input(0, bit + count as u32) }),
        CPUI_INT_MULT => constant(1).and_then(|factor| copy_of(factor, word(0).get_nz_mask(), v.get_size(), bit))
            .map(|from| from.map_or(Sum::exact(false), |from| input(0, from))),
        _ => None,
    };
    found.unwrap_or(itself)
}

impl Rule for Gate {
    fn get_op_list(&self) -> Vec<OpCode> { vec![CPUI_INT_EQUAL, CPUI_INT_NOTEQUAL] }

    fn clone_rule(&self, groups: &ActionGroupList) -> Option<Box<dyn Rule>> {
        groups.contains(RULE.group).then_some(Box::new(Gate))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> i32 {
        if !data.get_arch().tasking_c { return 0; }
        let Some((equal, word, bit)) = tested(data, op) else { return 0 };
        let sum = follow(data, word, bit, 0, &mut { MAX_NODES });
        if let Some(value) = sum.constant() {
            let result = data.new_constant(1, u64::from(value != equal));
            data.op_remove_input(op, 1);
            data.op_set_opcode_code(op, CPUI_COPY);
            data.op_set_input(op, result, 0).unwrap();
            return 1;
        }
        let Some(&(from, place)) = sum.bits.first().filter(|_| sum.bits.len() == 1) else { return 0 };
        if from == word { return 0; }
        let Some(size) = data.vbank().get(from).filter(|v| !v.is_free()).map(|v| v.get_size()) else { return 0 };
        let addr = data.obank().get(op).unwrap().get_addr().clone();
        let test = data.new_op(2, addr);
        data.op_set_opcode_code(test, CPUI_INT_AND);
        let Ok(out) = data.new_unique_out(size, test) else { return 0 };
        let mask = data.new_constant(size, 1u64 << place);
        data.op_set_input(test, from, 0).unwrap();
        data.op_set_input(test, mask, 1).unwrap();
        data.op_insert_before(test, op);
        let zero = data.new_constant(size, 0);
        data.op_set_input(op, out, 0).unwrap();
        data.op_set_input(op, zero, 1).unwrap();
        if sum.odd { data.op_set_opcode_code(op, if equal { CPUI_INT_NOTEQUAL } else { CPUI_INT_EQUAL }); }
        1
    }
}

/// `(word & 1 << bit) == 0`, or `!=`: whether it is `==`, the word and the bit.
fn tested(data: &Funcdata, op: OpId) -> Option<(bool, VarnodeId, u32)> {
    let op = data.obank().get(op)?;
    let constant = |v: VarnodeId| data.vbank().get(v).filter(|v| v.is_constant()).map(|v| v.get_offset());
    if constant(op.get_in(1)?)? != 0 { return None; }
    let masked = op.get_in(0)?;
    let and = data.vbank().get(masked)?.get_def().and_then(|id| data.obank().get(id)).filter(|and| and.code() == CPUI_INT_AND)?;
    let mask = constant(and.get_in(1)?).filter(|mask| mask.is_power_of_two())?;
    Some((op.code() == CPUI_INT_EQUAL, and.get_in(0)?, mask.trailing_zeros()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The word of the lift for two bits `x` and new ones `y`.
    #[test]
    fn a_product_has_one_source_for_each_bit() {
        for x in 0..4u64 {
            let product = x * 0x5555 & 0xffff;
            for bit in 0..16 {
                let from = copy_of(0x5555, 3, 2, bit).unwrap().unwrap();
                assert_eq!(product >> bit & 1, x >> from & 1, "{x} {bit}");
            }
        }
        // Copies of three bits, two apart, overlap and can carry.
        assert_eq!(copy_of(0x5555, 7, 2, 0), None);
        assert_eq!(copy_of(1, 1, 2, 3), Some(None));
    }

    #[test]
    fn equal_bits_cancel_and_constants_decide() {
        let [a, b] = [Sum::one(VarnodeId::default(), 0), Sum::one(VarnodeId::default(), 1)];
        assert_eq!(a.clone().xor(b.clone()).xor(a.clone()), b);
        assert_eq!(a.clone().and(Sum::exact(false)), Some(Sum::exact(false)));
        assert_eq!(a.clone().or(Sum::exact(true)), Some(Sum::exact(true)));
        assert_eq!(a.clone().or(Sum::exact(false)), Some(a.clone()));
        assert_eq!(a.clone().not().or(b), None);
        assert_eq!(a.clone().and(a.clone()), Some(a));
    }
}
