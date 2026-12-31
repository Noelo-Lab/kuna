use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode::{self, *};
use smallvec::SmallVec;

use super::kuna_deobf::Deobfuscator;
use super::kuna_residuerules::{constant_value, def_of, insert, set_op, size, unmovable};
use crate::action::{ActionGroupList, Rule};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::kuna_callerptr::frame_address;
use crate::kuna_fasthash::FxHashMap;
use crate::kuna_framealign::frame_distances_are_exact;
use crate::kuna_opaquepredicate::OpaquePredicateMode;
use crate::op::PcodeOp;

mod bits;
mod cache;
mod cases;
pub(crate) mod classes;
mod complement;
mod expr;
mod extend;
mod factored;
mod formula;
mod formulas;
mod greybox;
mod kept;
mod lowbits;
mod masked;
mod mode;
mod normal;
mod nullpoly;
mod relations;
mod repeated;
mod respell;
mod settled;
mod shared;
mod shiftby;
mod solve;
mod spell;
mod stage;
mod unchanged;
mod window;

pub(crate) use kept::{unless_it_prints_longer, Before};
pub use mode::MbaMode;
pub(crate) use stage::{switch_awaits_labels, Round};

use bits::BitMaps;
use cache::{Cache, Plans};
use classes::{Class, Classes};
use complement::spell_a_full_flip_as_a_complement;
use expr::{Arena, BinOp, ExprId, Node};
use extend::Extensions;
use lowbits::Joined;
use normal::Relation;
use settled::Settled;
use shiftby::{Amounts, Toward};
use spell::Spelling;
use stage::{Method, Rewrite, Stage};
use unchanged::Unchanged;

pub const NAME: &str = "mba";

const FUEL: u32 = 200_000;
const MAX_WIDTH: i32 = 8;
const MAX_LANES: usize = 64;
const MAX_OPS: usize = 512;
const MAX_DEPTH: u32 = 64;
const LEVELS_PER_RIGHT_SHIFT: u32 = MAX_DEPTH / 8;

pub struct Mba;

impl Deobfuscator for Mba {
    fn name(&self) -> &'static str {
        NAME
    }
}

struct Algebra {
    arena: Arena,
    proofs: BTreeMap<(ExprId, ExprId, Relation), bool>,
    survivors: BTreeSet<ExprId>,
    fuel: u32,
    plans: Plans,
    bit_maps: BitMaps,
    respellings: BTreeMap<ExprId, ExprId>,
    joins: BTreeMap<(ExprId, ExprId), Joined>,
    pushes_shifts: bool,
    method: Method,
    keeps_opaque_predicates: bool,
    splits_masked_values: bool,
    effort: u64,
    spelling: Spelling,
}

impl Algebra {
    fn new(mask: u64) -> Self {
        Self {
            arena: Arena::new(mask),
            proofs: BTreeMap::new(),
            survivors: BTreeSet::new(),
            fuel: FUEL,
            plans: Plans::default(),
            bit_maps: BitMaps::default(),
            respellings: BTreeMap::new(),
            joins: BTreeMap::new(),
            pushes_shifts: false,
            method: Method::Full,
            keeps_opaque_predicates: false,
            splits_masked_values: false,
            effort: 0,
            spelling: Spelling::default(),
        }
    }
}

enum Step {
    Bin(BinOp, VarnodeId, VarnodeId),
    Sub(VarnodeId, VarnodeId),
    Not(VarnodeId),
    Neg(VarnodeId),
    ShiftedLeft(VarnodeId, u64),
    ShiftedRight(VarnodeId, u32),
    ShiftedBy(Toward, VarnodeId, VarnodeId),
    Low(VarnodeId),
    Copy(VarnodeId),
    Element(VarnodeId, VarnodeId, u64),
    Zero,
}

#[derive(Default)]
struct Uses {
    count: u32,
    masked: bool,
    plain: bool,
    complemented: bool,
}

fn computation_of(data: &Funcdata, vn: VarnodeId) -> Option<(OpCode, SmallVec<[VarnodeId; 3]>)> {
    let op = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
    if op.is_marker() {
        return None;
    }
    let inputs = (0..op.num_input()).map(|i| op.get_in(i));
    Some((op.code(), inputs.collect::<Option<_>>()?))
}

