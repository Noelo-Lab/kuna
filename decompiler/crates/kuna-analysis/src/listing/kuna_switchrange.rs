//! (kuna) `switchrange` — the bound of a jump table whose index the code
//! builds out of comparisons, with no range check in front of it.
//!
//! # The gap
//!
//! A compiler omits the range check when its own analysis shows the index
//! cannot leave the table. MSVC `/O2` and clang 21 do it for a 3x3 region
//! code built from four float comparisons:
//!
//! ```text
//! xor ecx,ecx; mov edx,3; comiss xmm0,xmm2; cmovae ecx,edx   ; 0 or 3
//! xor eax,eax; comiss xmm1,xmm2; setae al; add ecx,eax       ; + 0 or 1
//! ...                                                        ; 0..8
//! mov eax,[rdx+rcx*4+rvas]; add rax,rdx; jmp rax
//! ```
//!
//! [`super::kuna_switchtable`] finds the table but no range check and no mask,
//! so it reads nothing, and every call the nine case bodies make is missing.
//!
//! # The rule
//!
//! Where the read finds no bound at all, the table-address sum's index is
//! evaluated over intervals ([`range_limit`]), forward along the straight run
//! that falls into the jump. The run starts at the first instruction a decoded
//! branch enters (a `cmov`'s skip to its own end is no such branch), or that
//! nothing decoded falls into, and every register is unknown there. Constants,
//! comparison results (`0..=1`), and arithmetic on them give intervals: a
//! `cmov` is the hull of its two outcomes, `sbb eax,-1` wraps to
//! `eax + 1 - CF`, and a mask bounds whatever it is applied to. An interval
//! narrower than [`SET_WIDTH`] lists its values, and one instruction's
//! arithmetic is followed as a multiple of one register plus a constant, so
//! `lea eax,[rax+rax+2]` of a comparison result is 2 or 4. A load, an unknown
//! register or the width of a register gives no bound: tar's token byte indexes
//! a table that the next one follows directly, which is the read past the end
//! the module header of `switchtable` warns about. The table is read when the
//! index is a whole number of entries from 0 to its largest value and every one
//! of those entries is code; the cases are the entries the index's values
//! select, so the padding clang points an unselected entry at is not one.

use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::Translate;

use super::kuna_switchflow::Entry;
use super::kuna_switchtable::{
    falls_through, is_constant, key_of, keys_overlap, leaves_registers_unknown, previous, survives, Key, MAX_TRACKED,
    MIN_ENTRIES,
};
use super::xrefs::{decode, FullCapture, FullOp};

/// How far up the straight run the evaluation starts.
const MAX_RANGE_INSNS: usize = 64;

/// The values of a `size`-byte varnode: `lo..=hi` taken modulo `2^(8 size)`,
/// with `lo` reduced and fewer values than the register holds. `hi` may pass the
/// modulus, which is a run that wraps through zero. A span narrower than
/// [`SET_WIDTH`] values also says which of them it takes: bit `i` of `bits` is
/// `lo + i`, so `lea eax,[rax+rax+2]` of a `0..=1` takes 2 and 4 but not 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    lo: i128,
    hi: i128,
    bits: u64,
}

/// How many values a span lists one by one.
const SET_WIDTH: i128 = 64;

fn modulus(size: u32) -> i128 {
    1i128 << (8 * size.clamp(1, 8))
}

/// Every value of a span `width + 1` wide.
fn dense(width: i128) -> u64 {
    if width >= SET_WIDTH - 1 {
        u64::MAX
    } else {
        (1u64 << (width + 1)) - 1
    }
}

impl Span {
    /// Every value from `lo` to `hi`.
    fn new(lo: i128, hi: i128, size: u32) -> Option<Span> {
        if hi < lo {
            return None;
        }
        Span::with(lo, hi, dense(hi - lo), size)
    }

    /// The values `bits` lists from `lo` (all of `lo..=hi` when wider than
    /// [`SET_WIDTH`]).
    fn with(lo: i128, hi: i128, bits: u64, size: u32) -> Option<Span> {
        let m = modulus(size);
        let (lo, hi, bits) = if hi - lo < SET_WIDTH {
            let bits = bits & dense(hi - lo);
            let skip = i128::from(bits.trailing_zeros());
            if skip >= SET_WIDTH {
                return None;
            }
            let bits = bits >> skip;
            (lo + skip, lo + skip + i128::from(63 - bits.leading_zeros()), bits)
        } else {
            (lo, hi, u64::MAX)
        };
        // Every value of the register is no bound.
        if hi < lo || hi - lo >= m - 1 {
            return None;
        }
        let base = lo.rem_euclid(m);
        Some(Span { lo: base, hi: base + (hi - lo), bits })
    }

