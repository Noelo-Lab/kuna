//! (kuna `carmelc tasking`) Saturating arithmetic as the built-in functions of
//! TASKING's `ccarm`.
//!
//! `a2 = a2 + a1; a2 = lim(a2)` forms a 40-bit sum and limits it to 32 bits. The
//! p-code spells the limiter out, so portable C needs three statements and the
//! five-byte helpers for it. `ccarm` makes the same two instructions from
//! `_L_add_sat(a,b)`.
//!
//! This is a view of the printer: [`plan`] reads the final p-code and changes
//! nothing in it. The root of a limiter prints as the call. A statement that only
//! computes a part of it is left out, unless something else reads its value.
//!
//! The built-ins compute the exact sum or product only with the hardware `ecfg` at
//! zero, which the header of the dialect requires. An effect of the original's own
//! mode has terms in the p-code that no pattern here has, so it stays explicit.
//!
//! The compiler declares these functions itself. They are not recorded as calls
//! of the unit, whose declarations would clash with its own.

use std::collections::{BTreeMap, BTreeSet};

use kuna_num::opcodes::OpCode::{self, *};

use super::printc::{op_key, tokens, PrintC};
use super::printlanguage::{Atom, SyntaxHighlight, TagType};
use crate::architecture::Architecture;
use crate::context::{HighVariableId, OpId, VarnodeId};
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;
use crate::kuna_typequal::is_volatile;

const ACCUMULATOR: i32 = 5;
const LONG: i32 = 4;
const WORD: i32 = 2;

/// An argument, with the op that reads it in the p-code.
type Argument = (VarnodeId, OpId);
type Arguments = [Option<Argument>; 3];

#[derive(Debug, Clone, Copy)]
struct Call {
    name: &'static str,
    args: Arguments,
    /// The result is an operand of a larger expression, which reads it unsigned.
    unsigned: bool,
    /// All 40 bits of the limited value are read: the result with its sign extended.
    whole: bool,
}

/// What one function prints differently.
#[derive(Debug, Default)]
pub(super) struct Idioms {
    /// By the op that computes the limited value.
    calls: BTreeMap<OpId, Call>,
    absorbed: BTreeSet<OpId>,
    /// Variables that only absorbed statements set.
    unused: BTreeSet<HighVariableId>,
}

impl Idioms {
    pub(super) fn absorbs(&self, op: OpId) -> bool {
        self.absorbed.contains(&op)
    }

    pub(super) fn leaves_unused(&self, high: HighVariableId) -> bool {
        self.unused.contains(&high)
    }

    pub(super) fn is_call(&self, op: OpId) -> bool {
        self.calls.contains_key(&op)
    }
}

/// The saturating operations of `fd`.
pub(super) fn plan(fd: &Funcdata) -> Idioms {
    let mut idioms = Idioms::default();
    let mut parts = BTreeSet::new();
    let mut tree = Tree { fd, ops: Vec::new() };
    let mut reads = Reads::default();
    let is_or = |op: &OpId| fd.obank().get(*op).is_some_and(|o| o.code() == CPUI_INT_OR);
    for root in fd.obank().iter_alive().filter(is_or) {
        tree.ops.clear();
        let Some((name, args)) = tree.saturated(root) else { continue };
        let Some(unsigned) = printed_unchanged(fd, root, &tree.ops, &args, &mut reads) else { continue };
        let whole = fd.obank().get(root).and_then(|o| o.get_out()).is_some_and(|out| tree.size(out) == ACCUMULATOR);
        idioms.calls.insert(root, Call { name, args, unsigned, whole });
        parts.extend(tree.ops.iter().copied());
    }
    // An argument prints in the call, so its own statement stays.
    reads.clear();
    for &(vn, _) in idioms.calls.values().flat_map(|call| call.args.iter().flatten()) {
        // Each was read in full above.
        let _ = reads.expression(fd, vn, 0);
    }
    for op in reads.variables.iter().filter_map(|&vn| fd.vbank().get(vn)?.get_def()) {
        parts.remove(&op);
    }
    // What another op reads stays, and so does all that it is computed from.
    loop {
        let live: Vec<OpId> = parts.iter().copied().filter(|&op| !only_read_by(fd, op, &parts, &idioms.calls)).collect();
        if live.is_empty() {
            break;
        }
        for op in live {
            parts.remove(&op);
        }
    }
    let set = |vn| fd.vbank().get(vn).and_then(|v| v.get_def()).is_some_and(|op| parts.contains(&op));
    let outputs = parts.iter().filter_map(|&op| fd.obank().get(op)?.get_out());
    for high in outputs.filter_map(|out| fd.vbank().get(out)?.get_high()) {
        if fd.high_bank().get(high).is_some_and(|h| (0..h.num_instances()).all(|i| set(h.get_instance(i)))) {
            idioms.unused.insert(high);
        }
    }
    idioms.absorbed = parts;
    idioms
}

