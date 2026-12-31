//! (kuna `divsteps`) A complete sequence of divide-step instructions becomes the
//! division it computes.
//!
//! TriCore 1.3 divides a 32-bit word with `DVINIT`, four `DVSTEP` and, for signed
//! operands, `DVADJ`. SLEIGH lifts each step as a loop inside one instruction, so
//! `a / b` printed as four loops of shifts and conditional subtractions.
//!
//! # What is proved
//!
//! Each loop has one block, all of it at one instruction address, and leaves after
//! a constant number of rounds. With `t = r << 1 | q >> 31`, a round computes
//!
//! ```text
//!     fits = t >= d;  r = t - (fits ? d : 0);  q = q << 1 | fits;
//! ```
//!
//! The pass does not match how the round is written. It evaluates the round over
//! sums of `r`, `q`, the top bit of `q` and `d`, once for each outcome of the
//! comparison, and compares the sums. A signed round is evaluated for each pair of
//! operand signs as well: it adds or subtracts `d` so that the remainder keeps the
//! sign of the dividend `x`, and shifts in the complement of `fits` when the signs
//! differ.
//!
//! Each loop must start with the pair the previous one leaves, the first remainder
//! must be zero (or the sign of `x`), and the rounds must consume every bit of `x`.
//! The remainder is then below `d` before each round and never exceeds the bits
//! of `x` consumed so far, so `t` does not wrap. After the last round
//!
//! * unsigned: `q = x / d` and `r = x % d`;
//! * signed: a negative dividend goes through the same rounds as its complement
//!   `-x - 1`, so `r` is between `-|d|` and `-1`. The values that correct this are
//!   evaluated too, separately for `r = -|d|`, and must be `x / d` and `x % d`.
//!
//! A partial sequence, a step with another divisor or an intermediate value read
//! elsewhere keeps its loops.
//!
//! # Operands C does not define
//!
//! The steps give a result for a zero divisor (`x / 0` is all ones and leaves `x`)
//! and for the most negative word divided by -1. C does not. With `divsteps on` the
//! divisor must be a constant, or a branch every path to the steps takes must rule
//! those values out. `divsteps always` drops that condition, as the C of a divide
//! instruction does.

use std::cell::Cell;

use kuna_base::error::{KunaError, KunaResult};
use kuna_num::opcodes::OpCode::{self, *};

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::kuna_strlenscan::{compute, eval, mask, PURE};
use crate::kuna_strloop::{constant, copied, insert};
use crate::op::PcodeOp;

/// The most operations one evaluation may visit.
const FUEL: u32 = 2000;

/// The values of option `divsteps`.
pub const DIV_STEPS_OFF: i32 = 0;
pub const DIV_STEPS_ON: i32 = 1;
pub const DIV_STEPS_ALWAYS: i32 = 2;

/// Parse the value of option `divsteps`.
pub fn parse_div_steps(value: &str) -> KunaResult<(i32, String)> {
    let (mode, text) = match value.trim().to_ascii_lowercase().as_str() {
        "off" => (DIV_STEPS_OFF, "off"),
        "" | "on" => (DIV_STEPS_ON, "on where the operands are proved valid"),
        "always" => (DIV_STEPS_ALWAYS, "on for any operands"),
        _ => return Err(KunaError::parse("Must specify off, on or always")),
    };
    Ok((mode, format!("TriCore divide steps as a division turned {text}")))
}

/// (kuna) `ActionDivSteps`: collapse divide steps into a division (option
/// `divsteps`).
pub struct ActionDivSteps {
    base: ActionBase,
}

impl ActionDivSteps {
    pub fn new(g: impl Into<String>) -> Self {
        Self { base: ActionBase::new(0, "divsteps", g) }
    }
}

