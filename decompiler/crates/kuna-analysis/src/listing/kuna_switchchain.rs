//! (kuna) `switchchain` — a jump table whose base or range check sits on the
//! way into a loop rather than next to the dispatch.
//!
//! # The gap
//!
//! A `switch` on a state its own case bodies set, inside a loop, is checked
//! once on the way in and dispatched on every iteration:
//!
//! ```text
//! cmp edi,8; ja out; test edx,edx; jle out    ; if (k > 8) ..; if (n <= 0) ..
//! lea r12,[rip+table]; ...; jmp head          ; the base, ahead of the loop
//! latch: ...                                  ; only the case bodies reach it
//! head: mov ecx,edi; movsxd rcx,[r12+rcx*4]; add rcx,r12; jmp rcx
//! ```
//!
//! [`super::kuna_switchtable`] looks for both next to the dispatch. The slice
//! for the base stops at the loop head, and the range check search stops at
//! the head or at the nearest check, which tests `n`. Every case body is
//! missing, though `decompile` reads the table: gcc 11 keeps the base next to
//! the dispatch but tests `n` last, clang 14 keeps the check but hoists the
//! base, and clang 21 and clang-cl hoist both.
//!
//! # The rules
//!
//! - A register the dispatch slice reads but could not follow
//!   ([`loop_base`]) takes the constant it holds on every decoded path into
//!   the slice's first read of it ([`reaching_constant`]): around the loop, a
//!   path that never writes it comes back to where it started. The table is
//!   read once the body has drained, so every path but those only the table
//!   reaches is decoded.
//! - With no range check next to the dispatch, the walk follows one decoded
//!   path up from the dispatch to the function's entry ([`chain_limit`]). The
//!   path falls through, or crosses a block head that one decoded branch
//!   enters and nothing decoded falls into. The bound is the one check on the
//!   path that compares the index; every other check on it compares a
//!   different register. The index and every compared register must hold the
//!   function's incoming values there: nothing on the path above writes them.
//!   A compiler knows nothing that relates two inputs, so every index value the
//!   check admits reaches the dispatch on that path, and the table has an
//!   entry for each. Code only the table reaches can only bring more values.
//!   A check of a copy, of memory, or of the index a second time gives no
//!   bound.
//! - A check wider than the case labels is not a table's length when the
//!   `default` is unreachable: the compiler then sizes the table by the
//!   labels, and the last entries read belong to whatever follows. Either
//!   rule's table is therefore read only when every entry is code in the
//!   dispatching function, between the known entries around it, and no other
//!   table the function dispatches through starts inside it
//!   ([`super::kuna_switchtable::Reach::within`]).

use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;
use kuna_sleigh::translate::Translate;

use super::kuna_switchflow::{sets, Entry, Selector, Sets};
use super::kuna_switchtable::{
    falls_through, feeders, guard_cases, is_constant, key_of, keys_overlap, leaving_branch, previous, Key, Val,
    MAX_GUARD_INSNS,
};
use super::xrefs::{decode, FullCapture, FullOp};

/// How many instructions [`reaching_constant`] reads over every path it
/// follows.
const MAX_BASE_INSNS: usize = 256;

/// How many instructions the path from the function's entry to the dispatch
/// may hold.
const MAX_CHAIN_INSNS: usize = 128;

/// How far below its first read a register the slice could not follow is
/// read again: a delta table's `add rcx, r12` after `movsxd rcx, [r12+rcx*4]`.
const MAX_READ_RUN: usize = 32;

/// The constants of the registers in `need` that the dispatch slice (`slice`,
/// in execution order, up to the jump at `from`) reads but could not follow.
/// Each is the value on every decoded path into the slice's first read of it
/// ([`reaching_constant`]), where nothing from that read down to the jump
/// writes it or is entered by a branch.
#[allow(clippy::too_many_arguments)]
pub(super) fn loop_base(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data: Option<&Rc<AddrSpace>>,
    decoded: &dyn Fn(u64) -> bool,
    entered: &dyn Fn(u64) -> Entry,
    preserved: &[(u64, u64)],
    slice: &[(u64, Vec<FullOp>)],
    need: &[Key],
    from: u64,
) -> Vec<(Key, Val)> {
    let mut vals = Vec::new();
    for &key in need.iter().filter(|k| matches!(k, Key::Reg(..))) {
        let reads = |ops: &[FullOp]| ops.iter().flat_map(|op| &op.ins).any(|vn| key_of(vn, data).is_some_and(|k| keys_overlap(k, key)));
        let Some(&(first, _)) = slice.iter().find(|(_, ops)| reads(ops)) else { continue };
        if !holds_down(translate, code_space, data, entered, preserved, first, from, key) {
            continue;
        }
        if let Some(c) = reaching_constant(translate, code_space, data, decoded, entered, preserved, key, first) {
            vals.push((key, Val::Const(c)));
        }
    }
    vals
}