fn only_read_by(fd: &Funcdata, op: OpId, parts: &BTreeSet<OpId>, calls: &BTreeMap<OpId, Call>) -> bool {
    let out = fd.obank().get(op).and_then(|o| o.get_out()).and_then(|out| fd.vbank().get(out));
    out.is_some_and(|v| {
        !v.is_persist() && !v.is_addr_tied() && v.descend_iter().all(|reader| parts.contains(&reader) || calls.contains_key(&reader))
    })
}

/// The ops of one limiter, in the order they are matched.
struct Tree<'a> {
    fd: &'a Funcdata,
    ops: Vec<OpId>,
}

impl Tree<'_> {
    fn size(&self, vn: VarnodeId) -> i32 {
        self.fd.vbank().get(vn).map_or(0, |v| v.get_size())
    }

    fn constant(&self, vn: VarnodeId) -> Option<u64> {
        self.fd.vbank().get(vn).filter(|v| v.is_constant()).map(|v| v.get_offset())
    }

    /// The value that `vn` is a copy of.
    fn origin(&mut self, mut vn: VarnodeId) -> VarnodeId {
        while let Some(op) = self.fd.vbank().get(vn).and_then(|v| v.get_def()) {
            let Some(o) = self.fd.obank().get(op).filter(|o| matches!(o.code(), CPUI_COPY | CPUI_CAST)) else { break };
            let Some(from) = o.get_in(0).filter(|&from| self.size(from) == self.size(vn)) else { break };
            self.ops.push(op);
            vn = from;
        }
        vn
    }

    /// The inputs of the `code` that computes `vn`, and that op.
    fn op(&mut self, vn: VarnodeId, code: OpCode) -> Option<(OpId, VarnodeId, Option<VarnodeId>)> {
        let vn = self.origin(vn);
        let op = self.fd.vbank().get(vn)?.get_def()?;
        let o = self.fd.obank().get(op).filter(|o| o.code() == code)?;
        let inputs = (o.get_in(0)?, o.get_in(1));
        self.ops.push(op);
        Some((op, inputs.0, inputs.1))
    }

    fn unary(&mut self, vn: VarnodeId, code: OpCode) -> Option<VarnodeId> {
        Some(self.op(vn, code)?.1)
    }

    fn binary(&mut self, vn: VarnodeId, code: OpCode) -> Option<(VarnodeId, VarnodeId)> {
        let (_, a, b) = self.op(vn, code)?;
        Some((a, b?))
    }

    /// The other input of the commutative `code`, where one is `value`.
    fn beside(&mut self, vn: VarnodeId, code: OpCode, value: u64) -> Option<VarnodeId> {
        let (a, b) = self.binary(vn, code)?;
        if self.constant(b) == Some(value) { Some(a) } else { (self.constant(a) == Some(value)).then_some(b) }
    }

    fn same(&mut self, a: VarnodeId, b: VarnodeId) -> bool {
        self.origin(a) == self.origin(b)
    }

    /// Do two arguments have one value? Their copies are not part of the limiter.
    fn same_argument(&mut self, a: VarnodeId, b: VarnodeId) -> bool {
        let before = self.ops.len();
        let same = self.same(a, b);
        self.ops.truncate(before);
        same
    }

    /// `(v & ~m) | ((v >> 39 ^ 0x7fffffff) & m)` in 40 or 32 bits, or its upper word,
    /// where `m` is all ones if `v` does not fit in 32 bits: the call that gives it.
    fn saturated(&mut self, root: OpId) -> Option<(&'static str, Arguments)> {
        let o = self.fd.obank().get(root)?;
        let (out, a, b) = (o.get_out()?, o.get_in(0)?, o.get_in(1)?);
        let size = self.size(out);
        if !matches!(size, WORD | LONG | ACCUMULATOR) {
            return None;
        }
        let sum = match self.attempt(|t| t.limited(a, b, size)) {
            Some(sum) => sum,
            None => self.limited(b, a, size)?,
        };
        if size == WORD { self.word_source(sum) } else { self.long_source(sum) }
    }

    fn limited(&mut self, keep: VarnodeId, clip: VarnodeId, size: i32) -> Option<VarnodeId> {
        let word = size == WORD;
        let (a, b) = self.binary(keep, CPUI_INT_AND)?;
        let (value, mask) = match self.unary(b, CPUI_INT_NEGATE) {
            Some(mask) => (a, mask),
            None => (b, self.unary(a, CPUI_INT_NEGATE)?),
        };
        let (a, b) = self.binary(clip, CPUI_INT_AND)?;
        let bound = if self.same(b, mask) { a } else if self.same(a, mask) { b } else { return None };
        let (sum, below) = if size == ACCUMULATOR { (value, 0) } else { self.piece(value)? };
        if self.size(sum) != ACCUMULATOR || below != if word { 2 } else { 0 } {
            return None;
        }
        let sign = self.beside(bound, CPUI_INT_XOR, if word { 0x7fff } else { 0x7fff_ffff })?;
        let shifted = if size == ACCUMULATOR { sign } else { self.binary(sign, CPUI_SUBPIECE)?.0 };
        let (from, count) = self.binary(shifted, CPUI_INT_SRIGHT)?;
        let whole = self.size(shifted) == ACCUMULATOR && self.constant(count)? == 39 && self.same(from, sum);
        (whole && self.overflows(mask, sum)?).then_some(sum)
    }

    /// Is `mask` all ones where `sum` does not fit in 32 bits, and else zero?
    fn overflows(&mut self, mask: VarnodeId, sum: VarnodeId) -> Option<bool> {
        // Any piece of a mask is one.
        let mask = self.piece(mask).map_or(mask, |(whole, _)| whole);
        let extended = match self.unary(mask, CPUI_INT_2COMP) {
            Some(extended) => extended,
            None => {
                let ones = kuna_base::address::calc_mask(self.size(mask));
                self.beside(mask, CPUI_INT_MULT, ones)?
            }
        };
        let flag = self.unary(extended, CPUI_INT_ZEXT)?;
        let (a, b) = match self.binary(flag, CPUI_INT_NOTEQUAL) {
            Some(pair) => pair,
            None => {
                let equal = self.unary(flag, CPUI_BOOL_NEGATE)?;
                self.binary(equal, CPUI_INT_EQUAL)?
            }
        };
        let extended = if self.same(b, sum) { a } else if self.same(a, sum) { b } else { return None };
        let low = self.unary(extended, CPUI_INT_SEXT)?;
        let (whole, offset) = self.binary(low, CPUI_SUBPIECE)?;
        Some(self.size(low) == LONG && self.constant(offset)? == 0 && self.same(whole, sum))
    }

    /// The value of `size` bytes that `vn` extends with its sign.
    fn extended(&mut self, vn: VarnodeId, size: i32) -> Option<Argument> {
        let (op, from, _) = self.op(vn, CPUI_INT_SEXT)?;
        (self.size(from) == size).then_some((from, op))
    }

    /// The value that `vn` is a piece of, and how many bytes lie below the piece:
    /// `SUB(x, n)`, or `SUB(x >> 8*m, n)` where the piece ends within `x`.
    fn piece(&mut self, vn: VarnodeId) -> Option<(VarnodeId, u64)> {
        let size = self.size(vn);
        let (from, offset) = self.binary(vn, CPUI_SUBPIECE)?;
        let offset = self.constant(offset)?;
        let shifted = self.attempt(|t| {
            let (whole, count) = t.binary(from, CPUI_INT_RIGHT)?;
            let count = t.constant(count)?;
            let below = offset + count / 8;
            (count % 8 == 0 && below + size as u64 <= t.size(whole) as u64).then_some((whole, below))
        });
        Some(shifted.unwrap_or((from, offset)))
    }

    /// The factors of a product of two words.
    fn product(&mut self, vn: VarnodeId) -> Option<[Argument; 2]> {
        let (a, b) = self.binary(vn, CPUI_INT_MULT)?;
        Some([self.extended(a, WORD)?, self.extended(b, WORD)?])
    }

    fn sum(&mut self, vn: VarnodeId, size: i32) -> Option<[Argument; 2]> {
        let (a, b) = self.binary(vn, CPUI_INT_ADD)?;
        Some([self.extended(a, size)?, self.extended(b, size)?])
    }

    fn difference(&mut self, vn: VarnodeId, size: i32) -> Option<[Argument; 2]> {
        let (a, b) = self.binary(vn, CPUI_INT_SUB)?;
        Some([self.extended(a, size)?, self.extended(b, size)?])
    }

    /// Match `f` whole or not at all: a failed attempt leaves no ops behind.
    fn attempt<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let before = self.ops.len();
        let found = f(self);
        if found.is_none() {
            self.ops.truncate(before);
        }
        found
    }

    fn long_source(&mut self, sum: VarnodeId) -> Option<(&'static str, Arguments)> {
        if let Some([a, b]) = self.attempt(|t| t.sum(sum, LONG)) {
            return Some(("_L_add_sat", [Some(a), Some(b), None]));
        }
        if let Some([a, b]) = self.attempt(|t| t.difference(sum, LONG)) {
            return Some(("_L_sub_sat", [Some(a), Some(b), None]));
        }
        self.attempt(|t| {
            // The compiler doubles a product by adding it twice.
            let (inner, last) = t.binary(sum, CPUI_INT_ADD)?;
            let (start, first) = t.binary(inner, CPUI_INT_ADD)?;
            let start = t.extended(start, LONG)?;
            let ([a, b], [c, d]) = (t.product(first)?, t.product(last)?);
            (t.same_argument(a.0, c.0) && t.same_argument(b.0, d.0)).then_some(("_L_mac_sat", [Some(start), Some(a), Some(b)]))
        })
    }

    fn word_source(&mut self, sum: VarnodeId) -> Option<(&'static str, Arguments)> {
        if let Some(call) = self.attempt(|t| {
            let high = t.scaled(sum, 16)?;
            if let Some([a, b]) = t.attempt(|t| t.sum(high, WORD)) {
                return Some(("_add_sat", [Some(a), Some(b), None]));
            }
            t.difference(high, WORD).map(|[a, b]| ("_sub_sat", [Some(a), Some(b), None]))
        }) {
            return Some(call);
        }
        if let Some(call) = self.attempt(|t| {
            let half = t.scaled(sum, 1)?;
            let product = t.beside(half, CPUI_INT_ADD, 0x4000)?;
            t.product(product).map(|[a, b]| ("_mult_r", [Some(a), Some(b), None]))
        }) {
            return Some(call);
        }
        self.attempt(|t| {
            let value = t.beside(sum, CPUI_INT_ADD, 0x8000)?;
            Some(("_round", [Some(t.extended(value, LONG)?), None, None]))
        })
    }

    /// `x` where `vn` is `x << bits`.
    fn scaled(&mut self, vn: VarnodeId, bits: u32) -> Option<VarnodeId> {
        if let Some(from) = self.attempt(|t| t.beside(vn, CPUI_INT_MULT, 1 << bits)) {
            return Some(from);
        }
        let (from, count) = self.binary(vn, CPUI_INT_LEFT)?;
        (self.constant(count)? == u64::from(bits)).then_some(from)
    }
}

