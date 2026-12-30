//! Two instruction sequences LLVM writes for one Hexagon floating operation.
//!
//! Version 67 multiplies doubles in parts, `a * b` being
//!
//! ```text
//!     x = dfmpyfix(a, b);  y = dfmpyfix(b, a);
//!     p = dfmpyll(x, y);  p += dfmpylh(x, y);  p += dfmpylh(y, x);
//!     p += dfmpyhh(x, y);
//! ```
//!
//! and every version divides floats by refining an estimate, `a / b` being
//!
//! ```text
//!     r, e = sfrecipa(a, b);  d = sffixupd(a, b);  n = sffixupn(a, b);
//!     r += (1 - d * r) * r;
//!     q = (n & 0x80000000) + n * r;
//!     r += (1 - d * r) * r;
//!     q += (n - d * q) * r;
//!     q = (q + (n - d * q) * r) scaled by e;
//! ```
//!
//! The partial operations have no p-code of their own. Each whole sequence is one
//! IEEE operation in every rounding mode: the scaling the first operations do and
//! the last one undoes keeps the intermediate values in range. Nothing shorter is
//! rewritten. The faster division `-ffast-math` permits is not correctly rounded
//! and keeps its operations, as does a sequence with an intermediate value read
//! elsewhere or with a scale from another `sfrecipa`.

use kuna_base::types::{int4, uint4};
use kuna_num::opcodes::OpCode::{self, *};

use crate::action::{ActionGroupList, Rule};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::op::PcodeOp;

/// The partial operations, in the order of [`Part`].
pub const USEROP_NAMES: [&[u8]; 9] = [
    b"dfmpyfix",
    b"dfmpyll",
    b"dfmpylh",
    b"dfmpyhh",
    b"reciprocal",
    b"reciprocalAdjust",
    b"sffixupn",
    b"sffixupd",
    b"multiplyAddScale",
];

#[derive(Clone, Copy)]
enum Part {
    Fix,
    LowLow,
    LowHigh,
    HighHigh,
    Reciprocal,
    Exponent,
    Numerator,
    Denominator,
    Scale,
}

const ONE: u64 = 0x3f80_0000;
const SIGN: u64 = 0x8000_0000;

/// Rewrite the last operation of either sequence (see the module docs).
pub struct RuleHexFloat {
    group: String,
}

impl RuleHexFloat {
    pub fn new(group: &str) -> RuleHexFloat {
        RuleHexFloat { group: group.to_string() }
    }
}

impl Rule for RuleHexFloat {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![CPUI_CALLOTHER]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        grouplist.contains(&self.group).then(|| Box::new(RuleHexFloat::new(&self.group)) as Box<dyn Rule>)
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if data.get_arch().hexagon_float_userops.is_empty() {
            return 0;
        }
        let mut matcher = Matcher { data, parts: Vec::new() };
        let found = matcher
            .product(op)
            .map(|operands| (CPUI_FLOAT_MULT, operands))
            .or_else(|| {
                matcher.parts.clear();
                matcher.quotient(op).map(|operands| (CPUI_FLOAT_DIV, operands))
            });
        let Some((code, (a, b))) = found else { return 0 };
        let parts = matcher.parts;
        if !private(data, op, &parts) {
            return 0;
        }
        while data.obank().get(op).map_or(0, |o| o.num_input()) > 2 {
            data.op_remove_input(op, 2);
        }
        data.op_set_opcode_code(op, code);
        if data.op_set_input(op, a, 0).is_err() || data.op_set_input(op, b, 1).is_err() {
            return 0;
        }
        // A named operation is kept even when nothing reads it.
        loop {
            let unread = parts.iter().copied().find(|&p| {
                data.obank().get(p).filter(|o| !o.is_dead()).and_then(|o| o.get_out()).is_some_and(|out| {
                    data.vbank().get(out).is_some_and(|v| v.descend_iter().next().is_none())
                })
            });
            let Some(p) = unread else { break };
            data.op_destroy(p);
        }
        1
    }
}

/// Is every value of `parts` read only by `parts` and `last`?
fn private(data: &Funcdata, last: OpId, parts: &[OpId]) -> bool {
    parts.iter().all(|&p| {
        data.obank().get(p).and_then(|o| o.get_out()).and_then(|out| data.vbank().get(out)).is_some_and(|v| {
            !v.is_persist() && !v.is_addr_force() && v.descend_iter().all(|u| u == last || parts.contains(&u))
        })
    })
}

/// Follows a sequence backwards and collects the operations it is made of.
struct Matcher<'a> {
    data: &'a Funcdata,
    parts: Vec<OpId>,
}