impl Action for ActionDivSteps {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        grouplist.contains(self.get_group()).then(|| Box::new(Self { base: self.base.clone() }) as Box<dyn Action>)
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        let mode = data.get_arch().div_steps;
        if mode == DIV_STEPS_OFF {
            return 0;
        }
        let mut changed = 0;
        // One division may read the result of another (`a % 7 % 5`), and a rewrite
        // replaces that value, so the sequences are matched again after each one.
        while let Some(chain) = next_division(data, mode) {
            if rewrite(data, &chain).is_err() {
                break;
            }
            changed += 1;
        }
        self.base.count += changed;
        (changed != 0) as ApplyResult
    }
}

fn op(data: &Funcdata, id: OpId) -> Option<&PcodeOp> {
    data.obank().get(id)
}

fn def(data: &Funcdata, v: VarnodeId) -> Option<&PcodeOp> {
    op(data, data.vbank().get(v)?.get_def()?)
}

fn width(data: &Funcdata, v: VarnodeId) -> Option<i32> {
    data.vbank().get(v).map(|n| n.get_size())
}

fn uses(data: &Funcdata, v: VarnodeId) -> Vec<OpId> {
    data.vbank().get(v).map(|n| n.descend_iter().collect()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Sums
// ---------------------------------------------------------------------------

/// `r * R + q * Q + m * (top bit of Q) + d * D + k`, modulo the width of the
/// value it stands for.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Sum {
    r: u64,
    q: u64,
    m: u64,
    d: u64,
    k: u64,
}

impl Sum {
    fn number(k: u64) -> Sum {
        Sum { k, ..Sum::default() }
    }
    fn plus(self, o: Sum, times: u64, width: i32) -> Sum {
        let add = |a: u64, b: u64| a.wrapping_add(b.wrapping_mul(times)) & mask(width);
        Sum { r: add(self.r, o.r), q: add(self.q, o.q), m: add(self.m, o.m), d: add(self.d, o.d), k: add(self.k, o.k) }
    }
    fn times(self, factor: u64, width: i32) -> Sum {
        Sum::default().plus(self, factor, width)
    }
    fn as_number(self) -> Option<u64> {
        (self == Sum::number(self.k)).then_some(self.k)
    }
    /// Is the value zero or one?
    fn is_bit(self) -> bool {
        self == Sum { m: 1, ..Sum::default() } || self.as_number().is_some_and(|k| k <= 1)
    }
    /// Is the low bit clear?
    fn is_even(self) -> bool {
        (self.r | self.q | self.m | self.d | self.k) & 1 == 0
    }
}

/// The divisor: a value from before the steps, or a constant.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Divisor {
    Value(VarnodeId),
    Number(u64),
}

impl Divisor {
    fn sum(self) -> Sum {
        match self {
            Divisor::Value(_) => Sum { d: 1, ..Sum::default() },
            Divisor::Number(k) => Sum::number(k),
        }
    }
}

/// One case of an evaluation: what `R`, `Q` and `D` are, which values have a known
/// sign, and how a comparison of two sums comes out.
struct Case<'a> {
    data: &'a Funcdata,
    width: i32,
    r: VarnodeId,
    q: VarnodeId,
    d: Divisor,
    /// Values with a known sign (true when negative).
    signs: Vec<(VarnodeId, bool)>,
    decide: &'a dyn Fn(OpCode, Sum, Sum) -> Option<bool>,
    fuel: Cell<u32>,
}

