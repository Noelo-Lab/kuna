use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use smallvec::{smallvec, SmallVec};

use super::expr::{Arena, BinOp, ExprId, Node};
use super::normal::{
    moebius, uniform_coefficient, AtomSet, Columns, Poly, INPUT_COLUMNS, MAX_ATOMS, MAX_TERM_INPUTS,
};
use super::{Algebra, Method};

const MAX_LOW: u32 = 6;
const MAX_BITS: usize = 32;
const MAX_TABLE_BITS: u32 = 10;
const MAX_PARITY_ATOMS: u32 = 6;
const MAX_OPENED_ATOMS: u32 = 3;
const MAX_MASKS: usize = 2;
const MAX_REFOLDED: usize = 2;
const MAX_EXPANDED: usize = 4;
const MAX_MULTIPLIED_BITS: u32 = 2;
const ROWS_PER_STEP: usize = 16;
const STACK_ROWS: usize = 16;
const LEAST_SHARE_SAVED: usize = 8;
const STEPS: u32 = 10_000;

type BitSet = u32;
type Table = BTreeMap<BitSet, u64>;
type Monomial = (Vec<AtomSet>, u64);
type Beside = (Split, Vec<(ExprId, u64)>);

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Split {
    wide: Poly,
    low: Table,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Bit {
    Atom(usize, u32),
    Parity(BTreeSet<AtomSet>),
    Sum(Vec<Monomial>, u32),
}

#[derive(Clone, Copy)]
enum Value {
    Computed(ExprId),
    Masked(AtomSet, u64),
}

#[derive(Clone)]
struct Atom {
    value: Value,
    form: Option<Rc<Split>>,
    whole: Option<Rc<Split>>,
}

#[derive(Clone)]
struct Term {
    inputs: Vec<usize>,
    columns: Columns,
    holds_at_the_low_bits: bool,
}

struct Run {
    tail: u64,
    uniform: bool,
    residual: Vec<(u32, u64)>,
}

#[derive(Clone, Copy)]
struct Reference {
    atom: usize,
    complemented: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Reading {
    splits_sums: bool,
    apart: u32,
}

pub(super) const READINGS: [Reading; 4] = [
    Reading {
        splits_sums: false,
        apart: 0,
    },
    Reading {
        splits_sums: true,
        apart: 0,
    },
    Reading {
        splits_sums: true,
        apart: 1,
    },
    Reading {
        splits_sums: true,
        apart: 2,
    },
];

#[derive(Clone)]
pub(super) struct Space {
    mask: u64,
    reading: Reading,
    steps: u32,
    forms: BTreeMap<ExprId, Option<Rc<Split>>>,
    joined: BTreeSet<ExprId>,
    atoms: Vec<Atom>,
    factors: BTreeMap<Rc<Split>, usize>,
    masked: BTreeMap<(AtomSet, u64), usize>,
    terms: BTreeMap<Rc<Split>, Term>,
    term_atoms: BTreeMap<Rc<Split>, usize>,
    low_parts: BTreeMap<Table, (u32, ExprId)>,
    shifted: BTreeMap<(Rc<Split>, u32), usize>,
    bits: Vec<Bit>,
    bit_index: BTreeMap<Bit, usize>,
    atom_bits: BTreeMap<(usize, u32), Table>,
}

struct Attempt {
    space: Rc<Space>,
    steps: u32,
}

pub(super) struct Joined {
    best: ExprId,
    steps: u64,
    has_shift: bool,
}

pub(super) struct Attempts {
    current: Attempt,
    from_nothing: BTreeMap<ExprId, Attempt>,
}

impl Attempts {
    #[cfg(test)]
    pub(super) fn steps_left(&self) -> u32 {
        self.current.steps
    }

    fn steps_spent(&self) -> u64 {
        u64::from(STEPS - self.current.steps)
    }

    pub(super) fn new(mask: u64, reading: Reading) -> Self {
        Self {
            current: Attempt {
                space: Rc::new(Space::new(mask, reading)),
                steps: STEPS,
            },
            from_nothing: BTreeMap::new(),
        }
    }

    fn change<T>(&mut self, act: impl FnOnce(&mut Space) -> T) -> T {
        let space = Rc::make_mut(&mut self.current.space);
        space.steps = self.current.steps;
        let out = act(space);
        self.current.steps = space.steps;
        out
    }

    fn form(&mut self, arena: &Arena, e: ExprId) -> Option<Rc<Split>> {
        match self.current.space.forms.get(&e) {
            Some(known) => known.clone(),
            None => self.change(|space| space.form(arena, e)),
        }
    }

    fn form_from_nothing(&mut self, arena: &Arena, e: ExprId) -> Option<Rc<Split>> {
        let before = self.current.steps;
        let form = self.form(arena, e);
        let attempt = Attempt {
            space: Rc::clone(&self.current.space),
            steps: before - self.current.steps,
        };
        self.from_nothing.insert(e, attempt);
        form
    }

    pub(super) fn form_or_start_over(&mut self, arena: &Arena, e: ExprId) -> Option<Rc<Split>> {
        let form = if self.current.space.forms.is_empty() {
            self.form_from_nothing(arena, e)
        } else {
            self.form(arena, e)
        };
        if form.is_some() {
            return form;
        }
        let left = self.current.steps;
        match self.from_nothing.get(&e).filter(|a| a.steps <= left) {
            Some(known) => {
                self.current = Attempt {
                    space: Rc::clone(&known.space),
                    steps: left - known.steps,
                };
                self.form(arena, e)
            }
            None => {
                let (mask, reading) = (self.current.space.mask, self.current.space.reading);
                self.current.space = Rc::new(Space::new(mask, reading));
                self.form_from_nothing(arena, e)
            }
        }
    }
}

fn low_mask(bits: u32) -> u64 {
    (1 << bits) - 1
}

fn accumulate(sum: &mut Table, add: &Table, coef: u64, mask: u64) {
    for (&key, &c) in add {
        let entry = sum.entry(key).or_insert(0);
        *entry = entry.wrapping_add(c.wrapping_mul(coef)) & mask;
    }
    sum.retain(|_, c| *c != 0);
}

fn members(set: AtomSet) -> impl Iterator<Item = usize> {
    (0..AtomSet::BITS as usize).filter(move |i| set >> i & 1 == 1)
}

fn subsets(of: AtomSet) -> impl Iterator<Item = AtomSet> {
    std::iter::successors(Some(of), move |&set| {
        set.checked_sub(1).map(|below| below & of)
    })
}

fn position_among(read: &[u32], key: BitSet) -> usize {
    read.iter()
        .enumerate()
        .fold(0, |row, (i, b)| row | ((key >> b & 1) as usize) << i)
}

fn sum_over_subsets(values: &mut [u64]) {
    let mut step = 1;
    while step < values.len() {
        for row in 0..values.len() {
            if row & step != 0 {
                values[row] = values[row].wrapping_add(values[row ^ step]);
            }
        }
        step <<= 1;
    }
}

fn opened_bits(mask: u64) -> u32 {
    MAX_LOW.min(mask.count_ones() / 2)
}

fn inverse_of_odd(value: u64) -> u64 {
    (0..5).fold(value, |inverse, _| {
        inverse.wrapping_mul(2u64.wrapping_sub(value.wrapping_mul(inverse)))
    })
}

fn sign_extended(value: u64, known: u64, mask: u64) -> u64 {
    if value > known >> 1 {
        value | mask & !known
    } else {
        value
    }
}

fn tail_of(coefs: &[u64], mask: u64) -> u64 {
    uniform_coefficient(coefs, mask).unwrap_or_else(|| {
        let low = opened_bits(mask);
        sign_extended(coefs[low as usize], mask >> low, mask)
    })
}

fn run_of(coefs: &[u64], mask: u64) -> Run {
    if let Some(tail) = uniform_coefficient(coefs, mask) {
        return Run {
            tail,
            uniform: true,
            residual: Vec::new(),
        };
    }
    let low = opened_bits(mask);
    let tail = tail_of(coefs, mask);
    let agrees = |&(b, &c): &(usize, &u64)| c == tail & (mask >> b);
    Run {
        tail,
        uniform: coefs
            .iter()
            .enumerate()
            .skip(low as usize)
            .all(|entry| agrees(&entry)),
        residual: coefs
            .iter()
            .enumerate()
            .take(low as usize)
            .filter(|entry| !agrees(entry))
            .map(|(b, &c)| (b as u32, c.wrapping_sub(tail) & (mask >> b)))
            .collect(),
    }
}

impl Split {
    fn constant(value: u64, mask: u64) -> Self {
        Self {
            wide: Poly {
                constant: value & mask,
                mask,
                ..Poly::default()
            },
            low: Table::new(),
        }
    }

    fn of_table(mut table: Table, mask: u64) -> Self {
        let constant = table.remove(&0).unwrap_or(0);
        Self {
            low: table,
            ..Self::constant(constant, mask)
        }
    }

    fn of_atom(reference: Reference, mask: u64) -> Self {
        let mut out = Self::constant(if reference.complemented { mask } else { 0 }, mask);
        let coef = if reference.complemented { mask } else { 1 };
        out.wide.add_term(vec![1 << reference.atom], coef, mask);
        out
    }

    fn plus(self, other: Self) -> Self {
        let mask = self.wide.mask;
        let mut low = self.low;
        accumulate(&mut low, &other.low, 1, mask);
        Self {
            wide: self.wide.plus(other.wide, mask),
            low,
        }
    }

    fn plus_table(mut self, table: &Table, coef: u64) -> Self {
        let mask = self.wide.mask;
        accumulate(&mut self.low, table, coef, mask);
        let constant = self.low.remove(&0).unwrap_or(0);
        self.wide.constant = self.wide.constant.wrapping_add(constant) & mask;
        self.wide = self.wide.drop_zeros();
        self
    }

    fn times(self, coef: u64) -> Self {
        let mask = self.wide.mask;
        let mut low = Table::new();
        accumulate(&mut low, &self.low, coef, mask);
        Self {
            wide: self.wide.times_constant(coef, mask),
            low,
        }
    }

    fn complement(self) -> Self {
        let mask = self.wide.mask;
        self.times(mask).plus(Self::constant(mask, mask))
    }

    fn as_constant(&self) -> Option<u64> {
        (self.low.is_empty() && self.wide.linear.is_empty() && self.wide.products.is_empty())
            .then_some(self.wide.constant)
    }

    fn as_reference(&self) -> Option<Reference> {
        let mask = self.wide.mask;
        if !self.low.is_empty() || !self.wide.products.is_empty() || self.wide.linear.len() != 1 {
            return None;
        }
        let (&set, coefs) = self.wide.linear.first_key_value()?;
        let complemented = match (uniform_coefficient(coefs, mask)?, self.wide.constant) {
            (1, 0) => false,
            (coef, constant) if coef == mask && constant == mask => true,
            _ => return None,
        };
        (set.count_ones() == 1).then_some(Reference {
            atom: set.trailing_zeros() as usize,
            complemented,
        })
    }

    fn tails(&self) -> SmallVec<[(AtomSet, u64); 8]> {
        let linear = self.wide.linear.iter();
        linear
            .map(|(&set, coefs)| (set, tail_of(coefs, self.wide.mask)))
            .filter(|(_, c)| *c != 0)
            .collect()
    }

    fn sums_are_multiples(&self, other: &Self, by: u64) -> bool {
        let mask = self.wide.mask;
        let agrees = |c: u64, d: u64| c == d.wrapping_mul(by) & mask;
        let (tails, others) = (self.tails(), other.tails());
        let (products, other_products) = (&self.wide.products, &other.wide.products);
        tails.len() == others.len()
            && products.len() == other_products.len()
            && tails
                .iter()
                .zip(&others)
                .all(|(&(x, c), &(y, d))| x == y && agrees(c, d))
            && products
                .iter()
                .zip(other_products)
                .all(|((x, &c), (y, &d))| x == y && agrees(c, d))
    }
}

impl Space {
    pub(super) fn new(mask: u64, reading: Reading) -> Self {
        Self {
            mask,
            reading,
            steps: STEPS,
            forms: BTreeMap::new(),
            joined: BTreeSet::new(),
            atoms: Vec::new(),
            factors: BTreeMap::new(),
            masked: BTreeMap::new(),
            terms: BTreeMap::new(),
            term_atoms: BTreeMap::new(),
            low_parts: BTreeMap::new(),
            shifted: BTreeMap::new(),
            bits: Vec::new(),
            bit_index: BTreeMap::new(),
            atom_bits: BTreeMap::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn form_after_a_failure(
        &mut self,
        arena: &Arena,
        e: ExprId,
    ) -> (Option<Rc<Split>>, u32) {
        if self.form(arena, e).is_none() {
            *self = Self {
                steps: self.steps,
                ..Self::new(self.mask, self.reading)
            };
        }
        (self.form(arena, e), self.steps)
    }

    fn spend(&mut self, steps: usize) -> Option<()> {
        self.steps = self.steps.checked_sub(steps as u32)?;
        Some(())
    }

    fn over_rows<const N: usize>(
        &mut self,
        inputs: [&Table; N],
        f: impl Fn([u64; N]) -> u64,
    ) -> Option<Table> {
        let support = inputs
            .iter()
            .flat_map(|table| table.keys())
            .fold(0, |all, key| all | key);
        if support.count_ones() > MAX_TABLE_BITS {
            return None;
        }
        let read: SmallVec<[u32; MAX_TABLE_BITS as usize]> = (0..BitSet::BITS)
            .filter(|b| support >> b & 1 == 1)
            .collect();
        let rows = 1usize << read.len();
        self.spend(Self::steps_over(N, rows))?;
        let values = inputs.map(|table| {
            let mut dense: SmallVec<[u64; STACK_ROWS]> = smallvec![0; rows];
            for (&key, &c) in table {
                dense[position_among(&read, key)] = c;
            }
            sum_over_subsets(&mut dense);
            dense
        });
        let mut out: SmallVec<[u64; STACK_ROWS]> = (0..rows)
            .map(|row| f(std::array::from_fn(|i| values[i][row] & self.mask)))
            .collect();
        moebius(&mut out);
        let mut table = Table::new();
        for (row, c) in out.into_iter().enumerate() {
            if c & self.mask != 0 {
                let bits = read.iter().enumerate();
                let set = bits.filter(|(i, _)| row >> i & 1 == 1);
                table.insert(set.fold(0, |set, (_, b)| set | 1 << b), c & self.mask);
            }
        }
        Some(table)
    }

    fn steps_over(inputs: usize, rows: usize) -> usize {
        1 + inputs * rows / ROWS_PER_STEP
    }

    fn holds_everywhere<const N: usize>(
        &mut self,
        inputs: [&Table; N],
        f: impl Fn([u64; N]) -> bool,
    ) -> Option<bool> {
        self.over_rows(inputs, |v| u64::from(!f(v)))
            .map(|failures| failures.is_empty())
    }

    fn bit(&mut self, key: Bit) -> Option<Table> {
        let index = match self.bit_index.get(&key) {
            Some(&known) => known,
            None if self.bits.len() == MAX_BITS => return None,
            None => {
                self.bits.push(key.clone());
                self.bit_index.insert(key, self.bits.len() - 1);
                self.bits.len() - 1
            }
        };
        Some(Table::from([(1 << index, 1)]))
    }

    fn atom_bit(&mut self, atom: usize, at: u32) -> Option<Table> {
        if let Some(known) = self.atom_bits.get(&(atom, at)) {
            return Some(known.clone());
        }
        let form = self.atoms[atom].form.clone();
        let bit = match form.filter(|_| self.reading.splits_sums) {
            None => self.bit(Bit::Atom(atom, at))?,
            Some(form) => {
                let low = self.low_value(&form, at + 1)?;
                self.over_rows([&low], |[v]| v >> at & 1)?
            }
        };
        self.atom_bits.insert((atom, at), bit.clone());
        Some(bit)
    }

    fn set_bit(&mut self, set: AtomSet, at: u32) -> Option<Table> {
        let mut all: Option<Table> = None;
        for atom in members(set) {
            let bit = self.atom_bit(atom, at)?;
            all = Some(match all {
                Some(all) => self.over_rows([&all, &bit], |[a, b]| a & b)?,
                None => {
                    let support = bit.keys().fold(0, |all, key| all | key);
                    self.spend(Self::steps_over(2, 1 << support.count_ones()))?;
                    bit
                }
            });
        }
        Some(all.unwrap_or_else(|| Table::from([(0, 1)])))
    }

    fn parity(&mut self, sum: &[Monomial]) -> Option<Table> {
        let mut odd: BTreeSet<AtomSet> = BTreeSet::new();
        for (factors, _) in sum.iter().filter(|(_, c)| c & 1 == 1) {
            let set = factors.iter().fold(0, |all, set| all | set);
            if !odd.remove(&set) {
                odd.insert(set);
            }
        }
        let read = odd.iter().fold(0, |all, set| all | set);
        if odd.len() > 1 && read.count_ones() > MAX_PARITY_ATOMS {
            return self.bit(Bit::Parity(odd));
        }
        odd.into_iter().try_fold(Table::new(), |all, set| {
            let bit = self.set_bit(set, 0)?;
            self.over_rows([&all, &bit], |[a, b]| a ^ b)
        })
    }

    fn multiple_of_set(&mut self, set: AtomSet, coef: u64, bits: u32) -> Option<Table> {
        let mut out = Table::new();
        for b in 0..bits {
            let bit = self.set_bit(set, b)?;
            accumulate(&mut out, &bit, coef << b, low_mask(bits));
        }
        Some(out)
    }

    fn sum_bit(&mut self, sum: &[Monomial], at: u32) -> Option<Table> {
        let carried: Vec<Monomial> = sum
            .iter()
            .map(|(factors, c)| (factors.clone(), c & low_mask(at)))
            .filter(|(_, c)| *c != 0)
            .collect();
        let topmost: Vec<Monomial> = sum
            .iter()
            .map(|(factors, c)| (factors.clone(), c >> at & 1))
            .collect();
        let flips = self.parity(&topmost)?;
        let twos = carried.iter().map(|(_, c)| c.trailing_zeros()).min();
        let bit = match (&carried[..], twos) {
            ([], _) | (_, None) => return Some(flips),
            (_, Some(twos)) if twos > 0 => {
                let halved: Vec<Monomial> = carried
                    .into_iter()
                    .map(|(key, c)| (key, c >> twos))
                    .collect();
                self.sum_bit(&halved, at - twos)?
            }
            ([(factors, coef)], _) if factors.len() == 1 => {
                let value = self.multiple_of_set(factors[0], *coef, at + 1)?;
                self.over_rows([&value], |[v]| v >> at & 1)?
            }
            _ => self.bit(Bit::Sum(carried, at))?,
        };
        self.over_rows([&bit, &flips], |[a, b]| a ^ b)
    }

    fn bits_of_set(&mut self, set: AtomSet, coefs: &[u64], bits: u32) -> Option<Table> {
        let mut out = Table::new();
        for b in 0..bits {
            let bit = self.set_bit(set, b)?;
            accumulate(&mut out, &bit, coefs[b as usize] << b, low_mask(bits));
        }
        Some(out)
    }

    fn is_a_multiple_of_a_bitwise_term(&self, wide: &Poly) -> bool {
        let read = wide.linear.keys().fold(0, |all, set| all | set);
        if !wide.products.is_empty() || read.count_ones() > MAX_OPENED_ATOMS {
            return false;
        }
        let tails: Vec<(AtomSet, u64)> = wide
            .linear
            .iter()
            .map(|(&set, coefs)| (set, run_of(coefs, self.mask)))
            .filter(|(_, run)| run.uniform)
            .map(|(set, run)| (set, run.tail))
            .collect();
        let mut only = None;
        for row in subsets(read) {
            let present = tails.iter().filter(|(set, _)| set & !row == 0);
            let value = present.fold(0, |sum: u64, (_, c)| sum.wrapping_add(*c)) & self.mask;
            if value != 0 && *only.get_or_insert(value) != value {
                return false;
            }
        }
        only.is_some()
    }

    fn term_of_bitwise_values(&self, form: &Split) -> Option<Term> {
        let (mask, wide) = (self.mask, &form.wide);
        let complemented = wide.constant == mask;
        let inputs: Vec<usize> =
            members(wide.linear.keys().fold(0, |all, set| all | set)).collect();
        if !form.low.is_empty()
            || !wide.products.is_empty()
            || inputs.len() > MAX_TERM_INPUTS
            || !complemented && wide.constant != 0
        {
            return None;
        }
        let sets: SmallVec<[(usize, &Vec<u64>); 1 << MAX_TERM_INPUTS]> = wide
            .linear
            .iter()
            .map(|(set, coefs)| {
                let read = inputs.iter().enumerate();
                let rows = read.filter(|(_, atom)| set >> **atom & 1 == 1);
                (rows.fold(0, |row, (i, _)| row | 1 << i), coefs)
            })
            .collect();
        let column_at = |b: usize| {
            let mut sums = [0u64; 1 << MAX_TERM_INPUTS];
            for &(set, coefs) in &sets {
                sums[set] = coefs[b];
            }
            sum_over_subsets(&mut sums);
            let mut column = 0u16;
            for (row, sum) in sums.into_iter().enumerate() {
                let value = if complemented {
                    sum.wrapping_neg()
                } else {
                    sum
                } & (mask >> b);
                match value {
                    0 => {}
                    1 => column |= 1 << row,
                    _ => return None,
                }
            }
            Some(column)
        };
        let bits = mask.count_ones() as usize;
        let mut columns: Columns = [0; 64];
        columns[0] = column_at(0)?;
        for b in 1..bits {
            let same_as_below =
                |(_, coefs): &(usize, &Vec<u64>)| coefs[b] == coefs[b - 1] & (mask >> b);
            columns[b] = if sets.iter().all(same_as_below) {
                columns[b - 1]
            } else {
                column_at(b)?
            };
        }
        let holds = |atom: &usize| self.atoms[*atom].form.is_none() || self.reading.apart == 0;
        let term = Term {
            holds_at_the_low_bits: inputs.iter().all(holds),
            inputs,
            columns,
        };
        Some(if complemented {
            term.complement()
        } else {
            term
        })
    }

    fn low_value(&mut self, split: &Split, bits: u32) -> Option<Table> {
        let kept = low_mask(bits);
        let mut out = split.low.clone();
        accumulate(&mut out, &Table::from([(0, 1)]), split.wide.constant, kept);
        let mut sum: Vec<Monomial> = Vec::new();
        let bitwise = self.is_a_multiple_of_a_bitwise_term(&split.wide);
        for (&set, coefs) in &split.wide.linear {
            if bitwise || self.reads_a_formed_atom(set) {
                if let Some(value) = self.bits_of_set(set, coefs, bits) {
                    accumulate(&mut out, &value, 1, kept);
                    continue;
                }
            }
            let run = run_of(coefs, self.mask);
            if run.uniform {
                sum.push((vec![set], run.tail & kept));
                for (b, c) in run.residual.into_iter().filter(|&(b, _)| b < bits) {
                    let bit = self.set_bit(set, b)?;
                    accumulate(&mut out, &bit, c << b, kept);
                }
            } else {
                for b in 0..bits {
                    let bit = self.set_bit(set, b)?;
                    accumulate(&mut out, &bit, coefs[b as usize] << b, kept);
                }
            }
        }
        let products = split.wide.products.iter();
        sum.extend(products.map(|(key, &c)| (key.clone(), c & kept)));
        sum.retain(|(_, c)| *c != 0);
        match &sum[..] {
            [] => {}
            [(factors, coef)] if factors.len() == 1 => {
                let value = self.multiple_of_set(factors[0], *coef, bits)?;
                accumulate(&mut out, &value, 1, kept);
            }
            _ => {
                let twos = sum.iter().map(|(_, c)| c.trailing_zeros()).min()?;
                let multiplier = sum.iter().map(|(_, c)| c >> twos).find(|c| c & 1 == 1)?;
                let inverse = inverse_of_odd(multiplier);
                for (_, c) in &mut sum {
                    *c = c.wrapping_mul(inverse) & kept;
                }
                for b in 0..bits {
                    let bit = self.sum_bit(&sum, b)?;
                    accumulate(&mut out, &bit, multiplier << b, kept);
                }
            }
        }
        out.retain(|_, c| {
            *c &= kept;
            *c != 0
        });
        self.over_rows([&out], |[v]| v & kept)
    }

    fn reads_a_formed_atom(&self, set: AtomSet) -> bool {
        members(set).any(|atom| self.atoms[atom].form.is_some())
    }

    fn settle(&mut self, mut split: Split) -> Option<Split> {
        loop {
            self.spend(1)?;
            if let Cow::Owned(reduced) = split.wide.reduced() {
                split.wide = reduced;
            }
            split.wide = split.wide.drop_zeros();
            let mut formed = split.wide.linear.iter().rev();
            let next = formed.find_map(|(&set, coefs)| {
                if !self.reads_a_formed_atom(set) {
                    return None;
                }
                let run = run_of(coefs, self.mask);
                let replaceable = set.count_ones() == 1 && run.uniform;
                (replaceable || !run.residual.is_empty()).then_some((set, run, replaceable))
            });
            let Some((set, run, replaceable)) = next else {
                break;
            };
            if replaceable {
                split.wide.linear.remove(&set);
                let form = self.atoms[set.trailing_zeros() as usize].form.clone()?;
                split = split.plus(Split::clone(&form).times(run.tail));
            } else if let Some(coefs) = split.wide.linear.get_mut(&set) {
                for &(b, _) in &run.residual {
                    coefs[b as usize] = run.tail & (self.mask >> b);
                }
            }
            for (b, c) in run.residual {
                let bit = self.set_bit(set, b)?;
                split = split.plus_table(&bit, c << b);
            }
        }
        self.move_atom_bits(&mut split);
        Some(split)
    }

    fn atoms_at_one_position(&self, key: BitSet) -> Option<(AtomSet, u32)> {
        let mut out: Option<(AtomSet, u32)> = None;
        for index in (0..MAX_BITS).filter(|b| key >> b & 1 == 1) {
            let Bit::Atom(atom, at) = self.bits[index] else {
                return None;
            };
            let set = match out {
                None => 0,
                Some((set, known)) if known == at => set,
                Some(_) => return None,
            };
            out = Some((set | 1 << atom, at));
        }
        out
    }

    fn move_atom_bits(&self, split: &mut Split) {
        let mask = self.mask;
        let keys: Vec<BitSet> = split.low.keys().copied().collect();
        for key in keys {
            let Some((set, at)) = self.atoms_at_one_position(key) else {
                continue;
            };
            let coef = split.low[&key];
            if coef >> at == 0 {
                continue;
            }
            let coefs = split
                .wide
                .linear
                .entry(set)
                .or_insert_with(|| vec![0; mask.count_ones() as usize]);
            let moved = &mut coefs[at as usize];
            *moved = moved.wrapping_add(coef >> at) & (mask >> at);
            split.low.insert(key, coef & low_mask(at));
        }
        split.low.retain(|_, c| *c != 0);
        split.wide = std::mem::take(&mut split.wide).drop_zeros();
    }

    fn as_table(&mut self, split: &Split) -> Option<Table> {
        let first = split.wide.linear.values().next();
        if !split.wide.products.is_empty()
            || first.is_some_and(|coefs| tail_of(coefs, self.mask) != 0)
        {
            return None;
        }
        let mut out = split.low.clone();
        accumulate(
            &mut out,
            &Table::from([(0, 1)]),
            split.wide.constant,
            self.mask,
        );
        for (&set, coefs) in &split.wide.linear {
            let run = run_of(coefs, self.mask);
            if !run.uniform || run.tail != 0 {
                return None;
            }
            for (b, c) in run.residual {
                let bit = self.set_bit(set, b)?;
                accumulate(&mut out, &bit, c << b, self.mask);
            }
        }
        Some(out)
    }

    fn narrow_width(&mut self, table: &Table) -> Option<(u32, bool)> {
        let mask = self.mask;
        for ones in [false, true] {
            for bits in 0..=opened_bits(mask) {
                let extent = low_mask(bits);
                let fits = move |[v]: [u64; 1]| (if ones { !v & mask } else { v }) <= extent;
                if self.holds_everywhere([table], fits)? {
                    return Some((bits, ones));
                }
            }
        }
        None
    }

    fn joined_with_a_narrow_value(
        &mut self,
        op: BinOp,
        value: &Split,
        narrow: &Table,
    ) -> Option<Split> {
        let Some((bits, ones)) = self.narrow_width(narrow) else {
            let top = self.mask & !(self.mask >> 1);
            let flipped = self.over_rows([narrow], |[v]| v ^ top)?;
            self.narrow_width(&flipped).filter(|_| op == BinOp::Xor)?;
            let joined = self.joined_with_a_narrow_value(op, value, &flipped)?;
            return Some(joined.plus(Split::constant(top, self.mask)));
        };
        let kept = low_mask(bits);
        let low = self.low_value(value, bits)?;
        let joined = self.over_rows([&low, narrow], |[a, b]| op.apply(a, b & kept))?;
        let high = value.clone().plus_table(&low, self.mask);
        let filled = Split::constant(self.mask & !kept, self.mask);
        let high = match (op, ones) {
            (BinOp::And, false) => Split::constant(0, self.mask),
            (BinOp::Or, true) => filled,
            (BinOp::Xor, true) => high.times(self.mask).plus(filled),
            _ => high,
        };
        Some(high.plus_table(&joined, 1))
    }

    fn joined_over_one_high_part(&mut self, op: BinOp, a: &Split, b: &Split) -> Option<Split> {
        let mask = self.mask;
        for (sign, complemented) in [(1, false), (mask, true)] {
            if !a.sums_are_multiples(b, sign) {
                continue;
            }
            let gap = a.clone().plus(b.clone().times(sign.wrapping_neg() & mask));
            let gap = self.settle(gap)?;
            let Some(gap) = self.as_table(&gap) else {
                continue;
            };
            for bits in 1..=opened_bits(mask) {
                let (low_a, low_b) = (self.low_value(a, bits)?, self.low_value(b, bits)?);
                let filled = mask & !low_mask(bits);
                let same = self.holds_everywhere([&gap, &low_a, &low_b], move |[gap, x, y]| {
                    if complemented {
                        gap.wrapping_sub(x).wrapping_sub(y) & mask == filled
                    } else {
                        gap.wrapping_sub(x).wrapping_add(y) & mask == 0
                    }
                })?;
                if !same {
                    continue;
                }
                let joined = self.over_rows([&low_a, &low_b], |[x, y]| op.apply(x, y))?;
                let high = match (op, complemented) {
                    (BinOp::And, true) | (BinOp::Xor, false) => Split::constant(0, mask),
                    (BinOp::Or | BinOp::Xor, true) => Split::constant(filled, mask),
                    _ => a.clone().plus_table(&low_a, mask),
                };
                return Some(high.plus_table(&joined, 1));
            }
        }
        None
    }

    fn joined_at_the_low_bits(&mut self, op: BinOp, a: &Split, b: &Split) -> Option<Split> {
        match (self.as_table(a), self.as_table(b)) {
            (Some(x), Some(y)) => {
                let joined = self.over_rows([&x, &y], |[x, y]| op.apply(x, y))?;
                Some(Split::of_table(joined, self.mask))
            }
            (Some(narrow), None) => self.joined_with_a_narrow_value(op, b, &narrow),
            (None, Some(narrow)) => self.joined_with_a_narrow_value(op, a, &narrow),
            (None, None) => self.joined_over_one_high_part(op, a, b),
        }
    }

    fn new_atom(&mut self, atom: Atom) -> Option<usize> {
        if self.atoms.len() == MAX_ATOMS {
            return None;
        }
        self.atoms.push(atom);
        Some(self.atoms.len() - 1)
    }

    fn high_part(&mut self, form: &Rc<Split>) -> Option<Rc<Split>> {
        if self.reading.apart == 0 {
            return Some(Rc::clone(form));
        }
        let low = self.low_value(form, self.reading.apart)?;
        let high = Split::clone(form).plus_table(&low, self.mask);
        self.settle(high).map(Rc::new)
    }

    fn term_of_atom(&mut self, e: ExprId, high: &Rc<Split>) -> Option<Term> {
        let atom = match self.term_atoms.get(high) {
            Some(&known) => known,
            None => {
                let whole = self.forms.get(&e).cloned().flatten();
                let atom = self.new_atom(Atom {
                    value: Value::Computed(e),
                    form: Some(Rc::clone(high)),
                    whole,
                })?;
                self.term_atoms.insert(Rc::clone(high), atom);
                atom
            }
        };
        Some(Term {
            holds_at_the_low_bits: self.reading.apart == 0,
            ..Term::of_atom(Reference {
                atom,
                complemented: false,
            })
        })
    }

    fn term(&mut self, arena: &Arena, e: ExprId, whole: bool) -> Option<Term> {
        self.spend(1)?;
        let form = self.form(arena, e)?;
        if let Some(c) = form.as_constant() {
            return Some(Term::of_constant(c));
        }
        if let Some(reference) = form.as_reference() {
            return Some(Term::of_atom(reference));
        }
        if let Some(term) = self.term_of_bitwise_values(&form).filter(|_| !whole) {
            return Some(term);
        }
        let high = self.high_part(&form)?;
        if let Some(c) = high.as_constant() {
            return Some(Term {
                holds_at_the_low_bits: false,
                ..Term::of_constant(c)
            });
        }
        let filled = Split::constant(self.mask & !low_mask(self.reading.apart), self.mask);
        let flipped = self.settle(Split::clone(&high).times(self.mask).plus(filled))?;
        if whole {
            return match self.term_atoms.get(&flipped) {
                Some(_) => self
                    .term_of_atom(e, &Rc::new(flipped))
                    .map(Term::complement),
                None => self.term_of_atom(e, &high),
            };
        }
        if let Some(known) = self.terms.get(&high) {
            return Some(known.clone());
        }
        if let Some(term) = self.term_over_expanded_atoms(&high) {
            self.terms.insert(high, term.clone());
            return Some(term);
        }
        if let Some(known) = self.terms.get(&flipped) {
            return Some(known.clone().complement());
        }
        let opened = match arena.node(e) {
            _ if self.joined.contains(&e) => None,
            Node::Not(a) => self.term(arena, a, false).map(Term::complement),
            Node::Bin(op, a, b) if op.is_bitwise() => {
                let (a, b) = (self.term(arena, a, false)?, self.term(arena, b, false)?);
                a.joined(op, &b)
            }
            _ => None,
        };
        let term = match opened {
            Some(term) => term,
            None => self.term_of_atom(e, &high)?,
        };
        let kept = Term {
            holds_at_the_low_bits: self.reading.apart == 0,
            ..term.clone()
        };
        self.terms.insert(high, kept);
        Some(term)
    }

    fn term_over_expanded_atoms(&mut self, form: &Split) -> Option<Term> {
        let joined = form.wide.linear.keys().filter(|set| set.count_ones() > 1);
        let expanded: Vec<(usize, Rc<Split>)> = members(joined.fold(0, |all, set| all | set))
            .filter_map(|atom| Some((atom, self.atoms[atom].form.clone()?)))
            .collect();
        if expanded.is_empty() || expanded.len() > MAX_EXPANDED {
            return None;
        }
        for choice in 1..1usize << expanded.len() {
            for sign in [1, self.mask] {
                self.spend(1)?;
                let by = sign.wrapping_neg() & self.mask;
                let chosen = || {
                    let all = expanded.iter().enumerate();
                    all.filter(|(i, _)| choice >> i & 1 == 1)
                        .map(|(_, atom)| atom)
                };
                let constant = chosen().fold(form.wide.constant, |sum, (_, whole)| {
                    sum.wrapping_add(whole.wide.constant.wrapping_mul(by))
                }) & self.mask;
                let keeps_its_table =
                    !form.low.is_empty() && chosen().all(|(_, whole)| whole.low.is_empty());
                let keeps_its_products = !form.wide.products.is_empty()
                    && chosen().all(|(_, whole)| whole.wide.products.is_empty());
                if constant != 0 && constant != self.mask || keeps_its_table || keeps_its_products {
                    continue;
                }
                let mut folded = form.clone();
                for (atom, whole) in chosen() {
                    let removed = Split::clone(whole).times(by);
                    folded = folded.plus(removed);
                    folded.wide.add_term(vec![1 << atom], sign, self.mask);
                }
                if let Some(term) = self.term_of_bitwise_values(&folded) {
                    return Some(term);
                }
            }
        }
        None
    }

    fn poly_of(&self, term: &Term) -> Poly {
        Poly {
            mask: self.mask,
            ..Algebra::poly_of_columns(&term.columns, &term.inputs, self.mask)
        }
    }

    fn bitwise(&mut self, arena: &Arena, e: ExprId) -> Option<Split> {
        let Node::Bin(op, a, b) = arena.node(e) else {
            return None;
        };
        let (form_a, form_b) = (self.form(arena, a)?, self.form(arena, b)?);
        if self.reading.splits_sums {
            if let Some(joined) = self.joined_at_the_low_bits(op, &form_a, &form_b) {
                self.joined.insert(e);
                return Some(joined);
            }
        }
        let (left, right) = (self.term(arena, a, false)?, self.term(arena, b, false)?);
        let mut term = match left.joined(op, &right) {
            Some(term) => term,
            None => {
                let (left, right) = (self.term(arena, a, true)?, self.term(arena, b, true)?);
                left.joined(op, &right)?
            }
        };
        let low = if term.holds_at_the_low_bits {
            Table::new()
        } else {
            term.columns[..self.reading.apart as usize].fill(0);
            let low_a = self.low_value(&form_a, self.reading.apart)?;
            let low_b = self.low_value(&form_b, self.reading.apart)?;
            self.over_rows([&low_a, &low_b], |[x, y]| op.apply(x, y))?
        };
        let high = Split {
            wide: self.poly_of(&term),
            low: Table::new(),
        };
        Some(high.plus_table(&low, 1))
    }

    fn masked_atom(&mut self, set: AtomSet, kept: u64) -> Option<usize> {
        if let Some(&known) = self.masked.get(&(set, kept)) {
            return Some(known);
        }
        let mut form = Split::constant(0, self.mask);
        let coefs = (0..self.mask.count_ones()).map(|b| kept >> b & 1).collect();
        form.wide.linear.insert(set, coefs);
        let form = Rc::new(self.settle(form)?);
        let atom = self.new_atom(Atom {
            value: Value::Masked(set, kept),
            form: Some(Rc::clone(&form)),
            whole: Some(form),
        })?;
        self.masked.insert((set, kept), atom);
        Some(atom)
    }

    fn without_masks(&mut self, poly: &Poly) -> Option<Poly> {
        let mask = self.mask;
        let mut out = Poly {
            linear: BTreeMap::new(),
            ..poly.clone()
        };
        for (&set, coefs) in &poly.linear {
            if let Some(coef) = uniform_coefficient(coefs, mask) {
                out.add_term(vec![set], coef, mask);
                continue;
            }
            let mut classes: Vec<(u64, u64)> = Vec::new();
            let mut below = 0;
            for (b, &c) in coefs.iter().enumerate() {
                let known = mask >> b;
                let agrees = |&class: &usize| classes[class].0 & known == c;
                let found = Some(below)
                    .filter(|class| b > 0 && agrees(class))
                    .or_else(|| (0..classes.len()).find(agrees));
                below = match found {
                    Some(class) => class,
                    None if classes.len() > MAX_MASKS => return None,
                    None => {
                        classes.push((sign_extended(c, known, mask), 0));
                        classes.len() - 1
                    }
                };
                classes[below].1 |= 1 << b;
            }
            let (usual, _) = classes[below];
            let form = self.atoms[set.trailing_zeros() as usize].form.clone();
            match form.filter(|form| set.count_ones() == 1 && form.low.is_empty()) {
                Some(form) => out = out.plus(form.wide.clone().times_constant(usual, mask), mask),
                None => out.add_term(vec![set], usual, mask),
            }
            for (value, kept) in classes.into_iter().filter(|(value, _)| *value != usual) {
                let atom = self.masked_atom(set, kept)?;
                out.add_term(vec![1 << atom], value.wrapping_sub(usual), mask);
            }
        }
        Some(out.drop_zeros())
    }

    fn factor(&mut self, arena: &Arena, e: ExprId) -> Option<Poly> {
        let form = self.form(arena, e)?;
        let known = match form.as_reference() {
            Some(known) => known,
            None => {
                let complement = Rc::new(self.settle(Split::clone(&form).complement())?);
                match (self.factors.get(&form), self.factors.get(&complement)) {
                    (Some(&atom), _) => Reference {
                        atom,
                        complemented: false,
                    },
                    (None, Some(&atom)) => Reference {
                        atom,
                        complemented: true,
                    },
                    (None, None) => {
                        let atom = self.new_atom(Atom {
                            value: Value::Computed(e),
                            form: Some(Rc::clone(&form)),
                            whole: Some(Rc::clone(&form)),
                        })?;
                        self.factors.insert(form, atom);
                        Reference {
                            atom,
                            complemented: false,
                        }
                    }
                }
            }
        };
        Some(Split::of_atom(known, self.mask).wide)
    }

    fn unmasked_product(&mut self, a: &Split, b: &Split) -> Option<Poly> {
        let (a, b) = (self.without_masks(&a.wide)?, self.without_masks(&b.wide)?);
        let mut out = a.times(b, self.mask)?;
        for (key, c) in std::mem::take(&mut out.products) {
            let (key, by) = self.without_squares_of_one_bit(key);
            out.add_term(key, c.wrapping_mul(by), self.mask);
        }
        Some(out.drop_zeros())
    }

    fn without_squares_of_one_bit(&self, mut key: Vec<AtomSet>) -> (Vec<AtomSet>, u64) {
        let mut by = 1u64;
        let mut at = 1;
        while at < key.len() {
            let set = key[at];
            let value =
                (set.count_ones() == 1).then(|| self.atoms[set.trailing_zeros() as usize].value);
            match value {
                Some(Value::Masked(_, bit)) if key[at - 1] == set && bit.is_power_of_two() => {
                    key.remove(at);
                    by = by.wrapping_mul(bit);
                }
                _ => at += 1,
            }
        }
        (key, by)
    }

    fn product(&mut self, arena: &Arena, a: ExprId, b: ExprId) -> Option<Split> {
        let (form_a, form_b) = (self.form(arena, a)?, self.form(arena, b)?);
        if let Some(c) = form_a.as_constant() {
            return Some(Split::clone(&form_b).times(c));
        }
        if let Some(c) = form_b.as_constant() {
            return Some(Split::clone(&form_a).times(c));
        }
        let without_tables = form_a.low.is_empty() && form_b.low.is_empty();
        if let (Some(x), Some(y)) = (self.as_table(&form_a), self.as_table(&form_b)) {
            let read = x.keys().chain(y.keys()).fold(0, |all, key| all | key);
            if !without_tables || read.count_ones() <= MAX_MULTIPLIED_BITS {
                let product = self.over_rows([&x, &y], |[x, y]| x.wrapping_mul(y))?;
                return Some(Split::of_table(product, self.mask));
            }
        }
        let expanded = without_tables
            .then(|| self.unmasked_product(&form_a, &form_b))
            .flatten();
        let wide = match expanded {
            Some(wide) => wide,
            None => {
                let left = self.factor(arena, a)?;
                left.times(self.factor(arena, b)?, self.mask)?
            }
        };
        Some(Split {
            wide,
            low: Table::new(),
        })
    }

    fn whole_bit(&mut self, set: AtomSet, at: u32) -> Option<Table> {
        members(set).try_fold(Table::from([(0, 1)]), |all, atom| {
            let bit = match self.atoms[atom].whole.clone() {
                None => self.atom_bit(atom, at)?,
                Some(whole) => {
                    let low = self.low_value(&whole, at + 1)?;
                    self.over_rows([&low], |[v]| v >> at & 1)?
                }
            };
            self.over_rows([&all, &bit], |[a, b]| a & b)
        })
    }

    fn over_whole_atoms(&mut self, split: &Split) -> Option<Split> {
        let mut out = split.clone();
        for (&set, coefs) in &split.wide.linear {
            if !self.reads_a_formed_atom(set) {
                continue;
            }
            for b in 0..self.reading.apart {
                let coef = coefs[b as usize] << b;
                let (cleared, whole) = (self.set_bit(set, b)?, self.whole_bit(set, b)?);
                out = out
                    .plus_table(&cleared, coef)
                    .plus_table(&whole, coef.wrapping_neg());
            }
        }
        self.move_atom_bits(&mut out);
        Some(out)
    }

    fn beside_a_known_low_part(&mut self, split: &Split) -> Option<Beside> {
        if split.low.is_empty() {
            return None;
        }
        let mask = self.mask;
        let mut negated = Table::new();
        accumulate(&mut negated, &split.low, mask, mask);
        [(split.low.clone(), 1), (negated, mask)]
            .into_iter()
            .find_map(|(low, coef)| {
                let (_, e) = *self.low_parts.get(&low)?;
                let form = self.forms.get(&e).cloned().flatten()?;
                let rest = Split::clone(&form).times(coef.wrapping_neg() & mask);
                let rest = self.settle(split.clone().plus(rest))?;
                Some((rest, vec![(e, coef)]))
            })
    }

    fn around_whole_atoms(&mut self, split: &Split) -> Vec<Beside> {
        let mask = self.mask;
        let mut choices: BTreeMap<usize, BTreeSet<u64>> = BTreeMap::new();
        for (&set, coefs) in &split.wide.linear {
            let coef = tail_of(coefs, mask).wrapping_neg() & mask;
            for atom in members(set).filter(|_| set.count_ones() > 1) {
                let is_computed = matches!(self.atoms[atom].value, Value::Computed(_));
                if self.atoms[atom].whole.is_some() && is_computed {
                    let half = sign_extended(coef >> 1, mask >> 1, mask);
                    choices.entry(atom).or_default().extend([coef, half]);
                }
            }
        }
        let mut out: Vec<Beside> = vec![(split.clone(), Vec::new())];
        for (atom, coefs) in choices.into_iter().take(MAX_REFOLDED) {
            let (Value::Computed(value), Some(whole)) =
                (self.atoms[atom].value, self.atoms[atom].whole.clone())
            else {
                continue;
            };
            let known = out.len();
            for coef in coefs.into_iter().filter(|&c| c != 0) {
                for i in 0..known {
                    let (rest, added) = &out[i];
                    let removed = Split::clone(&whole).times(coef.wrapping_neg() & mask);
                    let rest = rest.clone().plus(removed);
                    let mut added = added.clone();
                    added.push((value, coef));
                    out.push((rest, added));
                }
            }
        }
        out.split_off(1)
    }

    fn opaque(&mut self, e: ExprId) -> Option<Split> {
        let atom = self.new_atom(Atom {
            value: Value::Computed(e),
            form: None,
            whole: None,
        })?;
        let reference = Reference {
            atom,
            complemented: false,
        };
        Some(Split::of_atom(reference, self.mask))
    }

    fn shifted_down(&mut self, arena: &Arena, e: ExprId, a: ExprId, by: u32) -> Option<Split> {
        let key = (self.form(arena, a)?, by);
        if let Some(&atom) = self.shifted.get(&key) {
            let reference = Reference {
                atom,
                complemented: false,
            };
            return Some(Split::of_atom(reference, self.mask));
        }
        let out = self.opaque(e)?;
        self.shifted.insert(key, self.atoms.len() - 1);
        Some(out)
    }

    pub(super) fn form(&mut self, arena: &Arena, e: ExprId) -> Option<Rc<Split>> {
        if let Some(known) = self.forms.get(&e) {
            return known.clone();
        }
        let form = self.form_of_node(arena, e).map(Rc::new);
        self.forms.insert(e, form.clone());
        if let Some(low) = form.as_ref().map(|form| &form.low) {
            let candidate = (arena.size(e), e);
            if !low.is_empty() && self.low_parts.get(low).is_none_or(|&kept| candidate < kept) {
                self.low_parts.insert(low.clone(), candidate);
            }
        }
        form
    }

    fn form_of_node(&mut self, arena: &Arena, e: ExprId) -> Option<Split> {
        self.spend(1)?;
        let split = match arena.node(e) {
            Node::Const(c) => Split::constant(c, self.mask),
            Node::Leaf(_) | Node::Amount(_) | Node::ShiftBy(..) => self.opaque(e)?,
            Node::Shr(a, by) => self.shifted_down(arena, e, a, by)?,
            Node::Shl(a, by) => Split::clone(&*self.form(arena, a)?).times(1 << by),
            Node::Not(a) => Split::clone(&*self.form(arena, a)?).complement(),
            Node::Bin(BinOp::Add, a, b) => {
                let left = Split::clone(&*self.form(arena, a)?);
                left.plus(Split::clone(&*self.form(arena, b)?))
            }
            Node::Bin(BinOp::Mul, a, b) => self.product(arena, a, b)?,
            Node::Bin(..) => self.bitwise(arena, e)?,
        };
        self.settle(split)
    }
}

impl Term {
    fn of_constant(c: u64) -> Self {
        Self {
            inputs: Vec::new(),
            columns: std::array::from_fn(|b| if c >> b & 1 == 1 { u16::MAX } else { 0 }),
            holds_at_the_low_bits: true,
        }
    }

    fn of_atom(reference: Reference) -> Self {
        let column = INPUT_COLUMNS[0];
        let column = if reference.complemented {
            !column
        } else {
            column
        };
        Self {
            inputs: vec![reference.atom],
            columns: [column; 64],
            holds_at_the_low_bits: true,
        }
    }

    fn complement(self) -> Self {
        Self {
            columns: self.columns.map(|c| !c),
            ..self
        }
    }

    fn columns_over(&self, inputs: &[usize]) -> Columns {
        if inputs.starts_with(&self.inputs) {
            return self.columns;
        }
        let sources = std::array::from_fn::<usize, { 1 << MAX_TERM_INPUTS }, _>(|row| {
            self.inputs
                .iter()
                .enumerate()
                .filter(|(_, atom)| {
                    inputs
                        .iter()
                        .position(|known| known == *atom)
                        .is_some_and(|at| row >> at & 1 == 1)
                })
                .fold(0, |source, (i, _)| source | 1 << i)
        });
        let over = |column: u16| {
            sources
                .iter()
                .enumerate()
                .fold(0, |out, (row, source)| out | (column >> source & 1) << row)
        };
        let mut last = (self.columns[0], over(self.columns[0]));
        self.columns.map(|column| {
            if column != last.0 {
                last = (column, over(column));
            }
            last.1
        })
    }

    fn joined(&self, op: BinOp, other: &Self) -> Option<Self> {
        let mut inputs = self.inputs.clone();
        inputs.extend(other.inputs.iter().filter(|i| !self.inputs.contains(i)));
        if inputs.len() > MAX_TERM_INPUTS {
            return None;
        }
        let (left, right) = (self.columns_over(&inputs), other.columns_over(&inputs));
        Some(Self {
            inputs,
            columns: std::array::from_fn(|i| match op {
                BinOp::And => left[i] & right[i],
                BinOp::Or => left[i] | right[i],
                _ => left[i] ^ right[i],
            }),
            holds_at_the_low_bits: self.holds_at_the_low_bits && other.holds_at_the_low_bits,
        })
    }
}

impl Algebra {
    pub(super) fn multiplies_unknowns(&self, root: ExprId) -> bool {
        let is_unknown = |e| self.arena.as_constant(e).is_none();
        self.postorder(root).into_iter().any(|e| {
            matches!(self.arena.node(e), Node::Bin(BinOp::Mul, a, b) if is_unknown(a) && is_unknown(b))
        })
    }

    pub(super) fn may_hold_a_kept_predicate(&self, root: ExprId) -> bool {
        self.keeps_opaque_predicates && self.multiplies_unknowns(root)
    }

    pub(super) fn must_stay_a_predicate(&self, value: ExprId, outcome: ExprId) -> bool {
        self.arena.as_constant(outcome).is_some() && self.may_hold_a_kept_predicate(value)
    }

    fn holds_a_kept_predicate(&self, readings: &mut [Attempts], root: ExprId) -> bool {
        self.keeps_opaque_predicates
            && self.postorder(root).into_iter().any(|e| {
                self.multiplies_unknowns(e)
                    && readings.iter_mut().any(|attempts| {
                        let form = attempts.form(&self.arena, e);
                        form.is_some_and(|form| form.as_constant().is_some())
                    })
            })
    }

    pub(super) fn mixes_bitwise_and_arithmetic(&self, root: ExprId) -> bool {
        let (mut bitwise, mut arithmetic) = (false, false);
        for e in self.postorder(root) {
            if let Node::Bin(op, ..) = self.arena.node(e) {
                bitwise |= op.is_bitwise();
                arithmetic |= !op.is_bitwise();
            }
        }
        bitwise && arithmetic
    }

    fn bitwise_operations_on_sums(&self, root: ExprId) -> Vec<ExprId> {
        let mut arithmetic = BTreeSet::new();
        let mut out = Vec::new();
        for e in self.postorder(root) {
            let node = self.arena.node(e);
            let reads_a_sum = self.arena.children(e).any(|a| arithmetic.contains(&a));
            if reads_a_sum || matches!(node, Node::Bin(BinOp::Add | BinOp::Mul, ..)) {
                arithmetic.insert(e);
            }
            if reads_a_sum && matches!(node, Node::Bin(op, ..) if op.is_bitwise()) {
                out.push(e);
            }
        }
        out
    }

    pub(super) fn splits_a_sum_at_low_bits(&self, root: ExprId) -> bool {
        let read = low_mask(opened_bits(self.arena.mask()) + 1);
        self.bitwise_operations_on_sums(root).into_iter().any(|e| {
            let mut constants = self
                .arena
                .children(e)
                .filter_map(|child| self.arena.as_constant(child));
            constants.any(|c| ![0, read].contains(&(c & read)))
        })
    }

    fn solve_monomials(&mut self, sum: &[Monomial], atoms: &[ExprId]) -> Option<ExprId> {
        let mask = self.arena.mask();
        let mut poly = Poly {
            mask,
            ..Poly::default()
        };
        for (factors, c) in sum {
            poly.add_term(factors.clone(), *c, mask);
        }
        self.solve(&poly, atoms)
    }

    fn values_of_atoms(&mut self, space: &Space) -> Vec<ExprId> {
        let mut values: Vec<ExprId> = Vec::with_capacity(space.atoms.len());
        for atom in &space.atoms {
            let value = match atom.value {
                Value::Computed(e) => e,
                Value::Masked(set, kept) => {
                    let kept = self.arena.constant(kept);
                    members(set).fold(kept, |all, i| self.arena.bin(BinOp::And, values[i], all))
                }
            };
            values.push(value);
        }
        values
    }

    fn spell_split(&mut self, space: &mut Space, split: &Split) -> Option<ExprId> {
        let with_a_known_low_part = space.beside_a_known_low_part(split);
        let refolded = space.around_whole_atoms(split);
        let spellings: Vec<ExprId> = std::iter::once((split.clone(), Vec::new()))
            .chain(with_a_known_low_part)
            .chain(refolded)
            .filter_map(|(rest, added)| self.spell_beside(space, &rest, &added))
            .collect();
        spellings.into_iter().min_by_key(|&e| self.arena.size(e))
    }

    fn spell_beside(
        &mut self,
        space: &mut Space,
        split: &Split,
        added: &[(ExprId, u64)],
    ) -> Option<ExprId> {
        let mask = self.arena.mask();
        let split = space.over_whole_atoms(split)?;
        let mut atoms = self.values_of_atoms(space);
        let mut poly = split.wide.clone();
        for &(value, coef) in added {
            let atom = match atoms.iter().position(|&known| known == value) {
                Some(atom) => atom,
                None if atoms.len() == MAX_ATOMS => return None,
                None => {
                    atoms.push(value);
                    atoms.len() - 1
                }
            };
            poly.add_term(vec![1 << atom], coef, mask);
        }
        for (&key, &coef) in &split.low {
            if key.count_ones() != 1 {
                return None;
            }
            let (sum, at) = match &space.bits[key.trailing_zeros() as usize] {
                Bit::Atom(..) => return None,
                Bit::Parity(odd) => (odd.iter().map(|&set| (vec![set], 1)).collect(), 0),
                Bit::Sum(sum, at) => (sum.clone(), *at),
            };
            if coef & low_mask(at) != 0 || atoms.len() == MAX_ATOMS {
                return None;
            }
            let value = self.solve_monomials(&sum, &atoms)?;
            let mut coefs = vec![0; mask.count_ones() as usize];
            coefs[at as usize] = coef >> at;
            poly.linear.insert(1 << atoms.len(), coefs);
            atoms.push(value);
        }
        self.solve_factored(&poly.drop_zeros(), &atoms)
    }

    fn respelled_from_low_bits(&mut self, space: &mut Space, e: ExprId) -> Option<ExprId> {
        let form = space.form(&self.arena, e)?;
        let spelled = self.spell_split(space, &form)?;
        let cost = |e| (self.arena.size(e), self.operations_of(e));
        (cost(spelled) < cost(e) && space.form(&self.arena, spelled)? == form).then_some(spelled)
    }

    fn respell_low_bits(
        &mut self,
        readings: &mut [Attempts],
        e: ExprId,
        done: &mut BTreeMap<ExprId, ExprId>,
    ) -> ExprId {
        if self.arena.depth(e) < 2 {
            return e;
        }
        if let Some(&known) = done.get(&e) {
            return known;
        }
        let mut best = e;
        for attempts in &mut *readings {
            if attempts.form_or_start_over(&self.arena, e).is_none() {
                continue;
            }
            let spelled = attempts.change(|space| self.respelled_from_low_bits(space, e));
            if let Some(spelled) = spelled {
                if self.arena.size(spelled) < self.arena.size(best) {
                    best = spelled;
                }
            }
        }
        let out = self.map_children(best, |algebra, child| {
            if algebra.survivors.contains(&child) {
                child
            } else {
                algebra.respell_low_bits(readings, child, done)
            }
        });
        done.insert(e, out);
        out
    }

    pub(super) fn join_low_bits(&mut self, root: ExprId, solved: ExprId) -> ExprId {
        if self.method != Method::Full {
            return solved;
        }
        if let Some(joined) = self.joins.get(&(root, solved)) {
            if joined.has_shift == self.arena.has_shift() {
                self.effort += joined.steps;
                return joined.best;
            }
        }
        let effort_before = self.effort;
        let best = self.join_low_bits_anew(root, solved);
        let joined = Joined {
            best,
            steps: self.effort - effort_before,
            has_shift: self.arena.has_shift(),
        };
        self.joins.insert((root, solved), joined);
        best
    }

    fn join_low_bits_anew(&mut self, root: ExprId, solved: ExprId) -> ExprId {
        let mut best = solved;
        let mut readings = READINGS.map(|reading| Attempts::new(self.arena.mask(), reading));
        for from in [solved, root] {
            if self.operations_of(best) < 2 || !self.mixes_bitwise_and_arithmetic(from) {
                continue;
            }
            let spelled = self.respell_low_bits(&mut readings, from, &mut BTreeMap::new());
            let (kept, left) = (self.operations_of(best), self.operations_of(spelled));
            if left + kept / LEAST_SHARE_SAVED <= kept
                && !self.must_stay_a_predicate(from, spelled)
                && !self.holds_a_kept_predicate(&mut readings, from)
            {
                best = self.shorter_of(best, spelled);
            }
        }
        self.effort += readings.iter().map(Attempts::steps_spent).sum::<u64>();
        if self.arena.has_shift() {
            return best;
        }
        let folded = self.fold_repeated_operands(best);
        self.shorter_of(best, folded)
    }
}