    fn exact(c: u64, size: u32) -> Option<Span> {
        Span::new(i128::from(c), i128::from(c), size)
    }

    /// The span with no wrap, as unsigned values of `size` bytes.
    fn plain(self, size: u32) -> Option<Span> {
        (self.hi < modulus(size)).then_some(self)
    }

    /// The values one by one, when the span lists them.
    fn values(self) -> Option<Vec<i128>> {
        (self.hi - self.lo < SET_WIDTH)
            .then(|| (0..SET_WIDTH).filter(|&i| self.bits >> i & 1 == 1).map(|i| self.lo + i).collect())
    }

    fn hull(self, other: Span, size: u32) -> Option<Span> {
        let (a, b) = (self.plain(size)?, other.plain(size)?);
        let (lo, hi) = (a.lo.min(b.lo), a.hi.max(b.hi));
        if hi - lo >= SET_WIDTH {
            return Span::new(lo, hi, size);
        }
        Span::with(lo, hi, a.bits << (a.lo - lo) | b.bits << (b.lo - lo), size)
    }

    /// `self + other`, value by value while both list theirs.
    fn add(self, other: Span, size: u32) -> Option<Span> {
        let (lo, hi) = (self.lo + other.lo, self.hi + other.hi);
        if hi - lo >= SET_WIDTH {
            return Span::new(lo, hi, size);
        }
        let mut bits = 0u64;
        for j in 0..=other.hi - other.lo {
            if other.bits >> j & 1 == 1 {
                bits |= self.bits << j;
            }
        }
        Span::with(lo, hi, bits, size)
    }

    /// `-self`.
    fn negated(self, size: u32) -> Option<Span> {
        let width = self.hi - self.lo;
        if width >= SET_WIDTH {
            return Span::new(-self.hi, -self.lo, size);
        }
        let bits = (0..=width).filter(|&i| self.bits >> i & 1 == 1).fold(0u64, |b, i| b | 1 << (width - i));
        Span::with(-self.hi, -self.lo, bits, size)
    }

    /// `self * c` for a constant `c >= 0`.
    fn scaled(self, c: i128, size: u32) -> Option<Span> {
        let (lo, hi) = (self.lo.checked_mul(c)?, self.hi.checked_mul(c)?);
        if hi - lo >= SET_WIDTH || self.hi - self.lo >= SET_WIDTH {
            return Span::new(lo, hi, size);
        }
        let bits = (0..=self.hi - self.lo).filter(|&i| self.bits >> i & 1 == 1).fold(0u64, |b, i| b | 1 << (i * c));
        Span::with(lo, hi, bits, size)
    }
}

/// The span of `values`, each reduced to `size` bytes.
fn span_of(values: impl Iterator<Item = i128>, size: u32) -> Option<Span> {
    let m = modulus(size);
    let values: Vec<i128> = values.map(|v| v.rem_euclid(m)).collect();
    let (lo, hi) = (*values.iter().min()?, *values.iter().max()?);
    if hi - lo >= SET_WIDTH {
        return Span::new(lo, hi, size);
    }
    Span::with(lo, hi, values.iter().fold(0u64, |b, v| b | 1 << (v - lo)), size)
}

/// `f` over every pair of values, while there are few enough of them.
fn pairwise(a: Span, b: Span, size: u32, f: fn(i128, i128) -> i128) -> Option<Option<Span>> {
    let (a, b) = (a.values()?, b.values()?);
    let pairs = a.iter().flat_map(|&x| b.iter().map(move |&y| f(x, y)));
    (a.len() * b.len() <= 256).then(|| span_of(pairs, size))
}

/// The smallest `2^k - 1` at or above `x`: the largest value an `or` or an
/// `xor` of values up to `x` can take.
fn smear(x: i128) -> i128 {
    let mut s = 0i128;
    while s < x {
        s = (s << 1) | 1;
    }
    s
}

/// The spans the evaluation knows, keyed like the fold's values.
#[derive(Clone, Default)]
struct Spans {
    vals: Vec<(Key, Span)>,
    big: bool,
}

impl Spans {
    fn get(&self, vn: &VarnodeData, data: Option<&Rc<AddrSpace>>) -> Option<Span> {
        if is_constant(vn) {
            return Span::exact(vn.offset, vn.size);
        }
        self.at(key_of(vn, data)?)
    }

