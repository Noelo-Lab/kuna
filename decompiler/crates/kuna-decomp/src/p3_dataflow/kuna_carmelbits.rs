//! (kuna `carmelc tasking`) Tests of a bit that is the same on every path.
//!
//! The enables of the last five issues move through one word on Carmel, two bits
//! for each issue. A static mode ORs a one into its bits, whatever the flags were, so a
//! test of the bit depends on nothing. The word is a sum of shifted copies, which
//! the ordinary masks of possible ones cannot see through. Follow the bits that are known
//! to be zero and those known to be one. The level of a hardware loop is such a value too:
//! inside a loop it is the same on every pass, because each inner loop closes what it opened.

use crate::action::{ActionGroupList, Rule};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::universalaction::RuleRow;
use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode::{self, *};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const RULE: RuleRow = RuleRow { name: "carmelbits", group: "analysis", ctor: || Box::new(Test) };

struct Test;

const MAX_DEPTH: u32 = 16;
const MAX_NODES: u32 = 400;
/// How often the bits assumed where a loop begins may shrink.
const MAX_ROUNDS: usize = 6;

/// The bits known to be zero and to be one.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Bits { zero: u64, one: u64 }

impl Bits {
    const NOTHING: Self = Self { zero: 0, one: 0 };

    fn exact(value: u64) -> Self { Self { zero: !value, one: value } }

    fn known(self) -> u64 { self.zero | self.one }

    fn both(self, other: Self) -> Self { Self { zero: self.zero & other.zero, one: self.one & other.one } }

    fn not(self) -> Self { Self { zero: self.one, one: self.zero } }

    /// A bit of a sum is known where both bits and the carry into it are.
    fn add(self, other: Self, carry: u64) -> Self {
        let most = (!self.zero).wrapping_add(!other.zero).wrapping_add(carry);
        let least = self.one.wrapping_add(other.one).wrapping_add(carry);
        let carried = !(most ^ self.zero ^ other.zero) | (least ^ self.one ^ other.one);
        let known = self.known() & other.known() & carried;
        Self { zero: !most & known, one: least & known }
    }

    fn left(self, count: u32) -> Self {
        if count > 63 { return Self::exact(0); }
        Self { zero: self.zero << count | ((1u64 << count) - 1), one: self.one << count }
    }

    fn cut(self, mask: u64) -> Self { Self { zero: self.zero | !mask, one: self.one & mask } }
}

/// What is left to look at, and the bits assumed where a walk came through a loop.
struct Walk {
    nodes: u32,
    assumed: BTreeMap<VarnodeId, Bits>,
    /// The joins that read their own result.
    loops: BTreeSet<VarnodeId>,
}

/// The bits that all inputs of the join `vn` have. A loop reads its own result: assume the bits
/// of the input that has the most, and take away those that another input does
/// not keep, until every input has all that is left.
fn joined(data: &Funcdata, vn: VarnodeId, possible: Bits, depth: u32, walk: &mut Walk) -> Bits {
    let op = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|id| data.obank().get(id)).unwrap();
    let inputs: Vec<VarnodeId> = (0..op.num_input()).filter_map(|slot| op.get_in(slot)).collect();
    walk.assumed.insert(vn, possible);
    let first: Vec<Bits> = inputs.iter().map(|&v| bits(data, v, depth + 1, walk)).collect();
    if !walk.loops.remove(&vn) {
        // Paths that only meet here. Each input is known already.
        walk.assumed.remove(&vn);
        return first.into_iter().reduce(Bits::both).map_or(possible, |found| Bits {
            zero: found.zero | possible.zero & !found.one, one: found.one,
        });
    }
    let mut all = first.into_iter().max_by_key(|bits| bits.known().count_ones()).unwrap_or(possible);
    for _ in 0..MAX_ROUNDS {
        if all.known() == 0 { break; }
        walk.assumed.insert(vn, all);
        let next = inputs.iter().fold(all, |all, &v| all.both(bits(data, v, depth + 1, walk)));
        if next == all {
            walk.assumed.remove(&vn);
            return all;
        }
        all = next;
    }
    walk.assumed.remove(&vn);
    possible
}