impl Step {
    fn of(data: &Funcdata, vn: VarnodeId) -> Option<Step> {
        let (code, inputs) = computation_of(data, vn)?;
        Some(match (code, &inputs[..]) {
            (CPUI_INT_ADD, &[a, b]) => Step::Bin(BinOp::Add, a, b),
            (CPUI_INT_MULT, &[a, b]) => Step::Bin(BinOp::Mul, a, b),
            (CPUI_INT_AND, &[a, b]) => Step::masked(data, a, b)?,
            (CPUI_INT_OR, &[a, b]) => Step::Bin(BinOp::Or, a, b),
            (CPUI_INT_XOR, &[a, b]) => Step::Bin(BinOp::Xor, a, b),
            (CPUI_INT_SUB, &[a, b]) => Step::Sub(a, b),
            (CPUI_INT_NEGATE, &[a]) => Step::Not(a),
            (CPUI_INT_2COMP, &[a]) => Step::Neg(a),
            (CPUI_INT_LEFT, &[a, by]) if constant_value(data, by).is_none() => {
                Step::ShiftedBy(Toward::Left, a, by)
            }
            (CPUI_INT_RIGHT, &[a, by]) if constant_value(data, by).is_none() => {
                Step::ShiftedBy(Toward::Right, a, by)
            }
            (CPUI_INT_LEFT, &[a, by]) => Step::ShiftedLeft(a, shift_count(data, vn, by)?),
            (CPUI_INT_RIGHT, &[a, by]) => {
                Step::ShiftedRight(a, shift_count(data, vn, by)?.try_into().ok()?)
            }
            (CPUI_SUBPIECE, &[a, skipped])
                if constant_value(data, skipped) == Some(0) && size(data, a) <= MAX_WIDTH =>
            {
                Step::Low(a)
            }
            _ => return None,
        })
    }

    fn masked(data: &Funcdata, value: VarnodeId, mask: VarnodeId) -> Option<Step> {
        let may_be_set = data.vbank().get(value)?.get_nz_mask();
        let kept = data.vbank().get(mask)?.get_nz_mask();
        Some(if may_be_set & kept == 0 {
            Step::Zero
        } else if constant_value(data, mask).is_some_and(|mask| may_be_set & !mask == 0) {
            Step::Copy(value)
        } else {
            Step::Bin(BinOp::And, value, mask)
        })
    }

    fn of_stack_address(data: &Funcdata, vn: VarnodeId) -> Option<Step> {
        let (code, inputs) = computation_of(data, vn)?;
        let step = match (code, &inputs[..]) {
            (CPUI_COPY | CPUI_CAST, &[a]) => Step::Copy(a),
            (CPUI_PTRSUB, &[a, offset]) => Step::Bin(BinOp::Add, a, offset),
            (CPUI_PTRADD, &[a, index, size]) => {
                Step::Element(a, index, constant_value(data, size)?)
            }
            _ => return None,
        };
        frame_address(data, vn).then_some(step)
    }

    fn operands(&self) -> impl Iterator<Item = VarnodeId> {
        let (a, b) = match *self {
            Step::Bin(_, a, b) | Step::Sub(a, b) | Step::Element(a, b, _) => (Some(a), Some(b)),
            Step::Not(a)
            | Step::Neg(a)
            | Step::ShiftedLeft(a, _)
            | Step::ShiftedRight(a, _)
            | Step::ShiftedBy(_, a, _)
            | Step::Low(a)
            | Step::Copy(a) => (Some(a), None),
            Step::Zero => (None, None),
        };
        a.into_iter().chain(b)
    }

    fn is_bitwise(&self) -> bool {
        matches!(self, Step::Bin(op, ..) if op.is_bitwise())
    }

    fn is_arithmetic(&self) -> bool {
        !self.is_bitwise()
            && !matches!(
                self,
                Step::Not(_)
                    | Step::ShiftedRight(..)
                    | Step::ShiftedBy(..)
                    | Step::Low(_)
                    | Step::Copy(_)
                    | Step::Zero
            )
    }

    fn needs_the_root_width(&self) -> bool {
        matches!(self, Step::ShiftedRight(..) | Step::ShiftedBy(..))
    }

    fn levels(&self) -> u32 {
        match self {
            Step::ShiftedRight(..) | Step::ShiftedBy(..) => LEVELS_PER_RIGHT_SHIFT,
            _ => 1,
        }
    }
}

fn is_right_shift(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank()
        .get(vn)
        .and_then(|v| v.get_def())
        .and_then(|op| data.obank().get(op))
        .is_some_and(|op| op.code() == CPUI_INT_RIGHT)
}

fn shift_count(data: &Funcdata, shifted: VarnodeId, by: VarnodeId) -> Option<u64> {
    constant_value(data, by).filter(|&by| by < size(data, shifted) as u64 * 8)
}