    fn at(&self, key: Key) -> Option<Span> {
        if let Some(&(_, s)) = self.vals.iter().rev().find(|(k, _)| *k == key) {
            return Some(s);
        }
        // The low part of a wider register whose value fits it.
        let (cls, off, size) = split(key);
        self.vals.iter().rev().find_map(|&(k, s)| {
            let (c, o, w) = split(k);
            (c == cls && w > size && self.low(o, w, off, size)).then_some(())?;
            s.plain(size)
        })
    }

    fn low(&self, wide_off: u64, wide: u32, off: u64, size: u32) -> bool {
        if self.big {
            wide_off.checked_add(u64::from(wide - size)) == Some(off)
        } else {
            wide_off == off
        }
    }

    /// Writes `span` (unknown when `None`) to `key`. A wider register whose
    /// value fits the written part keeps its upper bytes at zero, so it takes
    /// the written value; any other overlapping entry is dropped.
    fn set(&mut self, key: Key, span: Option<Span>) {
        let (cls, off, size) = split(key);
        let fits = span.and_then(|s| s.plain(size));
        let big = self.big;
        let mut wider: Vec<(Key, Span)> = Vec::new();
        self.vals.retain(|&(k, s)| {
            if !keys_overlap(k, key) {
                return true;
            }
            let (c, o, w) = split(k);
            let low = if big { o.checked_add(u64::from(w.saturating_sub(size))) == Some(off) } else { o == off };
            if let (true, true, Some(new)) = (c == cls && w > size && low, s.plain(size).is_some(), fits) {
                wider.push((k, new));
            }
            false
        });
        self.vals.extend(wider);
        if let Some(s) = span {
            if self.vals.len() < 4 * MAX_TRACKED {
                self.vals.push((key, s));
            }
        }
    }

    fn forget_registers(&mut self, preserved: &[(u64, u64)]) {
        self.vals.retain(|&(k, _)| matches!(k, Key::Tmp(..)) || survives(k, preserved));
    }

    /// The spans both states agree to bound: each the hull of the two.
    fn join(&self, other: &Spans) -> Spans {
        let mut out = Spans { vals: Vec::new(), big: self.big };
        for &(k, s) in &self.vals {
            let size = split(k).2;
            if let Some(t) = other.vals.iter().rev().find(|(o, _)| *o == k).map(|&(_, t)| t) {
                if let Some(h) = s.hull(t, size) {
                    out.vals.push((k, h));
                }
            }
        }
        out
    }
}

fn split(key: Key) -> (u8, u64, u32) {
    match key {
        Key::Reg(off, size) => (0, off, size),
        Key::Tmp(off, size) => (1, off, size),
    }
}

