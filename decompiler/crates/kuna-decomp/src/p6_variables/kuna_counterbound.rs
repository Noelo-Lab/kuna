//! The largest value a counted loop's counter holds (kuna `stackstoreguard`).
//!
//! A loop-header `MULTIEQUAL` whose entry inputs are constants and whose every
//! back-edge input adds the same nonzero constant to it is a counter: at the
//! header's m-th visit since the loop was entered it holds its entry constant
//! plus m steps. A comparison of one of the header's counters, or of the
//! stepped value its back edges carry, against a constant, by a branch that
//! leaves the loop from a block that dominates every back edge, ends the loop
//! by the first visit the comparison fails at. That visit bounds every counter
//! of the header that does not wrap before it: `for (i = 0; i != 368; i++)
//! b[i >> 3] = ...` indexes 46 bytes, and `for (i = 127; i >= 0; i--)`, which
//! clang steps as two counters `i` and `i - 1` by -2 and tests on the second,
//! holds at most 127 in both. A use that only the branch staying in the loop
//! reaches is at a visit before the one the comparison fails at, so `b[i]` in
//! the body of `for (i = 0; i <= 13; i++)` reads 14 bytes, not 15.
//! `kuna_storereach.rs (index_bound)` reads this bound where the counter's
//! known bits give none.
//!
//! How often a loop goes round ([`loop_visits`]) is also known where a header value
//! starts at one address and is compared for inequality with another that is a constant
//! away: `for (p = t; p != t + 12; p += 4)`, whatever `t` is.

use std::collections::BTreeSet;

use kuna_base::address::calc_mask;
use kuna_base::types::uintb;
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// Loop blocks walked before the bound gives up.
const MAX_LOOP_BLOCKS: usize = 4096;

/// Most additions followed from a value to the one it is a constant away from.
const MAX_ADDITIONS: usize = 8;

/// Header `MULTIEQUAL`s read as tested counters; later ones are skipped.
const MAX_HEADER_PHIS: usize = 64;

/// What a comparison that keeps the loop running asks of the tested value,
/// read unsigned: a signed comparison's value and limit are first offset by
/// the sign bit, which orders them as unsigned.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Test {
    /// The value differs from the limit.
    NotEqual,
    /// The value is below the limit.
    Below,
    /// The value is at or above the limit.
    AtLeast,
}

/// A value as a constant added to another one, or as the constant alone.
type Placed = (Option<VarnodeId>, uintb);

/// A loop-header counter: per header input its entry value (`None` on a
/// back edge), the constant every back edge adds, and the values they carry.
struct Counter {
    vn: VarnodeId,
    full: uintb,
    inits: Vec<Option<Placed>>,
    step: uintb,
    carried: Vec<VarnodeId>,
}

/// The largest value the loop counter `vn` takes, if `vn` is one, in block
/// `at` when given.
pub(crate) fn counter_bound(fd: &Funcdata, vn: VarnodeId, at: Option<BlockId>) -> Option<uintb> {
    let head = fd
        .obank()
        .get(fd.vbank().get(vn)?.get_def()?)
        .filter(|o| o.code() == OpCode::CPUI_MULTIEQUAL)?
        .get_parent()?;
    let mut counters = vec![counter(fd, vn, head, false)?];
    if counters[0].inits.iter().all(Option::is_none) {
        return None;
    }
    counters.extend(header_phis(fd, head).into_iter().filter(|&p| p != vn).filter_map(|p| counter(fd, p, head, false)));
    let last = last_visits(fd, head, &counters, at)?;
    let target = &counters[0];
    let mut best = 0;
    for (slot, init) in target.inits.iter().enumerate() {
        if let Some((_, init)) = *init {
            best = best.max(value_after(init, target.step, last[slot]?, target.full)?);
        }
    }
    Some(best)
}

/// How often the loop with header `head` has gone round at most when `at` runs, whichever
/// way it was entered: 0 on the first visit.
pub(crate) fn loop_visits(fd: &Funcdata, head: BlockId, at: BlockId) -> Option<uintb> {
    let counters: Vec<Counter> = header_phis(fd, head).into_iter().filter_map(|p| counter(fd, p, head, true)).collect();
    let last = last_visits(fd, head, &counters, Some(at))?;
    let graph = fd.bblocks_ref();
    let hb = graph.block(head);
    let mut most = 0;
    for (slot, visits) in last.into_iter().enumerate() {
        if !graph.dominates(head, Some(hb.get_in(slot as i32))) {
            most = most.max(visits?);
        }
    }
    Some(most)
}