struct Tree {
    algebra: Algebra,
    width: i32,
    exprs: FxHashMap<VarnodeId, ExprId>,
    values: BTreeMap<ExprId, VarnodeId>,
    wide_leaves: BTreeMap<ExprId, VarnodeId>,
    extensions: Extensions,
    amounts: Amounts,
    classes: Classes,
    leaves: FxHashMap<Class, VarnodeId>,
    right_shifts: FxHashMap<Class, ExprId>,
    expanded: Vec<VarnodeId>,
    uses: FxHashMap<ExprId, Uses>,
    stack_addresses: BTreeSet<ExprId>,
    arithmetic: bool,
    combines_unknowns: bool,
    truncated: bool,
}

impl Tree {
    fn new(width: i32, method: Method) -> Self {
        Self {
            algebra: Algebra {
                method,
                ..Algebra::new(calc_mask(width))
            },
            width,
            exprs: FxHashMap::default(),
            values: BTreeMap::new(),
            wide_leaves: BTreeMap::new(),
            extensions: Extensions::default(),
            amounts: Amounts::default(),
            classes: Classes::default(),
            leaves: FxHashMap::default(),
            right_shifts: FxHashMap::default(),
            expanded: Vec::new(),
            uses: FxHashMap::default(),
            stack_addresses: BTreeSet::new(),
            arithmetic: false,
            combines_unknowns: false,
            truncated: false,
        }
    }

    fn of_value(data: &Funcdata, vn: VarnodeId, method: Method) -> Self {
        let mut tree = Self::new(size(data, vn), method);
        tree.algebra.keeps_opaque_predicates = method == Method::Unreduced
            || data.get_arch().opaque_predicate == OpaquePredicateMode::Off;
        tree
    }

    fn import(&mut self, data: &Funcdata, vn: VarnodeId, depth: u32) -> Option<ExprId> {
        let vn = behind_a_merged_copy(data, vn);
        if let Some(c) = constant_value(data, vn) {
            return Some(self.algebra.arena.constant(c));
        }
        if let Some(&e) = self.exprs.get(&vn) {
            return Some(e);
        }
        let step = (depth < MAX_DEPTH
            && self.expanded.len() < MAX_OPS
            && !(depth > 0 && is_vector_lane(data, vn)))
        .then(|| Step::of(data, vn).or_else(|| Step::of_stack_address(data, vn)))
        .flatten()
        .filter(|step| {
            !step.needs_the_root_width()
                || self.algebra.method == Method::Full && size(data, vn) == self.width
        });
        let e = match step {
            Some(step) => match self.twin_of_a_shift(data, vn, &step) {
                Some(twin) => twin,
                None => self.import_step(data, vn, step, depth)?,
            },
            None => match self.import_extension(data, vn, depth) {
                Some(extended) => extended,
                None => self.import_leaf(data, vn)?,
            },
        };
        self.exprs.insert(vn, e);
        if is_right_shift(data, vn) {
            let class = self.classes.of(data, vn);
            self.right_shifts.entry(class).or_insert(e);
        }
        if size(data, vn) == self.width {
            self.values.entry(e).or_insert(vn);
        }
        Some(e)
    }

    fn twin_of_a_shift(&mut self, data: &Funcdata, vn: VarnodeId, step: &Step) -> Option<ExprId> {
        if !matches!(step, Step::ShiftedRight(..)) {
            return None;
        }
        let class = self.classes.of(data, vn);
        let twin = *self.right_shifts.get(&class)?;
        self.expanded.push(vn);
        Some(twin)
    }

    fn import_step(
        &mut self,
        data: &Funcdata,
        vn: VarnodeId,
        step: Step,
        depth: u32,
    ) -> Option<ExprId> {
        self.expanded.push(vn);
        if let Step::ShiftedBy(toward, shifted, by) = step {
            return self.import_shift_by(data, toward, shifted, by, depth);
        }
        let operands = step
            .operands()
            .map(|o| self.import(data, o, depth + step.levels()))
            .collect::<Option<SmallVec<[_; 2]>>>()?;
        self.joined(&step, &operands)
    }

    fn joined(&mut self, step: &Step, operands: &[ExprId]) -> Option<ExprId> {
        let e = self.apply_step(step, operands)?;
        let arena = &self.algebra.arena;
        if arena.as_constant(e).is_none()
            && operands.iter().any(|o| self.stack_addresses.contains(o))
        {
            self.stack_addresses.insert(e);
        }
        if step.is_arithmetic() {
            let unknown = |o: &&ExprId| arena.as_constant(**o).is_none();
            self.arithmetic = true;
            self.combines_unknowns |= operands.iter().filter(unknown).count() > 1;
        }
        if matches!(step, Step::Low(_)) {
            self.truncated = true;
        } else if !matches!(step, Step::Copy(_))
            && !matches!(self.algebra.arena.node(e), Node::Not(_))
        {
            for &operand in operands {
                self.count_use(operand, step.is_bitwise());
            }
        }
        Some(e)
    }

