//! The largest value a counted loop's counter holds (kuna `stackstoreguard`).
//!
//! A loop-header `MULTIEQUAL` whose entry inputs are constants and whose every
//! back-edge input adds the same positive constant to it counts up. When a
//! comparison of that counter, or of the stepped value the back edges carry,
//! against a constant leaves the loop from a block that dominates every back
//! edge, the counter never passes the constant: `for (i = 0; i != 368; i++)
//! b[i >> 3] = ...` indexes 46 bytes. A use that only the branch staying in
//! the loop reaches sees the counter below its limit, so `b[i]` in the body of
//! `for (i = 0; i <= 13; i++)` reads 14 bytes, not 15.
//! `kuna_storereach.rs (index_bound)` reads this bound where the counter's
//! known bits give none.

use std::collections::BTreeSet;

use kuna_base::address::calc_mask;
use kuna_base::types::uintb;
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// Loop blocks walked before the bound gives up.
const MAX_LOOP_BLOCKS: usize = 4096;

/// How a comparison that leaves the loop orders the counter.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Test {
    /// The loop runs while the value differs from the limit.
    NotEqual,
    /// The loop runs while the value is below the limit, unsigned.
    Less,
    /// The loop runs while the value is below the limit, signed.
    SignedLess,
}

/// The largest value the loop counter `vn` takes, if `vn` is one, in block
/// `at` when given.
pub(crate) fn counter_bound(fd: &Funcdata, vn: VarnodeId, at: Option<BlockId>) -> Option<uintb> {
    let value = fd.vbank().get(vn)?;
    let full = calc_mask(value.get_size());
    let op = fd.obank().get(value.get_def()?).filter(|o| o.code() == OpCode::CPUI_MULTIEQUAL)?;
    let head = op.get_parent()?;
    let graph = fd.bblocks_ref();
    let hb = graph.block(head);
    let n = op.num_input();
    if n < 2 || hb.size_in() != n {
        return None;
    }
    let mut inits: Vec<uintb> = Vec::new();
    let mut step: Option<uintb> = None;
    let mut carried: Vec<VarnodeId> = Vec::new();
    let mut latches: Vec<BlockId> = Vec::new();
    for i in 0..n {
        let src = hb.get_in(i);
        let input = strip(fd, op.get_in(i)?);
        if graph.dominates(head, Some(src)) {
            let k = stepped(fd, input, vn, full)?;
            if step.is_some_and(|s| s != k) {
                return None;
            }
            step = Some(k);
            if !carried.contains(&input) {
                carried.push(input);
            }
            latches.push(src);
        } else {
            inits.push(fd.vbank().get(input).filter(|v| v.is_constant())?.get_offset() & full);
        }
    }
    let step = step?;
    let high_init = *inits.iter().max()?;
    let body = natural_loop(fd, head, &latches)?;
    let mut best: Option<uintb> = None;
    let tested = std::iter::once((vn, false)).chain(carried.iter().map(|&c| (c, true)));
    for (t, after_step) in tested {
        let names = relabels(fd, t);
        for &name in &names {
            for cmp in fd.vbank().get(name)?.descend_iter() {
                let Some((test, limit, exit_when)) = comparison(fd, cmp, &names, full) else {
                    continue;
                };
                let Some(stay) = leaves_loop(fd, cmp, exit_when, &body, &latches) else {
                    continue;
                };
                let mut bound = limit_bound(test, limit, after_step, step, &inits, high_init, full);
                // Past the staying edge the tested counter is below the limit.
                let passed = at.is_some_and(|u| graph.block(stay).size_in() == 1 && graph.dominates(stay, Some(u)));
                if passed && !after_step {
                    bound = bound.and_then(|_| match test {
                        Test::NotEqual => limit.checked_sub(step),
                        Test::Less | Test::SignedLess => Some(limit - 1),
                    });
                }
                if let Some(b) = bound {
                    best = Some(best.map_or(b, |prev| prev.min(b)));
                }
            }
        }
    }
    best
}