/// The span `op` writes, or `None` where it bounds nothing. `before` are the
/// ops ahead of it in the same instruction.
fn eval(op: &FullOp, before: &[FullOp], spans: &Spans, data: Option<&Rc<AddrSpace>>) -> Option<Span> {
    let out = op.out.as_ref()?.size;
    let get = |i: usize| spans.get(op.ins.get(i)?, data);
    let constant = |i: usize| op.ins.get(i).filter(|vn| is_constant(vn)).map(|vn| i128::from(vn.offset));
    let plain = |i: usize| get(i).and_then(|s| s.plain(op.ins.get(i)?.size));
    match op.opcode {
        OpCode::CPUI_INT_EQUAL
        | OpCode::CPUI_INT_NOTEQUAL
        | OpCode::CPUI_INT_LESS
        | OpCode::CPUI_INT_LESSEQUAL
        | OpCode::CPUI_INT_SLESS
        | OpCode::CPUI_INT_SLESSEQUAL
        | OpCode::CPUI_INT_CARRY
        | OpCode::CPUI_INT_SCARRY
        | OpCode::CPUI_INT_SBORROW
        | OpCode::CPUI_BOOL_NEGATE
        | OpCode::CPUI_BOOL_AND
        | OpCode::CPUI_BOOL_OR
        | OpCode::CPUI_BOOL_XOR
        | OpCode::CPUI_FLOAT_EQUAL
        | OpCode::CPUI_FLOAT_NOTEQUAL
        | OpCode::CPUI_FLOAT_LESS
        | OpCode::CPUI_FLOAT_LESSEQUAL
        | OpCode::CPUI_FLOAT_NAN => Span::new(0, 1, out),
        OpCode::CPUI_COPY => get(0),
        OpCode::CPUI_INT_ZEXT => plain(0),
        OpCode::CPUI_INT_SEXT => {
            let half = modulus(op.ins.first()?.size) / 2;
            plain(0).filter(|s| s.hi < half)
        }
        OpCode::CPUI_SUBPIECE => {
            let s = get(0)?;
            (constant(1)? == 0).then_some(())?;
            Span::with(s.lo, s.hi, s.bits, out)
        }
        // `lea eax,[rax+rax+2]` adds `rax` to itself: `2 rax + 2`, not the sum
        // of two values that vary apart.
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_MULT | OpCode::CPUI_INT_LEFT
            if matches!(linear(op, before), Some((Some(_), k, _)) if k != 1) =>
        {
            let (x, k, c) = linear(op, before)?;
            let c = Span::exact(c.rem_euclid(modulus(out)) as u64, out)?;
            if k == 0 {
                return Some(c);
            }
            let v = spans.get(&x?, data)?.scaled(k.abs(), out)?;
            let v = if k < 0 { v.negated(out)? } else { v };
            v.add(c, out)
        }
        OpCode::CPUI_INT_ADD => get(0)?.add(get(1)?, out),
        OpCode::CPUI_INT_SUB => get(0)?.add(get(1)?.negated(out)?, out),
        OpCode::CPUI_INT_2COMP => get(0)?.negated(out),
        OpCode::CPUI_INT_NEGATE => get(0)?.negated(out)?.add(Span::exact(u64::MAX, out)?, out),
        OpCode::CPUI_INT_MULT => {
            let (v, c) = match (constant(0), constant(1)) {
                (None, Some(c)) => (get(0)?, c),
                (Some(c), None) => (get(1)?, c),
                _ => return None,
            };
            (c < modulus(out) / 2).then_some(())?;
            v.scaled(c, out)
        }
        OpCode::CPUI_INT_LEFT => {
            let shift = u32::try_from(constant(1)?).ok().filter(|&s| s < 64)?;
            get(0)?.scaled(1i128 << shift, out)
        }
        OpCode::CPUI_INT_RIGHT => {
            let shift = u32::try_from(constant(1)?).ok().filter(|&s| s < 64)?;
            let v = plain(0)?;
            match v.values() {
                Some(values) => span_of(values.into_iter().map(|x| x >> shift), out),
                None => Span::new(v.lo >> shift, v.hi >> shift, out),
            }
        }
        OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR => {
            if op.opcode == OpCode::CPUI_INT_XOR && op.ins.first() == op.ins.get(1) {
                return Span::new(0, 0, out);
            }
            let f: fn(i128, i128) -> i128 = match op.opcode {
                OpCode::CPUI_INT_AND => |x, y| x & y,
                OpCode::CPUI_INT_OR => |x, y| x | y,
                _ => |x, y| x ^ y,
            };
            if let Some(span) = plain(0).zip(plain(1)).and_then(|(a, b)| pairwise(a, b, out, f)) {
                return span;
            }
            if op.opcode == OpCode::CPUI_INT_AND {
                let top = match (constant(0), constant(1), plain(0), plain(1)) {
                    (Some(m), ..) | (_, Some(m), ..) => {
                        let other = if constant(0).is_some() { plain(1) } else { plain(0) };
                        other.map_or(m, |s| s.hi.min(m))
                    }
                    (_, _, Some(a), Some(b)) => a.hi.min(b.hi),
                    _ => return None,
                };
                return Span::new(0, top, out);
            }
            let (a, b) = (plain(0)?, plain(1)?);
            let lo = if op.opcode == OpCode::CPUI_INT_OR { a.lo.max(b.lo) } else { 0 };
            Span::new(lo, smear(a.hi.max(b.hi)), out)
        }
        _ => None,
    }
}

/// `x * k + c` for what `vn` holds after `before`, where `x` is a varnode
/// the instruction has not written (none for a constant).
fn affine(vn: &VarnodeData, before: &[FullOp]) -> Option<(Option<VarnodeData>, i128, i128)> {
    if is_constant(vn) {
        return Some((None, 0, i128::from(vn.offset)));
    }
    let overlaps = |op: &FullOp| {
        op.out.as_ref().is_some_and(|out| {
            matches!((&out.space, &vn.space), (Some(a), Some(b)) if Rc::ptr_eq(a, b))
                && out.offset < vn.offset.saturating_add(u64::from(vn.size))
                && vn.offset < out.offset.saturating_add(u64::from(out.size))
        })
    };
    match before.iter().rposition(|op| op.out.as_ref() == Some(vn)) {
        Some(at) if !before[at + 1..].iter().any(overlaps) => linear(&before[at], &before[..at]),
        None if !before.iter().any(overlaps) => Some((Some(vn.clone()), 1, 0)),
        _ => None,
    }
}