    fn count_use(&mut self, operand: ExprId, bitwise: bool) {
        let (value, complemented) = match self.algebra.arena.node(operand) {
            Node::Const(_) | Node::Amount(_) => return,
            Node::Not(inner) => (inner, true),
            Node::Leaf(_) | Node::Bin(..) | Node::Shr(..) | Node::Shl(..) | Node::ShiftBy(..) => {
                (operand, false)
            }
        };
        let uses = self.uses.entry(value).or_default();
        uses.count += 1;
        uses.masked |= bitwise;
        uses.complemented |= complemented;
        uses.plain |= !complemented;
    }

    fn apply_step(&mut self, step: &Step, operands: &[ExprId]) -> Option<ExprId> {
        let arena = &mut self.algebra.arena;
        let minus_one = arena.mask();
        Some(match (step, operands) {
            (Step::Zero, []) => arena.constant(0),
            (Step::Low(_) | Step::Copy(_), &[a]) => a,
            (Step::Element(_, _, size), &[a, index]) => {
                let offset = arena.scaled(index, *size);
                arena.bin(BinOp::Add, a, offset)
            }
            (Step::Bin(op, ..), &[a, b]) => arena.bin(*op, a, b),
            (Step::Sub(..), &[a, b]) => {
                let negated = arena.scaled(b, minus_one);
                arena.bin(BinOp::Add, a, negated)
            }
            (Step::Not(_), &[a]) => arena.not(a),
            (Step::Neg(_), &[a]) => arena.scaled(a, minus_one),
            (Step::ShiftedLeft(_, by), &[a]) if self.algebra.method == Method::Full => {
                arena.shifted_left(a, *by)
            }
            (Step::ShiftedLeft(_, by), &[a]) => arena.scaled(a, 1 << by),
            (Step::ShiftedRight(_, by), &[a]) => arena.shr(a, *by),
            _ => return None,
        })
    }

    fn import_leaf(&mut self, data: &Funcdata, vn: VarnodeId) -> Option<ExprId> {
        let on_the_stack = frame_address(data, vn);
        if unmovable(data, vn) || on_the_stack && !frame_distances_are_exact(data) {
            return None;
        }
        let class = self.classes.of(data, vn);
        if let Some(twin) = self.leaves.get(&class) {
            return self.exprs.get(twin).copied();
        }
        self.leaves.insert(class, vn);
        let e = self.algebra.arena.leaf();
        if size(data, vn) != self.width {
            self.wide_leaves.insert(e, vn);
        }
        if on_the_stack {
            self.stack_addresses.insert(e);
        }
        Some(e)
    }

    fn reads_the_stack_pointer(&self) -> bool {
        !self.stack_addresses.is_empty()
    }

    fn may_hide_an_identity(&mut self, root: ExprId) -> bool {
        let hides = |uses: &Uses| uses.count > 1 && uses.masked || uses.plain && uses.complemented;
        if self.reads_the_stack_pointer() {
            return false;
        }
        let repeats = if self.arithmetic {
            self.uses.values().any(hides)
        } else {
            self.algebra.repeats_in_a_bitwise_chain(root)
        };
        repeats
            || self.algebra.folds_shifted_bits(root)
            || self.algebra.shares_an_amount(root)
            || self.arithmetic && self.algebra.splits_a_sum_at_low_bits(root)
    }

    fn may_cancel_an_input(&self) -> bool {
        let repeated = |e: &ExprId| self.uses.get(e).is_some_and(|uses| uses.count > 1);
        if self.reads_the_stack_pointer() {
            self.combines_unknowns && self.stack_addresses.iter().any(repeated)
        } else {
            (self.combines_unknowns || self.arithmetic && self.truncated)
                && self.uses.keys().any(repeated)
        }
    }

    fn cancels_an_input(&self, root: ExprId, best: ExprId) -> bool {
        if self.reads_the_stack_pointer() {
            !self.algebra.reads_any(best, &self.stack_addresses)
        } else {
            self.algebra.inputs(best) < self.algebra.inputs(root)
        }
    }

    fn dying(&self, data: &Funcdata, root: VarnodeId) -> BTreeSet<VarnodeId> {
        dying_with(root, &self.expanded, |vn| {
            let v = data.vbank().get(vn).filter(|v| !v.is_auto_live())?;
            Some(
                v.descend_iter()
                    .map(|op| data.obank().get(op).and_then(|o| o.get_out())),
            )
        })
    }

    fn survivor(&self, e: ExprId, dying: &BTreeSet<VarnodeId>) -> Option<VarnodeId> {
        self.values
            .get(&e)
            .copied()
            .filter(|vn| !dying.contains(vn))
    }