/// The largest counter value a comparison of `test` against `limit` allows,
/// for a counter starting at one of `inits` and growing by `step`. The test
/// reads the counter, or with `after_step` the counter plus `step`.
fn limit_bound(
    test: Test,
    limit: uintb,
    after_step: bool,
    step: uintb,
    inits: &[uintb],
    high_init: uintb,
    full: uintb,
) -> Option<uintb> {
    let signmax = full >> 1;
    match test {
        // The counter meets the limit exactly, without wrapping, so it
        // stops there; the stepped value stops one step earlier.
        Test::NotEqual => {
            let reaches = inits.iter().all(|&c| {
                let room = if after_step { c < limit } else { c <= limit };
                room && (limit - c).is_multiple_of(step)
            });
            reaches.then(|| if after_step { limit - step } else { limit })
        }
        Test::Less | Test::SignedLess => {
            if limit == 0 {
                return None;
            }
            let top = if after_step { limit - 1 } else { (limit - 1).checked_add(step)? };
            let bound = high_init.max(top);
            if test == Test::SignedLess {
                // Every value stays non-negative: no increment passes the
                // sign bit, so the signed test orders it as unsigned.
                let next = if after_step { bound.checked_add(step)? } else { bound };
                if high_init > signmax || limit > signmax || next > signmax {
                    return None;
                }
            } else if bound > full {
                return None;
            }
            Some(bound)
        }
    }
}

/// A comparison of one of `names` against a constant: the test, its limit
/// and the result that leaves the loop.
fn comparison(fd: &Funcdata, cmp: OpId, names: &[VarnodeId], full: uintb) -> Option<(Test, uintb, bool)> {
    let o = fd.obank().get(cmp)?;
    if o.num_input() != 2 {
        return None;
    }
    let (a, b) = (o.get_in(0)?, o.get_in(1)?);
    let konst = |v: VarnodeId| fd.vbank().get(v).filter(|v| v.is_constant()).map(|v| v.get_offset() & full);
    let left = names.contains(&a);
    let right = names.contains(&b);
    if left == right {
        return None;
    }
    let other = konst(if left { b } else { a })?;
    // `t <= m` runs while `t < m + 1`.
    let plus_one = |m: uintb| (m < full).then_some(m + 1);
    match (o.code(), left) {
        (OpCode::CPUI_INT_NOTEQUAL, _) => Some((Test::NotEqual, other, false)),
        (OpCode::CPUI_INT_EQUAL, _) => Some((Test::NotEqual, other, true)),
        (OpCode::CPUI_INT_LESS, true) => Some((Test::Less, other, false)),
        (OpCode::CPUI_INT_LESS, false) => Some((Test::Less, plus_one(other)?, true)),
        (OpCode::CPUI_INT_LESSEQUAL, true) => Some((Test::Less, plus_one(other)?, false)),
        (OpCode::CPUI_INT_LESSEQUAL, false) => Some((Test::Less, other, true)),
        (OpCode::CPUI_INT_SLESS, true) => Some((Test::SignedLess, other, false)),
        (OpCode::CPUI_INT_SLESS, false) => Some((Test::SignedLess, plus_one(other)?, true)),
        (OpCode::CPUI_INT_SLESSEQUAL, true) => Some((Test::SignedLess, plus_one(other)?, false)),
        (OpCode::CPUI_INT_SLESSEQUAL, false) => Some((Test::SignedLess, other, true)),
        _ => None,
    }
}