fn bits(data: &Funcdata, vn: VarnodeId, depth: u32, walk: &mut Walk) -> Bits {
    if let Some(&assumed) = walk.assumed.get(&vn) {
        walk.loops.insert(vn);
        return assumed;
    }
    let Some(v) = data.vbank().get(vn) else { return Bits::NOTHING };
    let mask = calc_mask(v.get_size());
    if v.get_size() > 8 { return Bits::NOTHING; }
    if v.is_constant() { return Bits::exact(v.get_offset() & mask); }
    let possible = Bits { zero: !v.get_nz_mask() | !mask, one: 0 };
    let Some(op) = v.get_def().and_then(|id| data.obank().get(id)) else { return possible };
    if depth == MAX_DEPTH || walk.nodes == 0 { return possible; }
    walk.nodes -= 1;
    if op.code() == CPUI_MULTIEQUAL { return joined(data, vn, possible, depth, walk); }
    let mut input = |slot: i32| bits(data, op.get_in(slot).unwrap(), depth + 1, walk);
    let size = |slot: i32| data.vbank().get(op.get_in(slot).unwrap()).unwrap().get_size();
    let constant = |slot: i32| data.vbank().get(op.get_in(slot).unwrap()).filter(|v| v.is_constant()).map(|v| v.get_offset());
    let found = match op.code() {
        CPUI_COPY | CPUI_INT_ZEXT => input(0),
        CPUI_INT_AND => {
            let (a, b) = (input(0), input(1));
            Bits { zero: a.zero | b.zero, one: a.one & b.one }
        }
        CPUI_INT_OR => {
            let (a, b) = (input(0), input(1));
            Bits { zero: a.zero & b.zero, one: a.one | b.one }
        }
        CPUI_INT_XOR => {
            let (a, b) = (input(0), input(1));
            Bits { zero: a.zero & b.zero | a.one & b.one, one: a.zero & b.one | a.one & b.zero }
        }
        CPUI_INT_NEGATE => input(0).not(),
        CPUI_INT_2COMP => input(0).not().add(Bits::exact(0), 1),
        CPUI_INT_ADD => { let (a, b) = (input(0), input(1)); a.add(b, 0) }
        CPUI_INT_SUB => { let (a, b) = (input(0), input(1)); a.add(b.not(), 1) }
        CPUI_INT_MULT => match constant(1) {
            Some(factor) => {
                let word = input(0);
                (0..64).filter(|i| factor >> i & 1 != 0).fold(Bits::exact(0), |sum, i| sum.add(word.left(i), 0))
            }
            None => Bits::NOTHING,
        },
        CPUI_INT_LEFT => match constant(1) {
            Some(count) => input(0).left(count.min(64) as u32),
            None => Bits::NOTHING,
        },
        CPUI_INT_RIGHT => match constant(1) {
            Some(count @ 0..=63) => {
                let word = input(0).cut(calc_mask(size(0)));
                Bits { zero: word.zero >> count | !(u64::MAX >> count), one: word.one >> count }
            }
            Some(_) => Bits::exact(0),
            None => Bits::NOTHING,
        },
        CPUI_SUBPIECE => match constant(1) {
            Some(low @ 0..=7) if size(0) <= 8 => {
                let word = input(0);
                Bits { zero: word.zero >> (8 * low), one: word.one >> (8 * low) }
            }
            _ => Bits::NOTHING,
        },
        _ => Bits::NOTHING,
    };
    // Both are true, so together they say more.
    Bits { zero: (found.zero | possible.zero) & !found.one | !mask, one: found.one & mask }
}

/// The value of `op`, if only bits that are known decide it.
fn value(data: &Funcdata, op: OpId) -> Option<u64> {
    let test = data.obank().get(op)?;
    let constant = data.vbank().get(test.get_in(1)?).filter(|v| v.is_constant())?.get_offset();
    let word = test.get_in(0)?;
    if data.vbank().get(word)?.is_constant() { return None; }
    let bits = bits(data, word, 0, &mut Walk { nodes: MAX_NODES, assumed: BTreeMap::new(), loops: BTreeSet::new() });
    match test.code() {
        CPUI_INT_AND => (constant & !bits.known() == 0).then_some(bits.one & constant),
        code => {
            let mask = calc_mask(data.vbank().get(word)?.get_size());
            let differs = (bits.one & !constant | bits.zero & constant) & mask != 0;
            differs.then_some(u64::from(code == CPUI_INT_NOTEQUAL))
        }
    }
}

impl Rule for Test {
    fn get_op_list(&self) -> Vec<OpCode> { vec![CPUI_INT_AND, CPUI_INT_EQUAL, CPUI_INT_NOTEQUAL] }

    fn clone_rule(&self, groups: &ActionGroupList) -> Option<Box<dyn Rule>> {
        groups.contains(RULE.group).then_some(Box::new(Test))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> i32 {
        if !data.get_arch().tasking_c { return 0; }
        let Some(value) = value(data, op) else { return 0 };
        let size = data.obank().get(op).and_then(|op| op.get_out()).and_then(|v| data.vbank().get(v)).unwrap().get_size();
        let word = data.new_constant(size, value);
        data.op_remove_input(op, 1);
        data.op_set_opcode_code(op, CPUI_COPY);
        data.op_set_input(op, word, 0).unwrap();
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All words of four bits, with every choice of known bits.
    #[test]
    fn a_known_bit_of_a_sum_is_the_same_for_every_value() {
        let every = |known: u64, value: u64| (0..16u64).filter(move |x| (x ^ value) & known == 0);
        for (known, value) in (0..16u64).flat_map(|k| (0..16u64).map(move |v| (k, v))) {
            let a = Bits { zero: !value & known | !15, one: value & known };
            for (other_known, other) in [(15, 5), (3, 1), (12, 8), (0, 0), (10, 2)] {
                let b = Bits { zero: !other & other_known | !15, one: other & other_known };
                for carry in [0, 1] {
                    let sum = a.add(b, carry);
                    assert_eq!(sum.zero & sum.one, 0);
                    for x in every(known, value) {
                        for y in every(other_known, other) {
                            let exact = x + y + carry;
                            assert_eq!((exact & sum.zero, exact & sum.one), (0, sum.one), "{x} {y} {carry}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_static_enable_survives_its_copies() {
        // Bit 1 is one, bit 0 is not known, and four copies are two bits apart.
        let pass = Bits { zero: !3, one: 2 };
        let copies = (0..4).fold(Bits::exact(0), |sum, i| sum.add(pass.left(2 * i), 0));
        assert_eq!(copies.one & 0xaa, 0xaa);
        assert_eq!(copies.known() & 0x55, 0);
    }
}