/// What the arguments of one call read.
#[derive(Default)]
struct Reads {
    variables: Vec<VarnodeId>,
    /// The ops that print inside an argument.
    ops: Vec<OpId>,
    /// Whether one of them loads through a pointer.
    loads: bool,
}

impl Reads {
    fn clear(&mut self) {
        self.variables.clear();
        self.ops.clear();
        self.loads = false;
    }

    /// Add the expression of `vn`. None if the number or the order of its reads
    /// counts, as for a volatile place or a call.
    fn expression(&mut self, fd: &Funcdata, vn: VarnodeId, depth: u32) -> Option<()> {
        let v = fd.vbank().get(vn)?;
        // An annotation names the place of a volatile access.
        if v.is_volatile() {
            return None;
        }
        if v.is_constant() || v.is_annotation() {
            return Some(());
        }
        if !v.is_implied() {
            self.variables.push(vn);
            return Some(());
        }
        let op = v.get_def()?;
        let o = fd.obank().get(op)?;
        if depth == 16 || o.is_call() || o.is_marker() {
            return None;
        }
        if o.code() == CPUI_LOAD {
            if fd.vn_type_def_facing(o.get_in(1)?).get_ptr_to().is_some_and(|pointee| is_volatile(&pointee)) {
                return None;
            }
            self.loads = true;
        }
        self.ops.push(op);
        (0..o.num_input()).filter_map(|i| o.get_in(i)).try_for_each(|input| self.expression(fd, input, depth + 1))
    }