    fn may_equal_a_free_value(&self, root: ExprId, dying: &BTreeSet<VarnodeId>) -> bool {
        let arena = &self.algebra.arena;
        let goal = arena.samples(root);
        goal.iter().all(|&v| v == goal[0])
            || self
                .values
                .iter()
                .any(|(&e, vn)| !dying.contains(vn) && arena.samples(e) == goal)
    }

    fn operations(
        &self,
        e: ExprId,
        dying: &BTreeSet<VarnodeId>,
        seen: &mut BTreeSet<ExprId>,
    ) -> usize {
        let free = matches!(self.algebra.arena.node(e), Node::Const(_))
            || self.survivor(e, dying).is_some();
        if free || !seen.insert(e) {
            return 0;
        }
        let arena = &self.algebra.arena;
        let subtracts = matches!(arena.node(e), Node::Bin(BinOp::Add, ..))
            && arena.children(e).any(|child| {
                arena.is_negation(child)
                    && !seen.contains(&child)
                    && self.survivor(child, dying).is_none()
            });
        let below: usize = arena
            .children(e)
            .map(|child| self.operations(child, dying, seen))
            .sum();
        1 + below - usize::from(subtracts)
    }

    fn prefer_survivors(&mut self, data: &Funcdata, dying: &BTreeSet<VarnodeId>) {
        let mut kept: Vec<(VarnodeId, ExprId)> = self
            .exprs
            .iter()
            .map(|(&vn, &e)| (vn, e))
            .filter(|&(vn, _)| !dying.contains(&vn) && size(data, vn) == self.width)
            .collect();
        kept.sort_unstable();
        let known = std::mem::take(&mut self.values);
        self.values = known
            .into_iter()
            .chain(kept.iter().map(|&(vn, e)| (e, vn)))
            .collect();
        self.algebra.survivors = kept.into_iter().map(|(_, e)| e).collect();
    }

    fn fingerprint(
        &self,
        root: ExprId,
        dying: &BTreeSet<VarnodeId>,
        printed: usize,
        gates: impl Hash,
    ) -> u64 {
        let mut state = DefaultHasher::new();
        (self.algebra.method, self.width, root, printed).hash(&mut state);
        gates.hash(&mut state);
        self.algebra.keeps_opaque_predicates.hash(&mut state);
        self.stack_addresses.hash(&mut state);
        self.algebra.arena.hash_nodes(&mut state);
        for (e, _) in self.values.iter().filter(|(_, vn)| !dying.contains(vn)) {
            e.hash(&mut state);
        }
        state.finish()
    }

    fn operation(
        &mut self,
        data: &mut Funcdata,
        before: OpId,
        e: ExprId,
    ) -> (OpCode, Vec<VarnodeId>) {
        match self.algebra.arena.node(e) {
            Node::Const(_) => (CPUI_COPY, vec![self.value(data, before, e)]),
            Node::Leaf(_) => match self.extension_of_a_leaf(e) {
                Some((code, narrow)) => (code, vec![narrow]),
                None => (
                    CPUI_SUBPIECE,
                    vec![self.wide_leaves[&e], data.new_constant(4, 0)],
                ),
            },
            Node::Not(a) => (CPUI_INT_NEGATE, vec![self.value(data, before, a)]),
            Node::Shr(a, by) => (CPUI_INT_RIGHT, self.shift_inputs(data, before, a, by)),
            Node::Shl(a, by) => (CPUI_INT_LEFT, self.shift_inputs(data, before, a, by)),
            Node::Amount(_) => (CPUI_COPY, vec![self.amounts.source(e)]),
            Node::ShiftBy(toward, a, by) => {
                let shifted = self.value(data, before, a);
                (toward.code(), vec![shifted, self.amounts.source(by)])
            }
            Node::Bin(op, a, b) => {
                if let Some(by) = self.algebra.arena.written_as_left_shift(e) {
                    return (CPUI_INT_LEFT, self.shift_inputs(data, before, a, by));
                }
                let code = match op {
                    BinOp::Add => CPUI_INT_ADD,
                    BinOp::Mul => CPUI_INT_MULT,
                    BinOp::And => CPUI_INT_AND,
                    BinOp::Or => CPUI_INT_OR,
                    BinOp::Xor => CPUI_INT_XOR,
                };
                let rotation = matches!(self.algebra.arena.node(a), Node::Shr(..))
                    && self.algebra.arena.is_left_shift(b);
                let (a, b) = if rotation { (b, a) } else { (a, b) };
                (
                    code,
                    vec![self.value(data, before, a), self.value(data, before, b)],
                )
            }
        }
    }