impl Case<'_> {
    fn sign(&self, v: VarnodeId) -> Option<bool> {
        self.signs.iter().find(|(s, _)| *s == v).map(|&(_, negative)| negative)
    }

    /// The value of `v` in this case.
    fn sum(&self, v: VarnodeId) -> Option<Sum> {
        self.fuel.set(self.fuel.get().checked_sub(1)?);
        let w = width(self.data, v)?;
        if w > 8 {
            return None;
        }
        if v == self.r {
            return Some(Sum { r: 1, ..Sum::default() });
        }
        if v == self.q {
            return Some(Sum { q: 1, ..Sum::default() });
        }
        if self.d == Divisor::Value(v) {
            return Some(self.d.sum());
        }
        if let Some(k) = constant(self.data, v) {
            return Some(Sum::number(k & mask(w)));
        }
        let o = def(self.data, v)?;
        if o.num_input() == 0 || !PURE.contains(&o.code()) {
            return None;
        }
        if let Some(bit) = self.sign_test(o) {
            return Some(bit);
        }
        let a = self.sum(o.get_in(0)?)?;
        let wa = width(self.data, o.get_in(0)?)?;
        let (b, wb) = match o.num_input() {
            1 => (Sum::default(), 1),
            2 => (self.sum(o.get_in(1)?)?, width(self.data, o.get_in(1)?)?),
            _ => return None,
        };
        if let (Some(x), Some(y)) = (a.as_number(), b.as_number()) {
            return compute(o.code(), w, (x, wa), (y, wb)).map(Sum::number);
        }
        let other = |x: Sum, y: Sum, k: u64| {
            if x.as_number() == Some(k) {
                Some(y)
            } else {
                (y.as_number() == Some(k)).then_some(x)
            }
        };
        let ones = mask(w);
        match o.code() {
            CPUI_COPY => Some(a),
            CPUI_INT_ZEXT if a.is_bit() => Some(a),
            CPUI_SUBPIECE if a.is_bit() && b == Sum::default() => Some(a),
            CPUI_INT_ADD => Some(a.plus(b, 1, w)),
            CPUI_INT_SUB => Some(a.plus(b, u64::MAX, w)),
            CPUI_INT_2COMP => Some(a.times(u64::MAX, w)),
            CPUI_INT_NEGATE => Some(Sum::number(ones).plus(a, u64::MAX, w)),
            CPUI_INT_MULT => match (a.as_number(), b.as_number()) {
                (_, Some(k)) => Some(a.times(k, w)),
                (Some(k), _) => Some(b.times(k, w)),
                _ => None,
            },
            CPUI_INT_LEFT => {
                let by = b.as_number().filter(|&n| n < 8 * w as u64)?;
                Some(a.times(1 << by, w))
            }
            CPUI_INT_AND => {
                if a.as_number() == Some(0) || b.as_number() == Some(0) {
                    return Some(Sum::default());
                }
                other(a, b, ones)
            }
            CPUI_INT_OR | CPUI_INT_XOR => other(a, b, 0).or_else(|| {
                ((a.is_even() && b.is_bit()) || (b.is_even() && a.is_bit())).then(|| a.plus(b, 1, w))
            }),
            code @ (CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_LESS | CPUI_INT_LESSEQUAL | CPUI_INT_SLESS
            | CPUI_INT_SLESSEQUAL) if wa == self.width => {
                (self.decide)(code, a, b).map(|yes| Sum::number(yes as u64))
            }
            _ => None,
        }
    }

    /// `o` when it only tests or spreads the sign of one value.
    fn sign_test(&self, o: &PcodeOp) -> Option<Sum> {
        let (a, b) = (o.get_in(0)?, if o.num_input() == 2 { o.get_in(1)? } else { return None });
        let number = |v| constant(self.data, v);
        let ones = mask(self.width);
        let top = 8 * self.width as u64 - 1;
        // The value whose sign is read, what a negative one gives, and a positive.
        let (v, negative, positive) = match (o.code(), number(a), number(b)) {
            (CPUI_INT_SLESS, _, Some(0)) => (a, 1, 0),
            (CPUI_INT_SLESSEQUAL, _, Some(k)) if k == ones => (a, 1, 0),
            (CPUI_INT_SLESSEQUAL, Some(0), _) => (b, 0, 1),
            (CPUI_INT_SLESS, Some(k), _) if k == ones => (b, 0, 1),
            (CPUI_INT_RIGHT, _, Some(n)) if n == top => (a, 1, 0),
            (CPUI_INT_SRIGHT, _, Some(n)) if n == top => (a, ones, 0),
            _ => return None,
        };
        if width(self.data, v)? != self.width {
            return None;
        }
        if v == self.q {
            return match (negative, positive) {
                (1, 0) => Some(Sum { m: 1, ..Sum::default() }),
                _ => None,
            };
        }
        self.sign(v).map(|s| Sum::number(if s { negative } else { positive }))
    }
}