/// Whether `key` keeps its value from the instruction at `at` down to the
/// jump at `from`, over a straight run no branch enters.
#[allow(clippy::too_many_arguments)]
fn holds_down(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data: Option<&Rc<AddrSpace>>,
    entered: &dyn Fn(u64) -> Entry,
    preserved: &[(u64, u64)],
    at: u64,
    from: u64,
    key: Key,
) -> bool {
    let mut cap = FullCapture::default();
    let mut cur = at;
    for _ in 0..MAX_READ_RUN {
        if cur == from {
            return true;
        }
        let Some(len) = decode(translate, cur, code_space, &mut cap) else { return false };
        if sets(cap.ops(), key, data, preserved) != Sets::Keeps || !falls_through(cap.ops()) {
            return false;
        }
        cur = cur.wrapping_add(u64::from(len));
        if entered(cur) != Entry::Unentered {
            return false;
        }
    }
    false
}

/// The constant register `key` holds just before the instruction at `at` on
/// every decoded path into it. Each path is followed up, through the
/// instruction that falls into an address and every decoded branch into it,
/// to an instruction that sets the register to the constant, or back to an
/// address already followed. Any other write, a call the calling convention
/// does not preserve it across, a function entry, an address more than two
/// branches enter, or one nothing decoded reaches declines.
#[allow(clippy::too_many_arguments)]
pub(super) fn reaching_constant(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data: Option<&Rc<AddrSpace>>,
    decoded: &dyn Fn(u64) -> bool,
    entered: &dyn Fn(u64) -> Entry,
    preserved: &[(u64, u64)],
    key: Key,
    at: u64,
) -> Option<u64> {
    let mut cap = FullCapture::default();
    let mut pending = vec![at];
    let mut seen: Vec<u64> = Vec::new();
    let mut held: Option<u64> = None;
    while let Some(p) = pending.pop() {
        if seen.contains(&p) {
            continue;
        }
        if seen.len() >= MAX_BASE_INSNS {
            return None;
        }
        seen.push(p);
        let mut into: Vec<u64> = match entered(p) {
            Entry::Unentered => Vec::new(),
            Entry::One(src) => vec![src],
            Entry::Many { first, last, count: 2 } => vec![first, last],
            _ => return None,
        };
        let above = previous(decoded, p).filter(|&q| {
            decode(translate, q, code_space, &mut cap)
                .is_some_and(|len| q.wrapping_add(u64::from(len)) == p && falls_through(cap.ops()))
        });
        into.extend(above);
        if into.is_empty() {
            return None;
        }
        for q in into {
            decode(translate, q, code_space, &mut cap)?;
            match sets(cap.ops(), key, data, preserved) {
                Sets::Keeps => pending.push(q),
                Sets::To(c) if held.is_none_or(|h| h == c) => held = Some(c),
                _ => return None,
            }
        }
    }
    held
}

/// One step of the path [`chain_limit`] follows: the instruction, its p-code,
/// and whether control reaches the step below it by this instruction's branch
/// rather than by falling through.
struct Step {
    at: u64,
    ops: Vec<FullOp>,
    len: u32,
    branches: bool,
}