    fn shift_inputs(
        &mut self,
        data: &mut Funcdata,
        before: OpId,
        shifted: ExprId,
        by: u32,
    ) -> Vec<VarnodeId> {
        let shifted = self.value(data, before, shifted);
        vec![shifted, data.new_constant(4, by.into())]
    }

    fn value(&mut self, data: &mut Funcdata, before: OpId, e: ExprId) -> VarnodeId {
        if let Some(c) = self.algebra.arena.as_constant(e) {
            return data.new_constant(self.width, c);
        }
        if let Some(&vn) = self.values.get(&e) {
            return vn;
        }
        let (code, inputs) = self.operation(data, before, e);
        let vn = insert(data, before, code, self.width, &inputs);
        self.values.insert(e, vn);
        vn
    }
}

fn dying_with<T, Outputs>(
    root: T,
    values: &[T],
    mut outputs_of_readers: impl FnMut(T) -> Option<Outputs>,
) -> BTreeSet<T>
where
    T: Copy + Ord + Hash,
    Outputs: Iterator<Item = Option<T>>,
{
    let candidates: BTreeSet<T> = values.iter().copied().filter(|&v| v != root).collect();
    let mut live_readers = FxHashMap::<T, usize>::default();
    let mut read_by = FxHashMap::<T, SmallVec<[T; 2]>>::default();
    let mut ready = vec![root];
    'values: for &value in &candidates {
        let Some(outputs) = outputs_of_readers(value) else {
            continue;
        };
        let mut waits_for = SmallVec::<[T; 4]>::new();
        for output in outputs {
            match output.filter(|o| *o == root || candidates.contains(o)) {
                Some(output) => waits_for.push(output),
                None => continue 'values,
            }
        }
        if waits_for.is_empty() {
            ready.push(value);
        } else {
            live_readers.insert(value, waits_for.len());
        }
        for output in waits_for {
            read_by.entry(output).or_default().push(value);
        }
    }
    let mut dying = BTreeSet::new();
    while let Some(value) = ready.pop() {
        dying.insert(value);
        for read in read_by.remove(&value).into_iter().flatten() {
            if let Some(left) = live_readers.get_mut(&read) {
                *left -= 1;
                if *left == 0 {
                    ready.push(read);
                }
            }
        }
    }
    dying
}

fn is_negation(data: &Funcdata, vn: VarnodeId) -> bool {
    match Step::of(data, vn) {
        Some(Step::Neg(_)) => true,
        Some(Step::Bin(BinOp::Mul, _, by)) => {
            constant_value(data, by) == Some(calc_mask(size(data, vn)))
        }
        _ => false,
    }
}

fn sides_of_a_difference(data: &Funcdata, vn: VarnodeId) -> Option<[VarnodeId; 2]> {
    let negated = |v| match Step::of(data, v) {
        Some(Step::Neg(x)) => Some(x),
        Some(Step::Bin(BinOp::Mul, x, _)) if is_negation(data, v) => Some(x),
        _ => None,
    };
    let sides = match Step::of(data, vn)? {
        Step::Sub(a, b) => [a, b],
        Step::Bin(BinOp::Add, a, b) => match (negated(a), negated(b)) {
            (_, Some(b)) => [a, b],
            (Some(a), None) => [b, a],
            (None, None) => return None,
        },
        _ => return None,
    };
    sides
        .iter()
        .all(|&side| constant_value(data, side).is_none())
        .then_some(sides)
}

fn readers(data: &Funcdata, vn: VarnodeId) -> impl Iterator<Item = &PcodeOp> {
    data.vbank()
        .get(vn)
        .into_iter()
        .flat_map(|v| v.descend_iter())
        .filter_map(|op| data.obank().get(op))
}

fn behind_a_merged_copy(data: &Funcdata, vn: VarnodeId) -> VarnodeId {
    data.vbank()
        .get(vn)
        .and_then(|v| v.get_def())
        .filter(|def| data.kuna_mba_merged_copies.contains(def))
        .and_then(|def| data.obank().get(def))
        .filter(|op| op.code() == CPUI_COPY)
        .and_then(|op| op.get_in(0))
        .unwrap_or(vn)
}

fn merges_another_value(data: &Funcdata, merge: &PcodeOp, value: VarnodeId) -> bool {
    if merge.code() != CPUI_MULTIEQUAL || merge.get_out() == Some(value) {
        return false;
    }
    let mut pending: Vec<_> = (0..merge.num_input())
        .filter_map(|i| merge.get_in(i))
        .collect();
    let mut seen = BTreeSet::new();
    while let Some(vn) = pending.pop() {
        if vn == value || !seen.insert(vn) {
            continue;
        }
        match def_of(data, vn) {
            Some((CPUI_COPY | CPUI_MULTIEQUAL, inputs)) => pending.extend(inputs),
            _ => return true,
        }
    }
    false
}