// ---------------------------------------------------------------------------
// One instruction
// ---------------------------------------------------------------------------

/// The loop of one divide-step instruction: the pair it starts with and leaves,
/// the divisor and the number of rounds.
struct Steps {
    block: BlockId,
    stay: i32,
    enter: (VarnodeId, VarnodeId),
    leave: (VarnodeId, VarnodeId),
    d: Divisor,
    rounds: u32,
    signed: bool,
}

/// The rounds of the loop `b`, which `counter` counts from a constant.
fn rounds(data: &Funcdata, b: BlockId, back: i32, counter: OpId) -> Option<u32> {
    let phi = op(data, counter)?;
    let (at, next) = (phi.get_out()?, phi.get_in(back)?);
    let mut value = constant(data, copied(data, phi.get_in(1 - back)?))?;
    let tail = op(data, data.bb_op_tail(b)?)?;
    let on_true = (data.bblocks_ref().block(b).get_true_out() == b) != tail.is_boolean_flip();
    for round in 1..=64 {
        let env = [(at, value)];
        if (eval(data, tail.get_in(1)?, &env, &[b], 0)? != 0) != on_true {
            return Some(round);
        }
        value = eval(data, next, &env, &[b], 0)?;
    }
    None
}

fn match_steps(data: &Funcdata, b: BlockId) -> Option<Steps> {
    let block = data.bblocks_ref().block(b);
    if block.size_in() != 2 || block.size_out() != 2 {
        return None;
    }
    let (back, stay) = (block.get_in_index(b), block.get_out_index(b));
    if back < 0 || stay < 0 {
        return None;
    }
    let ops = data.bb_ops(b);
    let at = op(data, *ops.last()?)?.get_addr().clone();
    let mut phis = Vec::new();
    let mut divisors = Vec::new();
    for &o in &ops {
        let p = op(data, o)?;
        if p.code() == CPUI_MULTIEQUAL {
            phis.push(o);
            continue;
        }
        if p.get_addr() != &at || (p.code() != CPUI_CBRANCH && !PURE.contains(&p.code())) {
            return None;
        }
        if p.get_out().and_then(|v| data.vbank().get(v)).is_some_and(|n| n.is_persist()) {
            return None;
        }
        if p.code() == CPUI_CBRANCH {
            continue;
        }
        for i in 0..p.num_input() {
            let v = p.get_in(i)?;
            // A constant divisor is also written negated, or one less in a comparison.
            let found: Vec<Divisor> = match constant(data, v) {
                Some(k) => {
                    let m = mask(width(data, v)?);
                    vec![k & m, k.wrapping_neg() & m, k.wrapping_add(1) & m].into_iter().map(Divisor::Number).collect()
                }
                None if def(data, v).and_then(|d| d.get_parent()) == Some(b) => continue,
                None => sources(data, v).into_iter().map(Divisor::Value).collect(),
            };
            for d in found {
                if !divisors.contains(&d) {
                    divisors.push(d);
                }
            }
        }
    }
    let [one, two, three] = phis[..] else { return None };
    for (counter, x, y) in [(one, two, three), (two, one, three), (three, one, two)] {
        let Some(rounds) = rounds(data, b, back, counter) else { continue };
        for (r, q) in [(x, y), (y, x)] {
            let (r, q) = (op(data, r)?, op(data, q)?);
            let pair = |slot: i32| Some((r.get_in(slot)?, q.get_in(slot)?));
            let (inside, enter, leave) = ((r.get_out()?, q.get_out()?), pair(1 - back)?, pair(back)?);
            let w = width(data, inside.0)?;
            if w > 8 || width(data, inside.1)? != w {
                continue;
            }
            for &d in &divisors {
                let fits = match d {
                    Divisor::Value(v) => width(data, v) == Some(w),
                    Divisor::Number(k) => k != 0,
                };
                let Some(signed) = fits.then(|| round_kind(data, w, inside, enter, leave, d)).flatten() else { continue };
                return Some(Steps { block: b, stay, enter, leave, d, rounds, signed });
            }
        }
    }
    None
}

