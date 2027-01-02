use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode::{self, *};

use super::facts::At;

const MAX_TERMS: usize = 24;
const MAX_FACTORS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Atom {
    pub at: At,
    pub input: Option<usize>,
}

type Product = Vec<Atom>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Bits(BTreeMap<Product, u64>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Sealed {
    bits: Rc<Bits>,
    sites: u64,
}

fn site(at: u64) -> u64 {
    1 << (at.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58)
}

impl Sealed {
    pub fn new(bits: Rc<Bits>) -> Self {
        let atoms = bits.0.keys().flatten();
        let sites = atoms.fold(0, |all, atom| all | site(atom.at.0));
        Self { bits, sites }
    }

    pub fn bits(&self) -> &Rc<Bits> {
        &self.bits
    }

    pub fn set_in(&self, sites: &[u64]) -> bool {
        self.bits
            .0
            .keys()
            .flatten()
            .any(|atom| sites.binary_search(&atom.at.0).is_ok())
    }

    pub fn is_set_again(&self, at: At) -> bool {
        let set_again = |atom: &Atom| atom.at.0 == at.0 && atom.at.1 >= at.1;
        self.sites & site(at.0) != 0 && self.bits.0.keys().flatten().any(set_again)
    }
}

impl Bits {
    pub fn constant(value: u64) -> Self {
        Self::term(Vec::new(), value)
    }

    pub fn of(atom: Atom, mask: u64) -> Self {
        Self::term(vec![atom], mask)
    }

    fn term(product: Product, mask: u64) -> Self {
        let mut bits = Self::default();
        bits.flip(product, mask);
        bits
    }

    fn flip(&mut self, product: Product, mask: u64) {
        let held = self.0.remove(&product).unwrap_or(0) ^ mask;
        if held != 0 {
            self.0.insert(product, held);
        }
    }

    pub fn as_constant(&self) -> Option<u64> {
        let constant = self.constant_part();
        (self.0.len() == usize::from(constant != 0)).then_some(constant)
    }

    pub fn within(&self, mask: u64) -> Self {
        let kept = self.0.iter().map(|(product, m)| (product, m & mask));
        let kept = kept.filter(|&(_, mask)| mask != 0);
        Self(
            kept.map(|(product, mask)| (product.clone(), mask))
                .collect(),
        )
    }

    fn constant_part(&self) -> u64 {
        self.0.get(&Product::new()).copied().unwrap_or(0)
    }

    fn undecided(&self) -> u64 {
        let products = self.0.iter().filter(|(product, _)| !product.is_empty());
        products.fold(0, |all, (_, mask)| all | mask)
    }

    pub fn possible(&self) -> u64 {
        self.undecided() | self.constant_part()
    }

    fn is_never_zero(&self) -> bool {
        self.constant_part() & !self.undecided() != 0
    }

    fn xor(&self, other: &Self) -> Self {
        let mut all = self.clone();
        for (product, &mask) in &other.0 {
            all.flip(product.clone(), mask);
        }
        all
    }

    fn and(&self, other: &Self) -> Self {
        let mut all = Self::default();
        for (left, a) in &self.0 {
            for (right, b) in other.0.iter().filter(|&(_, b)| a & b != 0) {
                let mut product: Product = left.iter().chain(right).copied().collect();
                product.sort_unstable();
                product.dedup();
                all.flip(product, a & b);
            }
        }
        all
    }

    fn is_small(&self) -> bool {
        self.0.len() <= MAX_TERMS && self.0.keys().all(|product| product.len() <= MAX_FACTORS)
    }

    fn sign_extended(&self, from: u64, to: u64) -> Self {
        let sign = from ^ (from >> 1);
        let extended = |mask: u64| {
            if mask & sign != 0 {
                mask | (to & !from)
            } else {
                mask
            }
        };
        let terms = self
            .0
            .iter()
            .map(|(product, &mask)| (product.clone(), extended(mask)));
        Self(terms.collect())
    }

    pub fn result(opc: OpCode, out: u32, width: u32, inputs: &[Rc<Bits>], atom: Atom) -> Bits {
        let full = calc_mask(out as i32);
        let fresh = |mask: u64| Bits::of(atom, mask & full);
        let low_bit = |low: Bits| low.within(1).xor(&fresh(!1));
        let found = match (opc, inputs) {
            (CPUI_COPY | CPUI_INT_ZEXT, [a]) => Bits::clone(a),
            (CPUI_INT_SEXT, [a]) => a.sign_extended(calc_mask(width as i32), full),
            (CPUI_SUBPIECE, [a, skipped]) if skipped.as_constant() == Some(0) => a.within(full),
            (CPUI_INT_NEGATE, [a]) => a.xor(&Bits::constant(full)),
            (CPUI_BOOL_NEGATE, [a]) => a.xor(&Bits::constant(1)),
            (CPUI_INT_XOR | CPUI_BOOL_XOR, [a, b]) => a.xor(b),
            (CPUI_INT_AND | CPUI_BOOL_AND, [a, b]) => a.and(b),
            (CPUI_INT_OR | CPUI_BOOL_OR, [a, b]) => a.xor(b).xor(&a.and(b)),
            (CPUI_INT_ADD, [a, b]) if a.possible() & b.possible() == 0 => a.xor(b),
            (CPUI_INT_ADD | CPUI_INT_SUB, [a, b]) => low_bit(a.xor(b)),
            (CPUI_INT_2COMP, [a]) => low_bit(a.within(1)),
            (CPUI_INT_MULT, [a, b]) => low_bit(a.within(1).and(&b.within(1))),
            (CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL, [a, b]) => {
                let differs = a.xor(b);
                let differs = if differs.is_never_zero() {
                    Bits::constant(1)
                } else if differs.possible() <= 1 {
                    differs
                } else {
                    fresh(1)
                };
                match opc {
                    CPUI_INT_EQUAL => differs.xor(&Bits::constant(1)),
                    _ => differs,
                }
            }
            (
                CPUI_INT_LESS | CPUI_INT_LESSEQUAL | CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL
                | CPUI_INT_CARRY | CPUI_INT_SCARRY | CPUI_INT_SBORROW | CPUI_FLOAT_EQUAL
                | CPUI_FLOAT_NOTEQUAL | CPUI_FLOAT_LESS | CPUI_FLOAT_LESSEQUAL | CPUI_FLOAT_NAN,
                _,
            ) => fresh(1),
            _ => fresh(full),
        };
        if found.is_small() {
            found
        } else {
            fresh(found.possible())
        }
    }
}

#[cfg(test)]
mod tests;