pub(crate) fn holds_copy(data: &Funcdata, copy: OpId, reader: OpId) -> bool {
    if !data.kuna_mba_merged_copies.contains(&copy) {
        return false;
    }
    let Some((out, value)) = data
        .obank()
        .get(copy)
        .and_then(|op| Some((op.get_out()?, op.get_in(0)?)))
    else {
        return false;
    };
    let stretches = |merge| merges_another_value(data, merge, value);
    match data.obank().get(reader) {
        Some(op) if op.code() == CPUI_MULTIEQUAL => stretches(op),
        _ => readers(data, out).any(stretches),
    }
}

fn is_tested_against_zero_only(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut reads = readers(data, vn).peekable();
    reads.peek().is_some()
        && reads.all(|o| {
            matches!(o.code(), CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL)
                && (0..2)
                    .filter_map(|i| o.get_in(i))
                    .any(|input| constant_value(data, input) == Some(0))
        })
}

fn is_compared_besides(data: &Funcdata, side: VarnodeId, difference: VarnodeId) -> bool {
    let is_read = |o: &PcodeOp| {
        o.get_out()
            .is_some_and(|out| readers(data, out).next().is_some())
    };
    readers(data, side).any(|o| match o.code() {
        CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_LESS | CPUI_INT_LESSEQUAL
        | CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL => is_read(o),
        CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_MULT | CPUI_INT_2COMP => o
            .get_out()
            .into_iter()
            .flat_map(|out| {
                let summed = readers(data, out).filter_map(|user| user.get_out());
                std::iter::once(out).chain(summed)
            })
            .any(|other| {
                other != difference
                    && sides_of_a_difference(data, other).is_some_and(|sides| sides.contains(&side))
                    && is_tested_against_zero_only(data, other)
            }),
        _ => false,
    })
}

fn splits_into_a_shared_comparison(data: &Funcdata, vn: VarnodeId) -> bool {
    is_tested_against_zero_only(data, vn)
        && sides_of_a_difference(data, vn).is_some_and(|sides| {
            sides
                .into_iter()
                .any(|side| is_compared_besides(data, side, vn))
        })
}

fn is_vector_lane(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut current = vn;
    for _ in 0..MAX_LANES {
        let Some(joined) = data
            .vbank()
            .get(current)
            .and_then(|v| data.obank().first_piece_reader(current, v))
            .and_then(|op| data.obank().get(op)?.get_out())
        else {
            return false;
        };
        if size(data, joined) > MAX_WIDTH {
            return true;
        }
        current = joined;
    }
    false
}

fn is_printed_inline(data: &Funcdata, vn: VarnodeId, dying: &BTreeSet<VarnodeId>) -> bool {
    let computed_here = data
        .vbank()
        .get(vn)
        .and_then(|v| data.obank().get(v.get_def()?))
        .is_some_and(|op| !op.is_marker() && !op.is_call());
    let mut reads = readers(data, vn);
    computed_here
        && match (reads.next(), reads.next()) {
            (None, _) => true,
            (Some(user), None) => user.get_out().is_none_or(|out| !dying.contains(&out)),
            _ => false,
        }
}

fn printed_operations(data: &Funcdata, values: &BTreeSet<VarnodeId>) -> usize {
    let mut subtracted = BTreeSet::new();
    for &vn in values {
        if let Some(Step::Bin(BinOp::Add, a, b)) = Step::of(data, vn) {
            let negated = [a, b]
                .into_iter()
                .find(|o| values.contains(o) && !subtracted.contains(o) && is_negation(data, *o));
            subtracted.extend(negated);
        }
    }
    values.len() - subtracted.len()
}

fn is_tested_for_its_sign(data: &Funcdata, vn: VarnodeId) -> bool {
    let minus_one = calc_mask(size(data, vn));
    let bounds_the_sign =
        |input| constant_value(data, input).is_some_and(|bound| bound == 0 || bound == minus_one);
    data.vbank().get(vn).is_some_and(|v| {
        v.descend_iter()
            .filter_map(|op| data.obank().get(op))
            .filter(|o| matches!(o.code(), CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL))
            .any(|o| (0..2).filter_map(|i| o.get_in(i)).any(bounds_the_sign))
    })
}