/// The case count the range check on a decoded path from the function's entry
/// to the jump at `from` states, when it is the only check of the index on the
/// path and every check is of the function's incoming values. `index` is the
/// addend of the table-address sum the fold could not value.
#[allow(clippy::too_many_arguments)]
pub(super) fn chain_limit(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data: Option<&Rc<AddrSpace>>,
    decoded: &dyn Fn(u64) -> bool,
    entered: &dyn Fn(u64) -> Entry,
    preserved: &[(u64, u64)],
    from: u64,
    index: (u64, usize, Key),
    max_entries: usize,
) -> Option<usize> {
    let path = entry_path(translate, code_space, decoded, entered, from)?;
    let mut selector = Selector::new(Some(index), None);
    // A conditional branch whose condition an instruction above computes:
    // (its step, its `CBRANCH`, the registers the condition reads, whether its
    // taken arm is the path).
    let mut pending: Option<(usize, usize, Vec<Key>, bool)> = None;
    // Each check, as (the step of its comparison, the registers it compares).
    let mut checks: Vec<(usize, Vec<Key>)> = Vec::new();
    let mut bound: Option<(usize, usize, Vec<Key>)> = None;
    for (i, step) in path.iter().enumerate() {
        let ops = step.ops.as_slice();
        if let Some((b, cbranch, reads, entering)) = pending.take() {
            let written: Vec<Key> = ops
                .iter()
                .filter_map(|op| op.out.as_ref().and_then(|vn| key_of(vn, data)))
                .filter(|w| reads.iter().any(|r| keys_overlap(*r, *w)))
                .collect();
            if written.is_empty() {
                pending = Some((b, cbranch, reads, entering));
            } else {
                let (compared, feeding) = feeders(ops, written, data);
                let regs = feeding.iter().all(|&f| ops[f].opcode != OpCode::CPUI_LOAD)
                    && compared.iter().all(|k| matches!(k, Key::Reg(..)));
                let index = selector.key()?;
                if !regs || compared.is_empty() {
                    return None;
                }
                if compared.iter().any(|k| keys_overlap(*k, index)) {
                    if bound.is_some() {
                        return None;
                    }
                    let n = guard_cases(ops, &feeding, &path[b].ops, cbranch, data, max_entries, entering, true, None)?;
                    bound = Some((i, n, vec![index]));
                } else {
                    checks.push((i, compared));
                }
            }
        }
        if i > 0 {
            let below = path[i - 1].at;
            let branch = if step.branches {
                step.ops.iter().position(|op| {
                    op.opcode == OpCode::CPUI_CBRANCH && op.ins.first().is_some_and(|d| !is_constant(d) && d.offset == below)
                })
            } else {
                leaving_branch(ops, step.at, step.len)
            };
            if let Some(cbranch) = branch {
                let want: Vec<Key> = ops[cbranch].ins.get(1).and_then(|vn| key_of(vn, data)).into_iter().collect();
                let (reads, _) = feeders(&ops[..cbranch], want, data);
                let index = selector.key()?;
                if pending.is_some() || reads.is_empty() || reads.iter().any(|k| keys_overlap(*k, index)) {
                    return None;
                }
                pending = Some((i, cbranch, reads, step.branches));
            }
        }
        selector.step(step.at, ops, data, preserved);
    }
    let (at, n, index) = bound?;
    if pending.is_some() || n > max_entries {
        return None;
    }
    // Every compared register holds what the function was entered with.
    let unwritten = |from: usize, keys: &[Key]| {
        path[from + 1..].iter().all(|s| keys.iter().all(|&k| sets(&s.ops, k, data, preserved) == Sets::Keeps))
    };
    let inputs = unwritten(at, &index)
        && checks.iter().all(|(i, keys)| unwritten(*i, keys) && !keys.iter().any(|k| keys_overlap(*k, index[0])));
    inputs.then_some(n)
}

/// A decoded path from a function's entry down to the jump at `from`, last
/// step first. Each step goes up to the instruction that falls into it where
/// no decoded branch enters it, or, where nothing decoded falls into it, to the
/// one decoded branch into it.
fn entry_path(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    decoded: &dyn Fn(u64) -> bool,
    entered: &dyn Fn(u64) -> Entry,
    from: u64,
) -> Option<Vec<Step>> {
    let mut cap = FullCapture::default();
    let mut path: Vec<Step> = Vec::new();
    let mut cur = from;
    let mut branches = false;
    while path.len() < MAX_CHAIN_INSNS {
        if path.iter().any(|s| s.at == cur) {
            return None;
        }
        let len = decode(translate, cur, code_space, &mut cap)?;
        let ops = cap.ops().to_vec();
        if let Some(below) = path.last().map(|s| s.at) {
            let reaches = if branches {
                ops.iter().any(|op| {
                    matches!(op.opcode, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH)
                        && op.ins.first().is_some_and(|d| !is_constant(d) && d.offset == below)
                })
            } else {
                cur.wrapping_add(u64::from(len)) == below && falls_through(&ops)
            };
            if !reaches {
                return None;
            }
        }
        path.push(Step { at: cur, ops, len, branches });
        if entered(cur) == Entry::Several {
            return Some(path);
        }
        let above = previous(decoded, cur).filter(|&q| {
            decode(translate, q, code_space, &mut cap)
                .is_some_and(|l| q.wrapping_add(u64::from(l)) == cur && falls_through(cap.ops()))
        });
        (cur, branches) = match (above, entered(cur)) {
            (Some(q), Entry::Unentered) => (q, false),
            (None, Entry::One(src)) => (src, true),
            _ => return None,
        };
    }
    None
}