impl<'a> Matcher<'a> {
    fn inputs(&self, op: OpId, part: Part) -> Option<&'a PcodeOp> {
        let o = self.data.obank().get(op)?;
        let id = self.data.vbank().get(o.get_in(0)?)?;
        let wanted = *self.data.get_arch().hexagon_float_userops.get(part as usize)?;
        (o.code() == CPUI_CALLOTHER && id.is_constant() && id.get_offset() as uint4 == wanted).then_some(o)
    }

    /// The operation that defines `v`, past copies.
    fn def(&mut self, mut v: VarnodeId) -> Option<OpId> {
        loop {
            let op = self.data.vbank().get(v)?.get_def()?;
            if !self.parts.contains(&op) {
                self.parts.push(op);
            }
            let o = self.data.obank().get(op)?;
            if o.code() != CPUI_COPY {
                return Some(op);
            }
            v = o.get_in(0)?;
        }
    }

    /// The operands of the named operation `part` that defines `v`.
    fn named(&mut self, v: VarnodeId, part: Part) -> Option<&'a PcodeOp> {
        let op = self.def(v)?;
        self.inputs(op, part)
    }

    /// `v` past the copies that define it.
    fn source(&self, mut v: VarnodeId) -> VarnodeId {
        while let Some(from) = self.data.vbank().get(v).and_then(|n| n.get_def()).and_then(|d| {
            let o = self.data.obank().get(d)?;
            (o.code() == CPUI_COPY).then(|| o.get_in(0))?
        }) {
            v = from;
        }
        v
    }

    /// Are `a` and `b` one value?
    fn same(&self, a: VarnodeId, b: VarnodeId) -> bool {
        self.same_to(a, b, 3)
    }

    /// Each instruction joins its own copy of a register pair, so two values are
    /// also one when the same operations, at most `depth` deep, give both.
    fn same_to(&self, a: VarnodeId, b: VarnodeId, depth: u32) -> bool {
        let (a, b) = (self.source(a), self.source(b));
        if a == b {
            return true;
        }
        let (Some(x), Some(y)) = (self.data.vbank().get(a), self.data.vbank().get(b)) else { return false };
        if x.get_size() != y.get_size() {
            return false;
        }
        if x.is_constant() || y.is_constant() {
            return x.is_constant() && y.is_constant() && x.get_offset() == y.get_offset();
        }
        let made = |v: &crate::varnode::Varnode| v.get_def().and_then(|d| self.data.obank().get(d));
        let (Some(x), Some(y)) = (made(x), made(y)) else { return false };
        depth != 0
            && x.code() == y.code()
            && matches!(x.code(), CPUI_PIECE | CPUI_SUBPIECE | CPUI_INT_ZEXT | CPUI_INT_LEFT | CPUI_INT_OR | CPUI_INT_AND)
            && x.num_input() == y.num_input()
            && (0..x.num_input()).all(|i| match (x.get_in(i), y.get_in(i)) {
                (Some(p), Some(q)) => self.same_to(p, q, depth - 1),
                _ => false,
            })
    }

    /// Are the inputs of `o` from slot `first` the values `wanted`?
    fn reads(&self, o: &PcodeOp, first: i32, wanted: &[VarnodeId]) -> bool {
        o.num_input() == first + wanted.len() as i32
            && wanted.iter().enumerate().all(|(i, &w)| o.get_in(first + i as i32).is_some_and(|v| self.same(v, w)))
    }

    fn is_number(&self, v: VarnodeId, k: u64) -> bool {
        self.data.vbank().get(self.source(v)).is_some_and(|n| n.is_constant() && n.get_offset() == k)
    }

    fn product(&mut self, op: OpId) -> Option<(VarnodeId, VarnodeId)> {
        let last = self.inputs(op, Part::HighHigh)?;
        let (x, y) = (last.get_in(2)?, last.get_in(3)?);
        let second = self.named(last.get_in(1)?, Part::LowHigh)?;
        let first = self.named(second.get_in(1)?, Part::LowHigh)?;
        let low = self.named(first.get_in(1)?, Part::LowLow)?;
        // Both middle products are added, in either order.
        let middle = (self.reads(first, 2, &[x, y]) && self.reads(second, 2, &[y, x]))
            || (self.reads(first, 2, &[y, x]) && self.reads(second, 2, &[x, y]));
        if !middle || !self.reads(low, 1, &[x, y]) {
            return None;
        }
        let left = self.named(x, Part::Fix)?;
        let (a, b) = (left.get_in(1)?, left.get_in(2)?);
        let right = self.named(y, Part::Fix)?;
        (self.reads(right, 1, &[b, a]) && self.width(op, 8)).then_some((a, b))
    }

    fn quotient(&mut self, op: OpId) -> Option<(VarnodeId, VarnodeId)> {
        // q2 + e2 * r2, scaled.
        let last = self.inputs(op, Part::Scale).filter(|o| o.num_input() == 5 && self.width(op, 4))?;
        let (q2, e2, r2) = (last.get_in(1)?, last.get_in(2)?, last.get_in(3)?);
        let scale = self.named(last.get_in(4)?, Part::Exponent)?;
        let (a, b) = (scale.get_in(1)?, scale.get_in(2)?);
        // e2 = n - q2 * d, with n and d fixed up from the same operands.
        let (n, d) = self.residue(e2, q2)?;
        for (v, part) in [(n, Part::Numerator), (d, Part::Denominator)] {
            let o = self.named(v, part)?;
            if !self.reads(o, 1, &[a, b]) {
                return None;
            }
        }
        // q2 = q1 + (n - d * q1) * r2
        let (q1, r) = self.refined(q2, n, d, false)?;
        // r2 = r1 + (1 - d * r1) * r1, twice from the estimate.
        let (r1, _) = self.refined(r2, n, d, true)?;
        let (r0, _) = self.refined(r1, n, d, true)?;
        let estimate = self.named(r0, Part::Reciprocal)?;
        // q1 = (n & sign) + n * r1
        let sum = self.def(q1)?;
        let first = self.operands(sum, CPUI_FLOAT_ADD)?;
        let started = [(first.0, first.1), (first.1, first.0)].into_iter().any(|(zero, main)| {
            self.is_product(main, n, r1) && self.is_signed_zero(zero, n)
        });
        if !started || !self.same(r, r2) || !self.reads(estimate, 1, &[a, b]) {
            return None;
        }
        // Collect the two operands of q1 as parts.
        self.def(first.0)?;
        self.def(first.1)?;
        Some((a, b))
    }

    fn width(&self, op: OpId, bytes: i32) -> bool {
        let out = self.data.obank().get(op).and_then(|o| o.get_out());
        out.and_then(|v| self.data.vbank().get(v)).is_some_and(|v| v.get_size() == bytes)
    }

    fn operands(&self, op: OpId, code: OpCode) -> Option<(VarnodeId, VarnodeId)> {
        let o = self.data.obank().get(op).filter(|o| o.code() == code)?;
        Some((o.get_in(0)?, o.get_in(1)?))
    }

    /// `(n, d)` when `v` is `n - q * d`.
    fn residue(&mut self, v: VarnodeId, q: VarnodeId) -> Option<(VarnodeId, VarnodeId)> {
        let op = self.def(v)?;
        let (n, product) = self.operands(op, CPUI_FLOAT_SUB)?;
        let op = self.def(product)?;
        let (a, b) = self.operands(op, CPUI_FLOAT_MULT)?;
        if self.same(a, q) {
            Some((n, b))
        } else {
            self.same(b, q).then_some((n, a))
        }
    }

    /// `(from, by)` when `v` is `from + (target - d * from) * by`. The target is
    /// `n` for a quotient; for a reciprocal it is one, and `by` is `from`.
    fn refined(&mut self, v: VarnodeId, n: VarnodeId, d: VarnodeId, reciprocal: bool) -> Option<(VarnodeId, VarnodeId)> {
        let op = self.def(v)?;
        let (left, right) = self.operands(op, CPUI_FLOAT_ADD)?;
        for (from, change) in [(left, right), (right, left)] {
            let mark = self.parts.len();
            let Some(op) = self.def(change) else { continue };
            let Some((x, y)) = self.operands(op, CPUI_FLOAT_MULT) else {
                self.parts.truncate(mark);
                continue;
            };
            for (error, by) in [(x, y), (y, x)] {
                let inner = self.parts.len();
                if let Some((target, divisor)) = self.residue(error, from) {
                    let wanted = if reciprocal {
                        self.is_number(target, ONE) && self.same(by, from)
                    } else {
                        self.same(target, n)
                    };
                    if wanted && self.same(divisor, d) {
                        return Some((from, by));
                    }
                }
                self.parts.truncate(inner);
            }
            self.parts.truncate(mark);
        }
        None
    }

    fn is_product(&self, v: VarnodeId, a: VarnodeId, b: VarnodeId) -> bool {
        let Some(op) = self.data.vbank().get(self.source(v)).and_then(|n| n.get_def()) else { return false };
        self.operands(op, CPUI_FLOAT_MULT)
            .is_some_and(|(x, y)| (self.same(x, a) && self.same(y, b)) || (self.same(x, b) && self.same(y, a)))
    }

    /// Is `v` the zero with the sign of `n`?
    fn is_signed_zero(&self, v: VarnodeId, n: VarnodeId) -> bool {
        let Some(op) = self.data.vbank().get(self.source(v)).and_then(|n| n.get_def()) else { return false };
        self.operands(op, CPUI_INT_AND).is_some_and(|(x, mask)| self.same(x, n) && self.is_number(mask, SIGN))
    }
}
