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
//! branch enters, or that nothing decoded falls into, and every register is
//! unknown there. Constants, comparison results (`0..=1`), and arithmetic on
//! them give intervals: a `cmov` is the hull of its two outcomes, `sbb eax,-1`
//! wraps to `eax + 1 - CF`, and a mask bounds whatever it is applied to. A load,
//! an unknown register or the width of a register gives no bound: tar's token
//! byte indexes a table that the next one follows directly, which is the read
//! past the end the module header of `switchtable` warns about. The table is
//! read when the index is a whole number of entries from 0 to its largest
//! value, and every one of those entries is a case.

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
/// with `lo` reduced and `hi - lo` below the modulus. `hi` may pass the
/// modulus, which is a run that wraps through zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    lo: i128,
    hi: i128,
}

fn modulus(size: u32) -> i128 {
    1i128 << (8 * size.clamp(1, 8))
}

impl Span {
    fn new(lo: i128, hi: i128, size: u32) -> Option<Span> {
        let m = modulus(size);
        if hi < lo || hi - lo >= m {
            return None;
        }
        let base = lo.rem_euclid(m);
        Some(Span { lo: base, hi: base + (hi - lo) })
    }

    fn exact(c: u64, size: u32) -> Option<Span> {
        Span::new(i128::from(c), i128::from(c), size)
    }

    /// The span with no wrap, as unsigned values of `size` bytes.
    fn plain(self, size: u32) -> Option<Span> {
        (self.hi < modulus(size)).then_some(self)
    }

    fn hull(self, other: Span, size: u32) -> Option<Span> {
        let (a, b) = (self.plain(size)?, other.plain(size)?);
        Span::new(a.lo.min(b.lo), a.hi.max(b.hi), size)
    }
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

/// The span `op` writes, or `None` where it bounds nothing.
fn eval(op: &FullOp, spans: &Spans, data: Option<&Rc<AddrSpace>>) -> Option<Span> {
    let out = op.out.as_ref()?.size;
    let get = |i: usize| spans.get(op.ins.get(i)?, data);
    let constant = |i: usize| op.ins.get(i).filter(|vn| is_constant(vn)).map(|vn| i128::from(vn.offset));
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
        OpCode::CPUI_INT_ZEXT => {
            let input = op.ins.first()?.size;
            get(0)?.plain(input)
        }
        OpCode::CPUI_INT_SEXT => {
            let input = op.ins.first()?.size;
            get(0)?.plain(input).filter(|s| s.hi < modulus(input) / 2)
        }
        OpCode::CPUI_SUBPIECE => {
            let s = get(0)?;
            (constant(1)? == 0).then_some(())?;
            Span::new(s.lo, s.hi, out)
        }
        OpCode::CPUI_INT_ADD => {
            let (a, b) = (get(0)?, get(1)?);
            Span::new(a.lo + b.lo, a.hi + b.hi, out)
        }
        OpCode::CPUI_INT_SUB => {
            let (a, b) = (get(0)?, get(1)?);
            Span::new(a.lo - b.hi, a.hi - b.lo, out)
        }
        OpCode::CPUI_INT_2COMP => {
            let a = get(0)?;
            Span::new(-a.hi, -a.lo, out)
        }
        OpCode::CPUI_INT_NEGATE => {
            let a = get(0)?;
            Span::new(-a.hi - 1, -a.lo - 1, out)
        }
        OpCode::CPUI_INT_MULT => {
            let (v, c) = match (constant(0), constant(1)) {
                (None, Some(c)) => (get(0)?, c),
                (Some(c), None) => (get(1)?, c),
                _ => return None,
            };
            (c < modulus(out) / 2).then_some(())?;
            Span::new(v.lo.checked_mul(c)?, v.hi.checked_mul(c)?, out)
        }
        OpCode::CPUI_INT_LEFT => {
            let shift = u32::try_from(constant(1)?).ok().filter(|&s| s < 64)?;
            let v = get(0)?;
            Span::new(v.lo.checked_mul(1i128 << shift)?, v.hi.checked_mul(1i128 << shift)?, out)
        }
        OpCode::CPUI_INT_RIGHT => {
            let shift = u32::try_from(constant(1)?).ok().filter(|&s| s < 64)?;
            let input = op.ins.first()?.size;
            let v = get(0)?.plain(input)?;
            Span::new(v.lo >> shift, v.hi >> shift, out)
        }
        OpCode::CPUI_INT_AND => {
            let plain = |i: usize| get(i).and_then(|s| s.plain(op.ins.get(i)?.size));
            let top = match (constant(0), constant(1), plain(0), plain(1)) {
                (Some(m), ..) | (_, Some(m), ..) => {
                    let other = if constant(0).is_some() { plain(1) } else { plain(0) };
                    other.map_or(m, |s| s.hi.min(m))
                }
                (_, _, Some(a), Some(b)) => a.hi.min(b.hi),
                _ => return None,
            };
            Span::new(0, top, out)
        }
        OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR => {
            if op.opcode == OpCode::CPUI_INT_XOR && op.ins.first() == op.ins.get(1) {
                return Span::new(0, 0, out);
            }
            let a = get(0)?.plain(op.ins.first()?.size)?;
            let b = get(1)?.plain(op.ins.get(1)?.size)?;
            let lo = if op.opcode == OpCode::CPUI_INT_OR { a.lo.max(b.lo) } else { 0 };
            Span::new(lo, smear(a.hi.max(b.hi)), out)
        }
        _ => None,
    }
}