/// The case count every decoded branch into `at` states, given how the walk
/// saw `at` entered (`ways`), when each is a range check of the index register
/// `key` that sends the dispatch's values to `at` ([`entering_check`]).
#[allow(clippy::too_many_arguments)]
pub(super) fn checked_ways_in(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data: Option<&Rc<AddrSpace>>,
    decoded: &dyn Fn(u64) -> bool,
    entered: &dyn Fn(u64) -> Entry,
    preserved: &[(u64, u64)],
    ways: Entry,
    at: u64,
    key: Key,
    max_entries: usize,
) -> Option<usize> {
    let sources = match ways {
        Entry::One(src) => vec![src],
        Entry::Many { first, last, count: 2 } => vec![first, last],
        _ => return None,
    };
    let mut count = None;
    for src in sources {
        let n = entering_check(translate, code_space, data, decoded, entered, preserved, src, at, key, max_entries)?;
        if count.is_some_and(|c| c != n) {
            return None;
        }
        count = Some(n);
    }
    count
}

/// The case count the conditional branch at `src` into `head` states when it
/// is an exact range check of `key` ([`guard_cases`]): the comparison is in
/// the branch's own instruction, or in the nearest one above it that writes
/// what the condition reads, over a straight run no branch enters. Nothing
/// from the comparison to the branch writes `key`, and the comparison reads
/// registers only, one of them `key`.
#[allow(clippy::too_many_arguments)]
fn entering_check(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data: Option<&Rc<AddrSpace>>,
    decoded: &dyn Fn(u64) -> bool,
    entered: &dyn Fn(u64) -> Entry,
    preserved: &[(u64, u64)],
    src: u64,
    head: u64,
    key: Key,
    max_entries: usize,
) -> Option<usize> {
    let mut cap = FullCapture::default();
    decode(translate, src, code_space, &mut cap)?;
    let branch = cap.ops().to_vec();
    let at = branch.iter().rposition(|op| {
        op.opcode == OpCode::CPUI_CBRANCH && op.ins.first().is_some_and(|d| !is_constant(d) && d.offset == head)
    })?;
    if sets(&branch[..at], key, data, preserved) != Sets::Keeps {
        return None;
    }
    let bounds = |ops: &[FullOp], compared: &[Key], feeding: &[usize]| {
        compared.iter().all(|k| matches!(k, Key::Reg(..)))
            && compared.iter().any(|k| keys_overlap(*k, key))
            && feeding.iter().all(|&f| ops[f].opcode != OpCode::CPUI_LOAD)
    };
    let want: Vec<Key> = branch[at].ins.get(1).and_then(|vn| key_of(vn, data)).into_iter().collect();
    let (reads, feeding) = feeders(&branch[..at], want, data);
    if let Some(n) = guard_cases(&[], &feeding, &branch, at, data, max_entries, true, true, None) {
        return bounds(&branch, &reads, &feeding).then_some(n);
    }
    let reads: Vec<Key> = reads.into_iter().filter(|k| matches!(k, Key::Reg(..))).collect();
    let mut ends_at = src;
    for _ in 0..MAX_GUARD_INSNS {
        if entered(ends_at) != Entry::Unentered {
            return None;
        }
        let above = previous(decoded, ends_at)?;
        let len = decode(translate, above, code_space, &mut cap)?;
        let ops = cap.ops();
        if above.wrapping_add(u64::from(len)) != ends_at || !falls_through(ops) {
            return None;
        }
        if sets(ops, key, data, preserved) != Sets::Keeps {
            return None;
        }
        let writes = ops.iter().filter_map(|op| op.out.as_ref().and_then(|vn| key_of(vn, data)));
        let written: Vec<Key> = writes.filter(|w| reads.iter().any(|r| keys_overlap(*r, *w))).collect();
        if !written.is_empty() {
            let (compared, feeding) = feeders(ops, written, data);
            let n = guard_cases(ops, &feeding, &branch, at, data, max_entries, true, true, None)?;
            return bounds(ops, &compared, &feeding).then_some(n);
        }
        ends_at = above;
    }
    None
}