    /// Could an assignment to `high` change what is read?
    fn changed_by(&self, fd: &Funcdata, high: HighVariableId) -> bool {
        let places = |high: HighVariableId| {
            let instances = fd.high_bank().get(high).into_iter().flat_map(|h| (0..h.num_instances()).map(|i| h.get_instance(i)));
            instances.filter_map(|vn| fd.vbank().get(vn)).filter(|v| v.is_persist() || v.is_addr_tied())
        };
        if self.loads && places(high).next().is_some() {
            return true;
        }
        self.variables.iter().filter_map(|&vn| fd.vbank().get(vn)?.get_high()).any(|read| {
            read == high || places(high).any(|to| places(read).any(|from| from.intersects(to)))
        })
    }
}

/// Do the arguments still have their values where `root` prints? They were read
/// where the first part of the limiter or of an argument stands. Gives whether the
/// call needs its unsigned type spelled there, or None when a value could have changed.
fn printed_unchanged(fd: &Funcdata, root: OpId, parts: &[OpId], args: &Arguments, reads: &mut Reads) -> Option<bool> {
    let get = |op: OpId| fd.obank().get(op);
    let implied = |op: OpId| get(op).and_then(|o| o.get_out()).and_then(|out| fd.vbank().get(out)).is_some_and(|v| v.is_implied());
    let block = get(root)?.get_parent()?;
    let mut end = root;
    while implied(end) {
        let mut readers = fd.vbank().get(get(end)?.get_out()?)?.descend_iter();
        end = readers.next()?;
        if readers.next().is_some() || get(end)?.get_parent() != Some(block) {
            return None;
        }
    }
    reads.clear();
    for &(vn, _) in args.iter().flatten() {
        reads.expression(fd, vn, 0)?;
    }
    let mut start = root;
    for &op in parts.iter().chain(&reads.ops) {
        if get(op)?.get_parent() != Some(block) {
            return None;
        }
        if get(op)?.get_seq_num().get_order() < get(start)?.get_seq_num().get_order() {
            start = op;
        }
    }
    let mut at = Some(start);
    while let Some(op) = at.filter(|&op| op != end) {
        let o = get(op)?;
        if o.is_call() || o.is_marker() || o.is_branch() || matches!(o.code(), CPUI_STORE | CPUI_CALLOTHER | CPUI_RETURN) {
            return None;
        }
        let written = o.get_out().and_then(|out| fd.vbank().get(out)).filter(|v| !v.is_implied()).and_then(|v| v.get_high());
        // A copy of a variable to itself changes nothing.
        let source = o.get_in(0).filter(|_| o.code() == CPUI_COPY).and_then(|from| fd.vbank().get(from)?.get_high());
        if written.is_some_and(|high| source != Some(high) && reads.changed_by(fd, high)) {
            return None;
        }
        at = fd.bb_op_next(op);
    }
    at?;
    let reader = fd.vbank().get(get(root)?.get_out()?).filter(|v| v.is_implied()).and_then(|v| v.descend_iter().next());
    let converts = reader.and_then(get).is_some_and(|o| !matches!(o.code(), CPUI_COPY | CPUI_CAST | CPUI_STORE));
    let signed = fd.vn_type_def_facing(get(root)?.get_out()?).get_metatype() == type_metatype::TYPE_INT;
    Some(converts && !signed)
}

impl PrintC {
    /// Print `op` as the call it is the root of, if it is one.
    pub(super) fn push_tasking_call(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        let Some(&Call { name, args, unsigned, whole }) = self.tasking_idioms.calls.get(&op) else { return false };
        if whole {
            self.wide_open(op, "SEXT45", ACCUMULATOR, 1);
        }
        let cast = (unsigned && !whole).then(|| fd.obank().get(op)?.get_out().map(|out| fd.vn_type_def_facing(out))).flatten();
        if let Some(ty) = &cast {
            self.push_cast_open(ty, op);
        }
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::with_op(name, TagType::OpToken, SyntaxHighlight::funcname_color, op_key(op)));
        for _ in 1..args.iter().flatten().count() {
            self.push_op(&tokens::COMMA, Some(op_key(op)));
        }
        for (vn, reader) in args.into_iter().flatten() {
            self.push_vn_ir(fd, arch, vn, reader);
        }
        if let Some(ty) = &cast {
            self.push_cast_close(ty);
        }
        true
    }
}