/// `v` and the values pure operations compute it from. A signed step chooses
/// between `d` and `-d` before its loop.
fn sources(data: &Funcdata, v: VarnodeId) -> Vec<VarnodeId> {
    let mut found = vec![v];
    let mut at = 0;
    while at < found.len() && found.len() < 16 {
        if let Some(o) = def(data, found[at]).filter(|o| PURE.contains(&o.code())) {
            for v in (0..o.num_input()).filter_map(|i| o.get_in(i)) {
                if constant(data, v).is_none() && !found.contains(&v) {
                    found.push(v);
                }
            }
        }
        at += 1;
    }
    found
}

/// Is a round an unsigned step (`false`), a signed one (`true`) or neither?
fn round_kind(
    data: &Funcdata,
    w: i32,
    inside: (VarnodeId, VarnodeId),
    enter: (VarnodeId, VarnodeId),
    leave: (VarnodeId, VarnodeId),
    d: Divisor,
) -> Option<bool> {
    let shifted = Sum { r: 2, m: 1, ..Sum::default() };
    // Does the round leave `t + change` and shift in `bit`?
    let gives = |signs: Vec<(VarnodeId, bool)>, decide: &dyn Fn(OpCode, Sum, Sum) -> Option<bool>, change: Sum, bit: u64| {
        let case = Case { data, width: w, r: inside.0, q: inside.1, d, signs, decide, fuel: Cell::new(FUEL) };
        case.sum(leave.0) == Some(shifted.plus(change, 1, w))
            && case.sum(leave.1) == Some(Sum { q: 2, k: bit, ..Sum::default() })
    };
    let unsigned = [false, true].into_iter().all(|fits| {
        let decide = |code: OpCode, a: Sum, b: Sum| unsigned_fit(code, a, b, shifted, d.sum(), w).map(|when| when == fits);
        gives(Vec::new(), &decide, d.sum().times((fits as u64).wrapping_neg(), w), fits as u64)
    });
    if unsigned {
        return Some(false);
    }
    let signed = [false, true].into_iter().all(|x_negative| {
        [false, true].into_iter().all(|d_negative| {
            let mut signs = vec![(inside.0, x_negative), (enter.0, x_negative)];
            match d {
                Divisor::Value(v) => signs.push((v, d_negative)),
                Divisor::Number(k) if (k >> (8 * w - 1) != 0) != d_negative => return true,
                Divisor::Number(_) => {}
            }
            if let Some(x) = sign_source(data, enter.0, w) {
                signs.push((x, x_negative));
            }
            // What brings the remainder nearer to zero.
            let toward = d.sum().times(if x_negative == d_negative { u64::MAX } else { 1 }, w);
            let next = shifted.plus(toward, 1, w);
            [false, true].into_iter().all(|fits| {
                let decide = |code: OpCode, a: Sum, b: Sum| {
                    below_zero(code, a, b, next, w).map(|when| when == (fits == x_negative))
                };
                let change = if fits { toward } else { Sum::default() };
                gives(signs.clone(), &decide, change, (fits != (x_negative != d_negative)) as u64)
            })
        })
    });
    signed.then_some(true)
}

/// Whether a comparison is true when `t >= d` (`true`) or when `t < d` (`false`).
fn unsigned_fit(code: OpCode, a: Sum, b: Sum, t: Sum, d: Sum, w: i32) -> Option<bool> {
    // `below` is the largest value under a constant divisor.
    let below = d.as_number().map(|k| Sum::number(k.wrapping_sub(1) & mask(w)));
    match code {
        CPUI_INT_LESSEQUAL if (a, b) == (d, t) => Some(true),
        CPUI_INT_LESSEQUAL if a == t && Some(b) == below => Some(false),
        CPUI_INT_LESS if (a, b) == (t, d) => Some(false),
        CPUI_INT_LESS if Some(a) == below && b == t => Some(true),
        _ => None,
    }
}