/// Per input edge of `head`, the last visit of it that `at` may see, by the loop's exit
/// tests on `counters`.
fn last_visits(fd: &Funcdata, head: BlockId, counters: &[Counter], at: Option<BlockId>) -> Option<Vec<Option<uintb>>> {
    let graph = fd.bblocks_ref();
    let hb = graph.block(head);
    let latches: Vec<BlockId> = (0..hb.size_in())
        .map(|i| hb.get_in(i))
        .filter(|&src| graph.dominates(head, Some(src)))
        .collect();
    let body = natural_loop(fd, head, &latches)?;
    let mut last: Vec<Option<uintb>> = vec![None; hb.size_in() as usize];
    for tested in counters {
        let values = std::iter::once((tested.vn, false)).chain(tested.carried.iter().map(|&c| (c, true)));
        for (t, after_step) in values {
            let names = relabels(fd, t);
            for &name in &names {
                let Some(var) = fd.vbank().get(name) else { continue };
                for cmp in var.descend_iter() {
                    for exit_when in [false, true] {
                        let Some((test, (base, limit), signed)) = comparison(fd, cmp, &names, tested.full, exit_when) else {
                            continue;
                        };
                        let Some(stay) = leaves_loop(fd, cmp, exit_when, &body, &latches) else {
                            continue;
                        };
                        // Past the staying edge the comparison held at this visit.
                        let passed =
                            at.is_some_and(|u| graph.block(stay).size_in() == 1 && graph.dominates(stay, Some(u)));
                        for (slot, init) in tested.inits.iter().enumerate() {
                            let Some((_, init)) = init.filter(|init| init.0 == base) else { continue };
                            let first = if after_step { init.wrapping_add(tested.step) & tested.full } else { init };
                            let Some(fails) = first_fail(test, limit, signed, first, tested.step, tested.full) else {
                                continue;
                            };
                            let reach = if passed { fails.saturating_sub(1) } else { fails };
                            last[slot] = Some(last[slot].map_or(reach, |m| m.min(reach)));
                        }
                    }
                }
            }
        }
    }
    Some(last)
}

/// The largest value a counter starting at `init` and adding `step` holds over
/// visits `0..=visits`, when it does not wrap.
fn value_after(init: uintb, step: uintb, visits: uintb, full: uintb) -> Option<uintb> {
    let (up, mag) = direction(step, full)?;
    let moved = u128::from(visits) * u128::from(mag);
    if up {
        let top = u128::from(init) + moved;
        (top <= u128::from(full)).then_some(top as uintb)
    } else {
        (moved <= u128::from(init)).then_some(init)
    }
}

/// Whether `step` counts up, and by how much it moves the counter; `None` for
/// no step or the sign bit, which moves both ways.
fn direction(step: uintb, full: uintb) -> Option<(bool, uintb)> {
    let half = full >> 1;
    match step {
        0 => None,
        s if s <= half => Some((true, s)),
        s if s == half + 1 || s > full => None,
        s => Some((false, full - s + 1)),
    }
}

/// The first visit at which `test` against `limit` fails for a value that
/// holds `first` at visit 0 and adds `step` at each later one, modulo the
/// value's size. `None` when it may never fail.
fn first_fail(test: Test, limit: uintb, signed: bool, first: uintb, step: uintb, full: uintb) -> Option<uintb> {
    let (up, mag) = direction(step, full)?;
    let bias = if signed { (full >> 1) + 1 } else { 0 };
    let (a, l, mag) = (u128::from(first ^ bias), u128::from(limit ^ bias), u128::from(mag));
    let size = u128::from(full) + 1;
    let visit = match test {
        // The value meets the limit after a whole number of steps; no visit
        // before that one reaches it.
        Test::NotEqual => {
            let dist = if up { (l + size - a) % size } else { (a + size - l) % size };
            if dist % mag != 0 {
                return None;
            }
            dist / mag
        }
        Test::Below if a >= l => 0,
        // Rising, it reaches the limit before wrapping.
        Test::Below if up => {
            let m = (l - a).div_ceil(mag);
            if a + m * mag > u128::from(full) {
                return None;
            }
            m
        }
        // Falling, it stays below the limit until it wraps past zero to the top.
        Test::Below => {
            let m = a / mag + 1;
            if a + size - m * mag < l {
                return None;
            }
            m
        }
        Test::AtLeast if a < l => 0,
        // Falling, it drops below the limit before wrapping.
        Test::AtLeast if !up => {
            let m = (a - l) / mag + 1;
            if m * mag > a {
                return None;
            }
            m
        }
        // Rising, it stays at or above the limit until it wraps to the bottom.
        Test::AtLeast => {
            let m = (u128::from(full) - a) / mag + 1;
            if a + m * mag - size >= l {
                return None;
            }
            m
        }
    };
    uintb::try_from(visit).ok()
}