/// The block a branch staying in the loop enters, when `cmp` feeds (through
/// `BOOL_NEGATE` and `COPY`) the `CBRANCH` of a loop block that dominates
/// every latch and leaves the loop exactly when `cmp` is `exit_when`.
fn leaves_loop(
    fd: &Funcdata,
    cmp: OpId,
    exit_when: bool,
    body: &BTreeSet<BlockId>,
    latches: &[BlockId],
) -> Option<BlockId> {
    let graph = fd.bblocks_ref();
    let out = fd.obank().get(cmp)?.get_out()?;
    let mut seen: Vec<VarnodeId> = Vec::new();
    let mut work = vec![(out, exit_when)];
    while let Some((v, when)) = work.pop() {
        if seen.contains(&v) || seen.len() > 8 {
            continue;
        }
        seen.push(v);
        let Some(var) = fd.vbank().get(v) else { continue };
        for d in var.descend_iter() {
            let Some(o) = fd.obank().get(d) else { continue };
            match o.code() {
                OpCode::CPUI_BOOL_NEGATE => work.extend(o.get_out().map(|w| (w, !when))),
                OpCode::CPUI_COPY => work.extend(o.get_out().map(|w| (w, when))),
                OpCode::CPUI_CBRANCH if o.get_in(1) == Some(v) => {
                    let Some(b) = o.get_parent() else { continue };
                    let fb = graph.block(b);
                    if !body.contains(&b) || fb.size_out() != 2 {
                        continue;
                    }
                    let exit = if when != o.is_boolean_flip() { 1 } else { 0 };
                    if body.contains(&fb.get_out(exit)) || !body.contains(&fb.get_out(1 - exit)) {
                        continue;
                    }
                    if latches.iter().all(|&l| graph.dominates(b, Some(l))) {
                        return Some(fb.get_out(1 - exit));
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// The step `input` adds to the counter `vn`, as `vn + step`, when it is a
/// positive constant.
fn stepped(fd: &Funcdata, input: VarnodeId, vn: VarnodeId, full: uintb) -> Option<uintb> {
    let o = fd.obank().get(fd.vbank().get(input)?.get_def()?)?;
    if o.code() != OpCode::CPUI_INT_ADD {
        return None;
    }
    let (a, b) = (o.get_in(0)?, o.get_in(1)?);
    let k = fd.vbank().get(b).filter(|c| c.is_constant())?.get_offset() & full;
    (strip(fd, a) == vn && k != 0 && k <= full >> 1).then_some(k)
}

/// `vn` before any `COPY` or `CAST`.
fn strip(fd: &Funcdata, mut vn: VarnodeId) -> VarnodeId {
    for _ in 0..8 {
        let Some(o) = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
            break;
        };
        if !matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST) {
            break;
        }
        match o.get_in(0) {
            Some(i) => vn = i,
            None => break,
        }
    }
    vn
}

/// `vn` and the `COPY`s and `CAST`s of it.
fn relabels(fd: &Funcdata, vn: VarnodeId) -> Vec<VarnodeId> {
    let mut out = Vec::new();
    let mut work = vec![vn];
    while let Some(v) = work.pop() {
        if out.contains(&v) || out.len() > 8 {
            continue;
        }
        out.push(v);
        let Some(var) = fd.vbank().get(v) else { continue };
        for d in var.descend_iter() {
            let Some(o) = fd.obank().get(d) else { continue };
            if matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST) && o.get_in(0) == Some(v) {
                work.extend(o.get_out());
            }
        }
    }
    out
}

/// The blocks of the natural loop with header `head` and back-edge sources
/// `latches`, or `None` past [`MAX_LOOP_BLOCKS`].
fn natural_loop(fd: &Funcdata, head: BlockId, latches: &[BlockId]) -> Option<BTreeSet<BlockId>> {
    let graph = fd.bblocks_ref();
    let mut body = BTreeSet::from([head]);
    let mut work = latches.to_vec();
    while let Some(b) = work.pop() {
        if !body.insert(b) {
            continue;
        }
        if body.len() > MAX_LOOP_BLOCKS {
            return None;
        }
        let fb = graph.block(b);
        for i in 0..fb.size_in() {
            work.push(fb.get_in(i));
        }
    }
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_equal_stops_at_the_limit() {
        // for (i = 0; i != 368; i++): i is at most 367 once stepped, 368 at the head.
        assert_eq!(limit_bound(Test::NotEqual, 368, true, 1, &[0], 0, 0xffff_ffff), Some(367));
        assert_eq!(limit_bound(Test::NotEqual, 368, false, 1, &[0], 0, 0xffff_ffff), Some(368));
        // for (i = 1; i != 0x2f; i += 2)
        assert_eq!(limit_bound(Test::NotEqual, 0x2f, true, 2, &[1], 1, 0xff), Some(0x2d));
    }

    #[test]
    fn not_equal_that_steps_over_the_limit_has_no_bound() {
        assert_eq!(limit_bound(Test::NotEqual, 10, true, 3, &[0], 0, 0xff), None);
        assert_eq!(limit_bound(Test::NotEqual, 10, true, 1, &[10], 10, 0xff), None);
        assert_eq!(limit_bound(Test::NotEqual, 10, false, 1, &[11], 11, 0xff), None);
    }

    #[test]
    fn less_keeps_the_first_value() {
        assert_eq!(limit_bound(Test::Less, 16, true, 1, &[0], 0, 0xff), Some(15));
        assert_eq!(limit_bound(Test::Less, 16, false, 4, &[0], 0, 0xff), Some(19));
        // A do-while entered with a value past the limit runs once with it.
        assert_eq!(limit_bound(Test::Less, 16, true, 1, &[40], 40, 0xff), Some(40));
        assert_eq!(limit_bound(Test::Less, 0, true, 1, &[0], 0, 0xff), None);
    }

    #[test]
    fn signed_less_needs_room_below_the_sign_bit() {
        assert_eq!(limit_bound(Test::SignedLess, 100, true, 1, &[0], 0, 0xff), Some(99));
        assert_eq!(limit_bound(Test::SignedLess, 0x7f, true, 1, &[0], 0, 0xff), Some(0x7e));
        assert_eq!(limit_bound(Test::SignedLess, 0x80, true, 1, &[0], 0, 0xff), None);
        assert_eq!(limit_bound(Test::SignedLess, 100, true, 1, &[0xff], 0xff, 0xff), None);
        assert_eq!(limit_bound(Test::SignedLess, 0x7f, false, 1, &[0], 0, 0xff), Some(0x7f));
    }
}