/// Whether a comparison is true when `v` is negative (`true`) or when it is not.
fn below_zero(code: OpCode, a: Sum, b: Sum, v: Sum, w: i32) -> Option<bool> {
    let (zero, ones) = (Sum::default(), Sum::number(mask(w)));
    match code {
        CPUI_INT_SLESS if (a, b) == (v, zero) => Some(true),
        CPUI_INT_SLESSEQUAL if (a, b) == (v, ones) => Some(true),
        CPUI_INT_SLESSEQUAL if (a, b) == (zero, v) => Some(false),
        CPUI_INT_SLESS if (a, b) == (ones, v) => Some(false),
        _ => None,
    }
}

/// `x` when `v` is `x s>> (bits - 1)`.
fn sign_source(data: &Funcdata, v: VarnodeId, w: i32) -> Option<VarnodeId> {
    let o = def(data, copied(data, v)).filter(|o| o.code() == CPUI_INT_SRIGHT)?;
    (constant(data, o.get_in(1)?)? == 8 * w as u64 - 1).then(|| o.get_in(0))?
}

// ---------------------------------------------------------------------------
// The sequence
// ---------------------------------------------------------------------------

/// A complete division: its loops, its dividend and divisor, and the operations
/// that give the quotient (`false`) or the remainder (`true`).
struct Division {
    loops: Vec<(BlockId, i32)>,
    x: VarnodeId,
    /// How far right `x` is shifted to give the dividend.
    shift: u32,
    d: Divisor,
    width: i32,
    signed: bool,
    results: Vec<(OpId, bool)>,
    /// The last loop's remainder and quotient, when they need no correction.
    direct: Option<(VarnodeId, VarnodeId)>,
}

fn next_division(data: &Funcdata, mode: i32) -> Option<Division> {
    let steps: Vec<Steps> =
        (0..data.bblocks_get_size()).filter_map(|i| match_steps(data, data.bblocks_get_block(i))).collect();
    let mut chains = steps.iter().filter_map(|first| chain_from(data, &steps, first));
    chains.find(|c| mode == DIV_STEPS_ALWAYS || is_defined(data, c))
}

fn chain_from(data: &Funcdata, steps: &[Steps], first: &Steps) -> Option<Division> {
    let w = width(data, first.enter.0)?;
    let bits = 8 * w as u32;
    let mut chain = vec![first];
    let mut total = first.rounds;
    while total < bits {
        let last = chain.last()?.leave;
        let next = steps.iter().find(|s| {
            (copied(data, s.enter.0), copied(data, s.enter.1)) == last && s.d == first.d && s.signed == first.signed
        });
        let Some(next) = next else { break };
        chain.push(next);
        total += next.rounds;
    }
    let start = copied(data, first.enter.1);
    let x = if first.signed {
        (total == bits && sign_source(data, first.enter.0, w).map(|x| copied(data, x)) == Some(start)).then_some(start)?
    } else if constant(data, copied(data, first.enter.0)) != Some(0) || total > bits {
        return None;
    } else if total == bits {
        start
    } else {
        // DVINIT.BU and DVINIT.HU put the dividend at the top of the low word. The
        // zeros below it leave no other bits beside the quotient.
        let o = def(data, start).filter(|o| o.code() == CPUI_INT_LEFT)?;
        (constant(data, o.get_in(1)?)? == (bits - total) as u64).then_some(start)?
    };
    let shift = bits - total;
    let loops: Vec<_> = chain.iter().map(|s| (s.block, s.stay)).collect();
    let blocks: Vec<_> = chain.iter().map(|s| s.block).collect();
    let last = chain.last()?.leave;
    for &b in &blocks {
        for o in data.bb_ops(b) {
            let Some(out) = op(data, o)?.get_out() else { continue };
            if out != last.0 && out != last.1 && !stays_inside(data, &blocks, out, 0) {
                return None;
            }
        }
    }
    let mut division = Division { loops, x, shift, d: first.d, width: w, signed: first.signed, results: Vec::new(), direct: None };
    if first.signed {
        for v in [last.0, last.1] {
            corrections(data, &mut division, &blocks, last, v, 0)?;
        }
        if division.results.is_empty() {
            return None;
        }
    } else {
        division.direct = Some(last);
    }
    Some(division)
}