/// How many entries of `stride` bytes the table indexed by the addend `at`
/// (instruction, op, varnode) of its address sum reads, when the straight run
/// into the jump at `from` builds that addend out of constants and
/// comparisons alone. `None` unless the addend runs from 0 to a whole number
/// of entries no larger than `max_entries`.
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
) -> Option<usize> {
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
        let joins = entered.is_some_and(|entered| match entered(cur) {
            Entry::Unentered => false,
            Entry::One(src) => Some(src) != prev,
            _ => true,
        });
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
                if index.lo != 0 || stride == 0 || index.hi % i128::from(stride) != 0 {
                    return None;
                }
                let n = usize::try_from(index.hi / i128::from(stride)).ok()?.checked_add(1)?;
                return (MIN_ENTRIES..=max_entries).contains(&n).then_some(n);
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
            let span = eval(op, &spans, data);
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

    /// `sbb eax,-1` after `seta al` is `eax + 1 - CF`: `0..=2`, not a wrap.
    #[test]
    fn a_subtraction_that_wraps_back_into_range_keeps_its_span() {
        let minus_one = Span::exact(0xffff_ffff, 4).unwrap();
        let carry = Span::new(0, 1, 4).unwrap();
        let eax = Span::new(0, 1, 4).unwrap();
        let tmp = Span::new(eax.lo - minus_one.hi, eax.hi - minus_one.lo, 4).unwrap();
        assert_eq!(tmp, Span { lo: 1, hi: 2 });
        assert_eq!(Span::new(tmp.lo - carry.hi, tmp.hi - carry.lo, 4), Some(Span { lo: 0, hi: 2 }));
    }

    /// A span as wide as the register says nothing.
    #[test]
    fn a_span_covering_every_value_is_no_span() {
        assert_eq!(Span::new(0, 255, 1), None);
        assert_eq!(Span::new(0, 254, 1), Some(Span { lo: 0, hi: 254 }));
        assert_eq!(Span::new(-1, 0, 1), Some(Span { lo: 255, hi: 256 }));
        assert_eq!(Span::new(-1, 0, 1).and_then(|s| s.plain(1)), None, "wraps through zero");
    }

    #[test]
    fn smear_is_the_next_all_ones_value() {
        assert_eq!(smear(0), 0);
        assert_eq!(smear(1), 1);
        assert_eq!(smear(5), 7);
        assert_eq!(smear(8), 15);
    }
}