/// [`affine`] of what `op` writes, for the integer arithmetic a `lea` lifts to.
fn linear(op: &FullOp, before: &[FullOp]) -> Option<(Option<VarnodeData>, i128, i128)> {
    const BOUND: i128 = 1 << 32;
    let input = |i: usize| affine(op.ins.get(i)?, before);
    let constant = |i: usize| op.ins.get(i).filter(|vn| is_constant(vn)).map(|vn| i128::from(vn.offset));
    let (x, k, c) = match op.opcode {
        OpCode::CPUI_COPY => input(0)?,
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
            let ((a, ka, ca), (b, kb, cb)) = (input(0)?, input(1)?);
            let x = match (a, b) {
                (Some(a), Some(b)) if a == b => Some(a),
                (Some(a), None) | (None, Some(a)) => Some(a),
                (None, None) => None,
                _ => return None,
            };
            if op.opcode == OpCode::CPUI_INT_ADD {
                (x, ka + kb, ca + cb)
            } else {
                (x, ka - kb, ca - cb)
            }
        }
        OpCode::CPUI_INT_MULT | OpCode::CPUI_INT_LEFT => {
            let by = constant(1).filter(|&c| c < 64 || op.opcode == OpCode::CPUI_INT_MULT)?;
            let by = if op.opcode == OpCode::CPUI_INT_LEFT { 1i128 << by } else { by };
            let (x, k, c) = input(0)?;
            (x, k.checked_mul(by)?, c.checked_mul(by)?)
        }
        _ => return None,
    };
    (k.abs() < BOUND && c.abs() < BOUND * BOUND).then_some((x, k, c))
}