fn steps_below_root(data: &Funcdata, vn: VarnodeId, offers: impl Fn(&Step) -> bool) -> u32 {
    let width = size(data, vn);
    let mut steps = 0;
    let mut up_to_an_offered_op = 0;
    let mut current = vn;
    while let Some(user) = data
        .lone_descend(current)
        .and_then(|op| data.obank().get(op)?.get_out())
    {
        let absorbing = (size(data, user) == width)
            .then(|| Step::of(data, user))
            .flatten()
            .filter(|step| !step.needs_the_root_width())
            .filter(|step| step.operands().any(|o| o == current));
        let Some(step) = absorbing.filter(|_| steps < MAX_DEPTH) else {
            break;
        };
        steps += 1;
        if offers(&step) || steps == MAX_DEPTH {
            up_to_an_offered_op = steps;
        }
        current = user;
    }
    up_to_an_offered_op
}

pub struct RuleMba {
    group: String,
    stage: Stage,
    rejected: BTreeSet<u64>,
    respelled: BTreeSet<OpId>,
    settled: Settled,
    unchanged: Unchanged,
    cache: Cache,
}

impl RuleMba {
    pub fn new(group: impl Into<String>) -> Self {
        Self::at(Stage::First, group.into())
    }

    pub fn last(group: impl Into<String>) -> Self {
        Self::at(Stage::Last, group.into())
    }

    pub fn spelling(group: impl Into<String>) -> Self {
        Self::at(Stage::Spelling, group.into())
    }

    fn at(stage: Stage, group: String) -> Self {
        Self {
            group,
            stage,
            rejected: BTreeSet::new(),
            respelled: BTreeSet::new(),
            settled: Settled::default(),
            unchanged: Unchanged::default(),
            cache: Cache::default(),
        }
    }
}

impl Rule for RuleMba {
    fn get_op_list(&self) -> Vec<OpCode> {
        let mut ops = vec![
            CPUI_INT_ADD,
            CPUI_INT_SUB,
            CPUI_INT_MULT,
            CPUI_INT_2COMP,
            CPUI_INT_AND,
            CPUI_INT_OR,
            CPUI_INT_XOR,
            CPUI_INT_NEGATE,
        ];
        if matches!(self.stage, Stage::Last | Stage::Spelling) {
            ops.extend([CPUI_INT_RIGHT, CPUI_INT_LEFT]);
        }
        ops
    }

    fn clone_rule(&self, groups: &ActionGroupList) -> Option<Box<dyn Rule>> {
        groups
            .contains(&self.group)
            .then(|| Box::new(Self::at(self.stage, self.group.clone())) as Box<dyn Rule>)
    }

    fn reset(&mut self, _data: &mut Funcdata) {
        self.rejected.clear();
        self.respelled.clear();
        self.settled.clear();
        self.unchanged.clear();
    }

    fn walks_far(&self) -> bool {
        true
    }

    fn is_off_in(&self, data: &Funcdata) -> bool {
        !data.get_arch().deobfuscate_mba
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> i32 {
        if !data.get_arch().deobfuscate_mba {
            return 0;
        }
        let Some(out) = data.obank().get(op).and_then(|o| o.get_out()) else {
            return 0;
        };
        if !self.stage.may_act(data)
            || stage::has_spent_its_budget(data)
            || size(data, out) > MAX_WIDTH
            || is_vector_lane(data, out)
        {
            return 0;
        }
        if matches!(self.stage, Stage::Last) && spell_a_full_flip_as_a_complement(data, op) {
            data.kuna_mba_rewrites += 1;
            return 1;
        }
        let is_multiplied = matches!(Step::of(data, out), Some(Step::ShiftedLeft(..)));
        if is_multiplied || !self.stage.takes_as_root(data, out) {
            return 0;
        }
        let Some(rewrite) = self.best_rewrite(data, op, out) else {
            return 0;
        };
        if self.stage.asks_for_types(data) {
            return 1;
        }
        let Rewrite {
            mut tree,
            best,
            dying,
            already_shorter,
            left,
        } = rewrite;
        if already_shorter {
            self.respelled.insert(op);
            tree.values.retain(|_, vn| !dying.contains(vn));
        }
        self.settled.note(data, op, left);
        self.stage.note_rewrite(data);
        let (code, inputs) = match tree.values.get(&best) {
            Some(&vn) => (CPUI_COPY, vec![vn]),
            None => tree.operation(data, op, best),
        };
        if let (CPUI_COPY, &[source]) = (code, &inputs[..]) {
            if matches!(def_of(data, source), Some((CPUI_MULTIEQUAL, _))) {
                data.kuna_mba_merged_copies.insert(op);
            }
        }
        crate::kuna_foldedreads::record(data, out);
        set_op(data, op, code, &inputs);
        data.kuna_mba_rewrote = true;
        data.kuna_mba_rewrites += 1;
        1
    }
}

#[cfg(test)]
mod tests;