/// Is `v` read by nothing but the loops, directly or through pure operations?
fn stays_inside(data: &Funcdata, blocks: &[BlockId], v: VarnodeId, depth: u32) -> bool {
    uses(data, v).into_iter().all(|u| {
        op(data, u).is_some_and(|p| {
            p.get_parent().is_some_and(|b| blocks.contains(&b))
                || (depth < 8
                    && PURE.contains(&p.code())
                    && p.get_out().is_some_and(|out| {
                        !data.vbank().get(out).is_some_and(|n| n.is_persist() || n.is_addr_force())
                            && stays_inside(data, blocks, out, depth + 1)
                    }))
        })
    })
}

/// Follow what reads the uncorrected signed value `v` until every path has reached
/// the quotient or the remainder. None when another value depends on it.
fn corrections(
    data: &Funcdata,
    division: &mut Division,
    blocks: &[BlockId],
    last: (VarnodeId, VarnodeId),
    v: VarnodeId,
    depth: u32,
) -> Option<()> {
    for u in uses(data, v) {
        let p = op(data, u)?;
        if p.get_parent().is_some_and(|b| blocks.contains(&b)) || division.results.iter().any(|&(o, _)| o == u) {
            continue;
        }
        if depth == 16 || !PURE.contains(&p.code()) {
            return None;
        }
        let out = p.get_out()?;
        if width(data, out) == Some(division.width) {
            if let Some(remainder) = [false, true].into_iter().find(|&rem| is_result(data, division, last, out, rem)) {
                division.results.push((u, remainder));
                continue;
            }
        }
        if data.vbank().get(out)?.is_persist() || data.vbank().get(out)?.is_addr_force() {
            return None;
        }
        corrections(data, division, blocks, last, out, depth + 1)?;
    }
    Some(())
}

/// Is `v` the signed quotient or remainder for every sign of the operands, both
/// when the uncorrected remainder is `-|d|` and when it is not?
fn is_result(data: &Funcdata, division: &Division, last: (VarnodeId, VarnodeId), v: VarnodeId, remainder: bool) -> bool {
    let (w, d) = (division.width, division.d);
    (0..16u32).all(|bits| {
        let [x_negative, d_negative, whole, lowest] = [1, 2, 4, 8].map(|bit| bits & bit != 0);
        // `whole` is `r == -|d|`. `lowest` is the most negative divisor, its own
        // negation.
        if (whole && !x_negative) || (lowest && !(whole && d_negative)) {
            return true;
        }
        let mut signs = vec![(last.0, x_negative), (division.x, x_negative)];
        match d {
            Divisor::Value(v) => signs.push((v, d_negative)),
            Divisor::Number(k) if (k >> (8 * w - 1) != 0) != d_negative => return true,
            Divisor::Number(_) => {}
        }
        let decide = |code: OpCode, a: Sum, b: Sum| {
            let r = Sum { r: 1, ..Sum::default() };
            let difference = a.plus(b, u64::MAX, w);
            let is = |s: Sum| difference == s || difference == s.times(u64::MAX, w);
            let same = if is(r.plus(d.sum(), u64::MAX, w)) {
                whole && d_negative
            } else if is(r.plus(d.sum(), 1, w)) {
                whole && (!d_negative || lowest)
            } else {
                return None;
            };
            match code {
                CPUI_INT_EQUAL => Some(same),
                CPUI_INT_NOTEQUAL => Some(!same),
                _ => None,
            }
        };
        let case = Case { data, width: w, r: last.0, q: last.1, d, signs, decide: &decide, fuel: Cell::new(FUEL) };
        let expected = match (remainder, whole) {
            (true, true) => Sum::default(),
            (true, false) => Sum { r: 1, ..Sum::default() },
            // The quotient bits are complemented when the signs differ.
            (false, _) => Sum { q: 1, k: ((x_negative != d_negative) != whole) as u64, ..Sum::default() },
        };
        case.sum(v) == Some(expected)
    })
}