/// How many entries of `stride` bytes the table indexed by the addend `at`
/// (instruction, op, varnode) of its address sum holds, and which of them the
/// addend selects, when the straight run into the jump at `from` builds that
/// addend out of constants and comparisons alone. `None` unless the addend
/// runs from 0 to a whole number of entries no larger than `max_entries`.
#[allow(clippy::too_many_arguments)]
pub(super) fn range_limit(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data: Option<&Rc<AddrSpace>>,
    decoded: &dyn Fn(u64) -> bool,
    entered: Option<&dyn Fn(u64) -> Entry>,
    from: u64,
    at: (u64, usize, Key),
    stride: u64,
    preserved: &[(u64, u64)],
    max_entries: usize,
) -> Option<(usize, Vec<usize>)> {
    // Without the decoded branches no join can be ruled out.
    let entered = entered?;
    let (site, upto, key) = at;
    let mut cap = FullCapture::default();
    // Up the straight run, the instruction holding the addend included.
    let mut run: Vec<(u64, u32, Vec<FullOp>)> = Vec::new();
    let mut cur = from;
    let mut ends_at: Option<u64> = None;
    loop {
        let len = decode(translate, cur, code_space, &mut cap)?;
        if ends_at.is_some_and(|end| cur.wrapping_add(u64::from(len)) != end)
            || (cur != from && !falls_through(cap.ops()))
        {
            break;
        }
        run.push((cur, len, cap.ops().to_vec()));
        let prev = previous(decoded, cur);
        // A `cmov` files its skip to the next instruction as a branch.
        let joins = match entered(cur) {
            Entry::Unentered => false,
            Entry::One(src) => Some(src) != prev,
            _ => true,
        };
        if (cur <= site && joins) || run.len() >= MAX_RANGE_INSNS {
            break;
        }
        ends_at = Some(cur);
        let Some(prev) = prev else { break };
        cur = prev;
    }
    if !run.iter().any(|(vma, ..)| *vma == site) {
        return None;
    }
    let mut spans = Spans { vals: Vec::new(), big: data.is_some_and(|d| d.is_big_endian()) };
    for (vma, len, ops) in run.iter().rev() {
        let next = vma.wrapping_add(u64::from(*len));
        let mut skipped: Option<Spans> = None;
        for (i, op) in ops.iter().enumerate() {
            if *vma == site && i == upto {
                let index = spans.at(key)?.plain(split(key).2)?;
                let stride = i128::from(stride);
                if index.lo != 0 || stride == 0 || index.hi % stride != 0 {
                    return None;
                }
                let n = usize::try_from(index.hi / stride).ok()?.checked_add(1)?;
                if !(MIN_ENTRIES..=max_entries).contains(&n) {
                    return None;
                }
                // An entry no value of the index selects is no case.
                let taken = match index.values() {
                    Some(values) if values.iter().any(|v| v % stride != 0) => return None,
                    Some(values) => values.iter().map(|v| (v / stride) as usize).collect(),
                    None => (0..n).collect(),
                };
                return Some((n, taken));
            }
            match op.opcode {
                // A `cmov` skips to the end of its own instruction; any other
                // branch inside one is not followed.
                OpCode::CPUI_CBRANCH => match op.ins.first() {
                    Some(dest) if is_constant(dest) => return None,
                    Some(dest) if dest.offset == next => {
                        skipped = Some(match skipped {
                            Some(s) => s.join(&spans),
                            None => spans.clone(),
                        });
                    }
                    _ => {}
                },
                OpCode::CPUI_STORE | OpCode::CPUI_BRANCH | OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN => {}
                _ if leaves_registers_unknown(op.opcode) => spans.forget_registers(preserved),
                _ => {}
            }
            let Some(out) = op.out.as_ref().and_then(|vn| key_of(vn, data)) else { continue };
            let span = eval(op, &ops[..i], &spans, data);
            spans.set(out, span);
        }
        if let Some(s) = skipped {
            spans = s.join(&spans);
        }
        // Temporaries live inside one instruction.
        spans.vals.retain(|(k, _)| matches!(k, Key::Reg(..)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(lo: i128, hi: i128, size: u32) -> Span {
        Span::new(lo, hi, size).unwrap()
    }

    /// `sbb eax,-1` after `seta al` is `eax + 1 - CF`: `0..=2`, not a wrap.
    #[test]
    fn a_subtraction_that_wraps_back_into_range_keeps_its_span() {
        let minus_one = Span::exact(0xffff_ffff, 4).unwrap();
        let carry = span(0, 1, 4);
        let eax = span(0, 1, 4);
        let tmp = eax.add(minus_one.negated(4).unwrap(), 4).unwrap();
        assert_eq!((tmp.lo, tmp.hi), (1, 2));
        let out = tmp.add(carry.negated(4).unwrap(), 4).unwrap();
        assert_eq!(out.plain(4).and_then(Span::values), Some(vec![0, 1, 2]));
    }

    /// A span as wide as the register says nothing.
    #[test]
    fn a_span_covering_every_value_is_no_span() {
        assert_eq!(Span::new(0, 255, 1), None);
        assert_eq!(Span::new(0, 254, 1).map(|s| (s.lo, s.hi)), Some((0, 254)));
        assert_eq!(Span::new(-1, 0, 1).map(|s| (s.lo, s.hi)), Some((255, 256)));
        assert_eq!(Span::new(-1, 0, 1).and_then(|s| s.plain(1)), None, "wraps through zero");
    }

    /// `lea eax,[rax+rax+2]` of a comparison result takes 2 and 4, so a
    /// `cmov` of 1 and a `cmov` of 0 leave 3 out: that table entry is no case.
    #[test]
    fn a_value_added_to_itself_skips_the_odd_values() {
        let bit = span(0, 1, 4);
        let twice = bit.scaled(2, 4).unwrap().add(Span::exact(2, 4).unwrap(), 4).unwrap();
        assert_eq!(twice.values(), Some(vec![2, 4]));
        let index = twice.hull(Span::exact(1, 4).unwrap(), 4).unwrap().hull(Span::exact(0, 4).unwrap(), 4).unwrap();
        assert_eq!(index.values(), Some(vec![0, 1, 2, 4]));
        assert_eq!((index.lo, index.hi), (0, 4));
        // Two independent comparison results add to every value between.
        assert_eq!(bit.add(bit, 4).unwrap().values(), Some(vec![0, 1, 2]));
    }

    /// Past the listed width every value in the span counts.
    #[test]
    fn a_wide_span_takes_every_value() {
        let wide = span(0, 100, 4);
        assert_eq!(wide.values(), None);
        assert_eq!(span(0, 1, 4).scaled(3, 4).unwrap().add(span(0, 2, 4), 4).unwrap().values(), Some((0..=5).collect()));
    }

    #[test]
    fn smear_is_the_next_all_ones_value() {
        assert_eq!(smear(0), 0);
        assert_eq!(smear(1), 1);
        assert_eq!(smear(5), 7);
        assert_eq!(smear(8), 15);
    }
}