/// A comparison of one of `names` against a constant, as the test the loop
/// runs while `cmp` is not `exit_when`: the test, its limit and whether it
/// orders the value signed. A limit that is a constant away from another value
/// serves for inequality only, which no wrap can disturb.
fn comparison(fd: &Funcdata, cmp: OpId, names: &[VarnodeId], full: uintb, exit_when: bool) -> Option<(Test, Placed, bool)> {
    let o = fd.obank().get(cmp)?;
    if o.num_input() != 2 {
        return None;
    }
    let (a, b) = (o.get_in(0)?, o.get_in(1)?);
    let left = names.contains(&a);
    if left == names.contains(&b) {
        return None;
    }
    let (base, limit) = placed(fd, if left { b } else { a }, full);
    let (test, limit, signed) = run_while(o.code(), left, limit, full, exit_when)?;
    (base.is_none() || test == Test::NotEqual).then_some((test, (base, limit), signed))
}

/// The test a loop runs while `code` comparing the value (on the left when
/// `left`) with the constant `c` is not `exit_when`. A signed comparison's
/// limit is returned as given; `first_fail` offsets it.
fn run_while(code: OpCode, left: bool, c: uintb, full: uintb, exit_when: bool) -> Option<(Test, uintb, bool)> {
    let signed = matches!(code, OpCode::CPUI_INT_SLESS | OpCode::CPUI_INT_SLESSEQUAL);
    let bias = if signed { (full >> 1) + 1 } else { 0 };
    // `c + 1` in the comparison's order, unless `c` is its largest value.
    let next = || ((c ^ bias) < full).then(|| ((c ^ bias) + 1) ^ bias);
    // The test that holds exactly when the comparison is true.
    let holds = match (code, left) {
        (OpCode::CPUI_INT_NOTEQUAL, _) => (Test::NotEqual, c),
        (OpCode::CPUI_INT_EQUAL, _) => return exit_when.then_some((Test::NotEqual, c, false)),
        (OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_SLESS, true) => (Test::Below, c),
        (OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_SLESS, false) => (Test::AtLeast, next()?),
        (OpCode::CPUI_INT_LESSEQUAL | OpCode::CPUI_INT_SLESSEQUAL, true) => (Test::Below, next()?),
        (OpCode::CPUI_INT_LESSEQUAL | OpCode::CPUI_INT_SLESSEQUAL, false) => (Test::AtLeast, c),
        _ => return None,
    };
    let test = match (holds.0, exit_when) {
        (t, false) => t,
        (Test::NotEqual, true) => return None,
        (Test::Below, true) => Test::AtLeast,
        (Test::AtLeast, true) => Test::Below,
    };
    Some((test, holds.1, signed))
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

/// `vn` as a constant added to the value it comes from by copies and additions of
/// constants, or as a constant alone.
fn placed(fd: &Funcdata, vn: VarnodeId, full: uintb) -> Placed {
    let (mut from, mut added) = (vn, 0 as uintb);
    for _ in 0..MAX_ADDITIONS {
        let Some(value) = fd.vbank().get(from) else { break };
        if value.is_constant() {
            return (None, added.wrapping_add(value.get_offset()) & full);
        }
        let Some(op) = value.get_def().and_then(|d| fd.obank().get(d)) else { break };
        let constant = op.get_in(1).and_then(|c| fd.vbank().get(c)).filter(|c| c.is_constant());
        match (op.code(), constant, op.get_in(0)) {
            (OpCode::CPUI_COPY, _, Some(input)) => from = input,
            (OpCode::CPUI_INT_ADD, Some(c), Some(input)) => {
                added = added.wrapping_add(c.get_offset());
                from = input;
            }
            _ => break,
        }
    }
    (Some(from), added & full)
}

/// `vn` as a counter of the loop at `head`, when its back-edge inputs all add
/// one constant step to it and its other inputs are constants, or with `moved` a
/// constant away from any value.
fn counter(fd: &Funcdata, vn: VarnodeId, head: BlockId, moved: bool) -> Option<Counter> {
    let value = fd.vbank().get(vn)?;
    let full = calc_mask(value.get_size());
    let op = fd.obank().get(value.get_def()?).filter(|o| o.code() == OpCode::CPUI_MULTIEQUAL)?;
    let graph = fd.bblocks_ref();
    let hb = graph.block(head);
    let n = op.num_input();
    if n < 2 || hb.size_in() != n || op.get_parent() != Some(head) {
        return None;
    }
    let mut inits = Vec::with_capacity(hb.size_in().max(0) as usize);
    let mut step: Option<uintb> = None;
    let mut carried: Vec<VarnodeId> = Vec::new();
    for i in 0..n {
        let input = strip(fd, op.get_in(i)?);
        if graph.dominates(head, Some(hb.get_in(i))) {
            let k = stepped(fd, input, vn, full)?;
            if step.is_some_and(|s| s != k) {
                return None;
            }
            step = Some(k);
            if !carried.contains(&input) {
                carried.push(input);
            }
            inits.push(None);
        } else {
            let start = placed(fd, input, full);
            if start.0.is_some() && !moved {
                return None;
            }
            inits.push(Some(start));
        }
    }
    Some(Counter { vn, full, inits, step: step?, carried })
}

/// The `MULTIEQUAL` outputs at the top of `head`.
fn header_phis(fd: &Funcdata, head: BlockId) -> Vec<VarnodeId> {
    let mut out = Vec::new();
    let mut cur = fd.bb_op_head(head);
    while let Some(id) = cur {
        let Some(op) = fd.obank().get(id).filter(|o| o.code() == OpCode::CPUI_MULTIEQUAL) else {
            break;
        };
        if out.len() >= MAX_HEADER_PHIS {
            break;
        }
        out.extend(op.get_out());
        cur = fd.bb_op_next(id);
    }
    out
}

/// The step `input` adds to the counter `vn`, as `vn + step`, when it is a
/// constant that moves it one way.
fn stepped(fd: &Funcdata, input: VarnodeId, vn: VarnodeId, full: uintb) -> Option<uintb> {
    let o = fd.obank().get(fd.vbank().get(input)?.get_def()?)?;
    if o.code() != OpCode::CPUI_INT_ADD {
        return None;
    }
    let (a, b) = (o.get_in(0)?, o.get_in(1)?);
    let k = fd.vbank().get(b).filter(|c| c.is_constant())?.get_offset() & full;
    (strip(fd, a) == vn && direction(k, full).is_some()).then_some(k)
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

    const FULL: uintb = 0x1f;

    /// Does `test` hold for `x`, reading `x` and `limit` signed when asked?
    fn holds(test: Test, limit: uintb, signed: bool, x: uintb) -> bool {
        let bias = if signed { (FULL >> 1) + 1 } else { 0 };
        let (x, l) = (x ^ bias, limit ^ bias);
        match test {
            Test::NotEqual => x != l,
            Test::Below => x < l,
            Test::AtLeast => x >= l,
        }
    }

    /// The first visit `test` fails at, simulated, or `None` within two
    /// periods of the five-bit value.
    fn simulate(test: Test, limit: uintb, signed: bool, first: uintb, step: uintb) -> Option<uintb> {
        (0..=2 * (FULL + 1)).find(|&m| !holds(test, limit, signed, first.wrapping_add(m * step) & FULL))
    }

    #[test]
    fn first_fail_is_the_first_failing_visit() {
        let mut found = 0;
        for test in [Test::NotEqual, Test::Below, Test::AtLeast] {
            for signed in [false, true] {
                for limit in 0..=FULL {
                    for first in 0..=FULL {
                        for step in 0..=FULL {
                            let got = first_fail(test, limit, signed, first, step, FULL);
                            if got.is_some() {
                                found += 1;
                                let want = simulate(test, limit, signed, first, step);
                                assert_eq!(got, want, "{test:?} {limit} signed {signed} first {first} step {step}");
                            }
                        }
                    }
                }
            }
        }
        assert!(found > 120_000, "{found}");
    }

    #[test]
    fn first_fail_declines_what_wraps_past_the_limit() {
        // for (u8 i = 0; i != 11; i += 2): steps over 11 forever.
        assert_eq!(first_fail(Test::NotEqual, 11, false, 0, 2, 0xff), None);
        // u8 i = 200; do { ... i += 3; } while (i != 11): reaches 11 only after wrapping.
        assert_eq!(first_fail(Test::NotEqual, 11, false, 203, 3, 0xff), None);
        // for (u8 i = 250; i != 4; i += 2) meets 4 after wrapping, past 255.
        assert_eq!(first_fail(Test::NotEqual, 4, false, 250, 2, 0xff), Some(5));
        assert_eq!(value_after(250, 2, 5, 0xff), None);
        // for (u8 i = 0; i < 255; i += 2): steps from 254 over 255 to 0.
        assert_eq!(first_fail(Test::Below, 255, false, 0, 2, 0xff), None);
        assert_eq!(first_fail(Test::Below, 255, false, 1, 2, 0xff), Some(127));
        // A signed count from -100 to 100 wraps through zero unsigned.
        let first = 0xffff_ff9c;
        assert_eq!(first_fail(Test::Below, 100, true, first, 1, 0xffff_ffff), Some(200));
        assert_eq!(value_after(first, 1, 200, 0xffff_ffff), None);
    }

    #[test]
    fn count_up_stops_at_the_limit() {
        let full = 0xffff_ffff;
        // for (i = 0; i != 368; i++), tested before and after the step.
        assert_eq!(first_fail(Test::NotEqual, 368, false, 0, 1, full), Some(368));
        assert_eq!(first_fail(Test::NotEqual, 368, false, 1, 1, full), Some(367));
        assert_eq!(value_after(0, 1, 367, full), Some(367));
        // for (i = 0; i <= 13; i++) in the body: visits 0..=13.
        let (test, limit, signed) = run_while(OpCode::CPUI_INT_SLESS, true, 14, full, false).unwrap();
        assert_eq!(first_fail(test, limit, signed, 0, 1, full), Some(14));
    }

    #[test]
    fn count_down_stops_before_wrapping() {
        let full = 0xffff_ffff_ffff_ffff;
        let minus2 = full - 1;
        // clang's `for (i = 127; i >= 0; i--)`: i and j = i - 1 step by -2,
        // looping while the stepped j differs from -2.
        let visits = first_fail(Test::NotEqual, minus2, false, 124, minus2, full).unwrap();
        assert_eq!(visits, 63);
        assert_eq!(value_after(126, minus2, visits, full), Some(126));
        assert_eq!(value_after(127, minus2, visits, full), Some(127));
        // One more visit would take j below zero.
        assert_eq!(value_after(126, minus2, visits + 1, full), None);
        // for (unsigned i = 15; i < 16; i--): the wrap past zero ends it.
        let minus1 = full;
        assert_eq!(first_fail(Test::Below, 16, false, 14, minus1, full), Some(15));
        assert_eq!(value_after(15, minus1, 15, full), Some(15));
        // for (u8 i = 7; i > 0; i -= 2): steps from 1 over 0 to 255.
        let (test, limit, signed) = run_while(OpCode::CPUI_INT_LESS, false, 0, 0xff, false).unwrap();
        assert_eq!(first_fail(test, limit, signed, 7, 0xfe, 0xff), None);
    }

    #[test]
    fn run_while_matches_the_comparison() {
        let codes = [
            OpCode::CPUI_INT_EQUAL,
            OpCode::CPUI_INT_NOTEQUAL,
            OpCode::CPUI_INT_LESS,
            OpCode::CPUI_INT_LESSEQUAL,
            OpCode::CPUI_INT_SLESS,
            OpCode::CPUI_INT_SLESSEQUAL,
        ];
        let signed_of = |x: uintb| if x > FULL >> 1 { x as i64 - (FULL as i64 + 1) } else { x as i64 };
        for code in codes {
            for left in [false, true] {
                for c in 0..=FULL {
                    for exit_when in [false, true] {
                        let Some((test, limit, signed)) = run_while(code, left, c, FULL, exit_when) else {
                            continue;
                        };
                        for t in 0..=FULL {
                            let (x, y) = if left { (t, c) } else { (c, t) };
                            let cmp = match code {
                                OpCode::CPUI_INT_EQUAL => x == y,
                                OpCode::CPUI_INT_NOTEQUAL => x != y,
                                OpCode::CPUI_INT_LESS => x < y,
                                OpCode::CPUI_INT_LESSEQUAL => x <= y,
                                OpCode::CPUI_INT_SLESS => signed_of(x) < signed_of(y),
                                _ => signed_of(x) <= signed_of(y),
                            };
                            assert_eq!(
                                cmp != exit_when,
                                holds(test, limit, signed, t),
                                "{code:?} left {left} c {c} exit {exit_when} t {t}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn value_after_keeps_the_counter_from_wrapping() {
        for init in 0..=FULL {
            for step in 0..=FULL {
                for visits in 0..=2 * FULL {
                    let Some(bound) = value_after(init, step, visits, FULL) else { continue };
                    for m in 0..=visits {
                        let v = init.wrapping_add(m * step) & FULL;
                        assert!(v <= bound, "init {init} step {step} visits {visits} m {m}");
                    }
                }
            }
        }
    }
}