/// Does C define the division: is the divisor never zero, nor -1 when the dividend
/// may be the most negative word?
fn is_defined(data: &Funcdata, division: &Division) -> bool {
    let top = 8 * division.width - 1;
    let lowest = division.signed && data.vbank().get(division.x).is_none_or(|x| x.get_nz_mask() >> top & 1 != 0);
    let mut banned = [Some(0), lowest.then_some(mask(division.width))].into_iter().flatten();
    match division.d {
        Divisor::Number(k) => banned.all(|b| b != k),
        Divisor::Value(v) => banned.all(|b| ruled_out(data, division.loops[0].0, v, b)),
    }
}

/// Is some branch above `at` taken towards it only when `v` is not `value`?
fn ruled_out(data: &Funcdata, at: BlockId, v: VarnodeId, value: u64) -> bool {
    let graph = data.bblocks_ref();
    let mut above = Vec::new();
    let mut b = at;
    while let Some(p) = graph.block(b).get_immed_dom() {
        above.push(p);
        b = p;
    }
    (0..above.len()).any(|i| {
        let below = if i == 0 { at } else { above[i - 1] };
        let (block, parent) = (graph.block(below), graph.block(above[i]));
        if block.size_in() != 1 || parent.size_out() != 2 {
            return false;
        }
        let Some(branch) = data.bb_op_tail(above[i]).and_then(|o| op(data, o)) else { return false };
        let Some(condition) = branch.get_in(1).filter(|_| branch.code() == CPUI_CBRANCH) else { return false };
        eval(data, condition, &[(v, value)], &above[i..], 0).is_some_and(|outcome| {
            let on_true = (outcome != 0) != branch.is_boolean_flip();
            below != if on_true { parent.get_true_out() } else { parent.get_false_out() }
        })
    })
}

fn rewrite(data: &mut Funcdata, division: &Division) -> KunaResult<()> {
    let stale = || KunaError::lowlevel("divsteps: stale loop");
    let &(tail, _) = division.loops.last().ok_or_else(stale)?;
    let first = data
        .bb_ops(tail)
        .into_iter()
        .find(|&o| op(data, o).is_some_and(|p| p.code() != CPUI_MULTIEQUAL))
        .ok_or_else(stale)?;
    let mut x = division.x;
    if division.shift != 0 {
        let by = data.new_constant(4, division.shift as u64);
        x = insert(data, CPUI_INT_RIGHT, &[x, by], division.width, first)?.ok_or_else(stale)?;
    }
    let mut made = [None; 2];
    let mut result = |data: &mut Funcdata, remainder: bool| -> KunaResult<VarnodeId> {
        if let Some(v) = made[remainder as usize] {
            return Ok(v);
        }
        let d = match division.d {
            Divisor::Value(v) => v,
            Divisor::Number(k) => data.new_constant(division.width, k),
        };
        let code = match (division.signed, remainder) {
            (false, false) => CPUI_INT_DIV,
            (false, true) => CPUI_INT_REM,
            (true, false) => CPUI_INT_SDIV,
            (true, true) => CPUI_INT_SREM,
        };
        let v = insert(data, code, &[x, d], division.width, first)?.ok_or_else(stale)?;
        made[remainder as usize] = Some(v);
        Ok(v)
    };
    if let Some((r, q)) = division.direct {
        for (old, remainder) in [(r, true), (q, false)] {
            if uses(data, old).into_iter().any(|u| op(data, u).and_then(|p| p.get_parent()) != Some(tail)) {
                let new = result(data, remainder)?;
                data.total_replace(old, new)?;
            }
        }
    }
    for &(o, remainder) in &division.results {
        let new = result(data, remainder)?;
        while op(data, o).map_or(0, |p| p.num_input()) > 1 {
            data.op_remove_input(o, 1);
        }
        data.op_set_opcode_code(o, CPUI_COPY);
        data.op_set_input(o, new, 0)?;
    }
    for &(block, stay) in &division.loops {
        data.remove_branch(block, stay)?;
    }
    Ok(())
}
