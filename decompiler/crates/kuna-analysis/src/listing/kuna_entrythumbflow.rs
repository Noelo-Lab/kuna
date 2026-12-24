//! (kuna `entrythumbflow`) Entry-reachable Thumb decode context for a mixed
//! ARM image whose container entry carries the Thumb bit but whose machine word
//! makes no whole-image mode claim (PE `IMAGE_FILE_MACHINE_ARM` and
//! `ARMTHUMB_MIXED`, as a UEFI TE carries them).
//!
//! The entry bit proves the mode at one address. Ghidra's disassembler carries
//! that context along the flow it follows; kuna's decompiler reads context per
//! address from the `ContextDatabase` and follows nothing, so the same walk is
//! run here once, at the analysis commit, and its result is published as
//! bounded [`ContextPaint`] ranges: exactly the instruction bytes the walk
//! decoded as Thumb, never a whole section. Flow is followed through
//! fall-through, direct branches, and direct mode-preserving `BL` calls; an
//! interworking `BLX` target keeps the mode its own encoding selects.
//!
//! The walk is bounded by [`MAX_INSTRUCTIONS`]. Reaching the bound is not an
//! error: the ranges walked so far are still published, the caller is told
//! ([`EntryThumbFlow::truncated`]) so it can say so once, and the code beyond
//! the walked ranges decodes with the language default (A32), which is what an
//! even entry would have produced anyway; `--isa thumb` covers a wholly Thumb
//! image.
//!
//! The walk covers file-backed bytes and successfully materialized overlays.
//! A mapped tail the loader zero-fills decodes as two-byte Thumb no-ops, which
//! would march the walk to the section end, so the caller hands it file-backed
//! extents plus initialized overlay spans. An unconditional direct call to a
//! callee the enabled load-time facts know never returns has no fall-through;
//! an IT guard still leaves the condition-false path reachable.
//!
//! Decoding needs the context set before the bytes are read, so the walk runs
//! inside a private [`kuna_sleigh::kuna_contextscope::ContextScope`] when the
//! translator provides one (protecting `TMode` while rolling back all context
//! changes and split points on drop). For translators without a context scope,
//! it falls back to seeding `TMode` over every executable range, decoding with
//! `TMode` writes masked, and restoring every saved run on exit (where
//! `set_variable_region` leaves its "definitively set" mark on touched words).
//!
//! [`entry_mode_flow`] runs the same walk in either mode, for a function entry a
//! caller declares with its mode (`ConsoleProgram::seed_function`).
//!
//! [`entry_context_flow`], which serves those seeds, also holds back the
//! instruction after an unconditional direct call until the walk shows the
//! callee can return. A stripped image names no no-return function, and the
//! bytes after a call to one are often another function in another mode.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;

use crate::listing::classify::classify;
use crate::listing::decode::decode_one;
use crate::listing::kuna_armwalkmode::{ReturnSearch, return_evidence};
use crate::pass::ContextPaint;

/// The instruction budget of one walk.
pub const MAX_INSTRUCTIONS: usize = 4096;

const TMODE: &[u8] = b"TMode";

/// What the walk found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EntryThumbFlow {
    /// The merged, bounded `TMode` ranges the walk decoded.
    pub paints: Vec<ContextPaint>,
    /// The walk stopped at [`MAX_INSTRUCTIONS`] with work remaining.
    pub truncated: bool,
}

/// What [`entry_context_flow`] found.
#[non_exhaustive]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EntryContextFlow {
    /// The merged, bounded `(start, end)` instruction spans the walk decoded.
    pub spans: Vec<(u64, u64)>,
    /// The walk stopped at [`MAX_INSTRUCTIONS`] with work remaining.
    pub truncated: bool,
}

/// Walk the flow reachable from the (already even) `entry` decoding as Thumb,
/// inside the executable `ranges` (`(start, size)`), and report the decoded
/// instruction ranges as `TMode=1` paints. A language without a `TMode`
/// context variable yields an empty result.
pub fn entry_thumb_flow(
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    ranges: &[(u64, u64)],
    entry: u64,
    noreturn: &[u64],
) -> KunaResult<EntryThumbFlow> {
    entry_mode_flow(arch, code_space, ranges, entry, true, noreturn)
}

/// [`entry_thumb_flow`] in either mode inside the executable `ranges`
/// (`(start, size)`): the walk decodes as Thumb when `thumb` holds and as A32
/// otherwise, and reports `TMode` paints of that value.
pub fn entry_mode_flow(
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    ranges: &[(u64, u64)],
    entry: u64,
    thumb: bool,
    noreturn: &[u64],
) -> KunaResult<EntryThumbFlow> {
    let mode = u32::from(thumb);
    let flow =
        context_flow(arch, code_space, ranges, entry, &[("TMode", mode)], noreturn, false)?;
    Ok(EntryThumbFlow {
        paints: flow
            .spans
            .into_iter()
            .map(|(addr, end)| ContextPaint { addr, end: Some(end), var: "TMode", value: mode })
            .collect(),
        truncated: flow.truncated,
    })
}

/// Walk the flow reachable from `entry` inside executable `ranges`
/// (`(start, size)`) with the SLEIGH processor-context overrides in `context`
/// applied and protected against decode-time writes, and report the merged
/// instruction spans decoded.
///
/// If any variable in `context` is not registered by the active language, this
/// returns an empty result without modifying the context database. If the same
/// variable appears more than once in `context`, the last value wins.
pub fn entry_context_flow(
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    ranges: &[(u64, u64)],
    entry: u64,
    context: &[(&str, u32)],
    noreturn: &[u64],
) -> KunaResult<EntryContextFlow> {
    context_flow(arch, code_space, ranges, entry, context, noreturn, true)
}

/// [`entry_context_flow`], holding each direct call's fall-through until its
/// callee is shown to return when `hold_calls` is set.
fn context_flow(
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    ranges: &[(u64, u64)],
    entry: u64,
    context: &[(&str, u32)],
    noreturn: &[u64],
    hold_calls: bool,
) -> KunaResult<EntryContextFlow> {
    if context.is_empty() {
        return Ok(EntryContextFlow::default());
    }
    let mut ranges: Vec<(u64, u64)> = ranges
        .iter()
        .filter_map(|&(start, size)| {
            let end = start.checked_add(size)?;
            (size != 0).then_some((start, end))
        })
        .collect();
    merge_ranges(&mut ranges);
    if range_holding(&ranges, entry).is_none() {
        return Ok(EntryContextFlow::default());
    }
    let addr_at = |offset: u64| Address::new(Rc::clone(code_space), offset);
    // Deduplicate with last-wins so `expected` matches the final painted value
    // even when a direct caller passes duplicate variable names.
    let mut effective: Vec<(&str, kuna_sleigh::globalcontext::ContextBitRange, u32)> =
        Vec::with_capacity(context.len());
    for &(var, value) in context {
        let Ok(bits) = arch.with_context_db_mut(|db| db.get_variable(var.as_bytes())) else {
            return Ok(EntryContextFlow::default());
        };
        if let Some(existing) = effective.iter_mut().find(|(name, _, _)| *name == var) {
            existing.2 = value;
        } else {
            effective.push((var, bits, value));
        }
    }
    let bit_expected: Vec<(kuna_sleigh::globalcontext::ContextBitRange, u32)> =
        effective.iter().map(|&(_, bits, value)| (bits, value)).collect();

    let alignment = walk_alignment(arch, code_space, entry, context);
    let translate = arch.translate();
    let (mut painted, truncated) = if let Some(scope) = translate.context_scope() {
        for &(start, end) in &ranges {
            for &(var, _, value) in &effective {
                arch.with_context_db_mut(|db| {
                    db.set_variable_region(var.as_bytes(), &addr_at(start), &addr_at(end), value)
                })?;
            }
        }
        for &(var, _, _) in &effective {
            scope.protect_variable(var.as_bytes())?;
        }
        walk_from_entry(
            arch, code_space, &ranges, entry, alignment, &bit_expected, noreturn, hold_calls,
        )
    } else {
        // Every fallible READ happens before the first write, so a language that
        // lacks any requested context variable leaves the database untouched.
        let mut saved: Vec<(&str, Vec<(u64, u64, u32)>)> = Vec::with_capacity(effective.len());
        for &(var, _, _) in &effective {
            let mut var_saved = Vec::new();
            for &(start, end) in &ranges {
                let Some(runs) = context_runs(arch, code_space, var.as_bytes(), start, end) else {
                    return Ok(EntryContextFlow::default());
                };
                var_saved.extend(runs);
            }
            saved.push((var, var_saved));
        }
        let walked = ranges
            .iter()
            .try_for_each(|&(start, end)| {
                for &(var, _, value) in &effective {
                    arch.with_context_db_mut(|db| {
                        db.set_variable_region(
                            var.as_bytes(),
                            &addr_at(start),
                            &addr_at(end),
                            value,
                        )
                    })?;
                }
                Ok::<(), kuna_base::error::KunaError>(())
            })
            .map(|()| {
                let mut saved_masks: Vec<(usize, u32)> = Vec::new();
                for &(_, bits, _) in &effective {
                    let word = bits.get_word() as usize;
                    let current = translate.set_context_write_mask(word, u32::MAX);
                    if !saved_masks.iter().any(|&(w, _)| w == word) {
                        saved_masks.push((word, current));
                    }
                    translate.set_context_write_mask(
                        word,
                        current & !(bits.get_mask() << bits.get_shift()),
                    );
                }
                let walked = walk_from_entry(
                    arch,
                    code_space,
                    &ranges,
                    entry,
                    alignment,
                    &bit_expected,
                    noreturn,
                    hold_calls,
                );
                for (word, mask) in saved_masks {
                    translate.set_context_write_mask(word, mask);
                }
                walked
            });
        for (var, runs) in &saved {
            for &(start, end, value) in runs {
                arch.with_context_db_mut(|db| {
                    db.set_variable_region(var.as_bytes(), &addr_at(start), &addr_at(end), value)
                })?;
            }
        }
        walked?
    };

    merge_ranges(&mut painted);
    Ok(EntryContextFlow { spans: painted, truncated })
}

/// Instruction alignment for `entry` under `context`. Languages with a
/// compressed-mode context register (`TMode` on ARM32, `ISA_MODE` on MIPS,
/// `vle` on PowerPC) report the compressed alignment from the translator and
/// require 4-byte alignment in their standard (`0`) mode.
fn walk_alignment(
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    entry: u64,
    context: &[(&str, u32)],
) -> u64 {
    let base = arch.translate().get_alignment().max(1) as u64;
    let compressed_var = if crate::loadimage_object::is_arm32_language(&arch.archid) {
        Some("TMode")
    } else if arch.archid.starts_with("MIPS:") {
        Some("ISA_MODE")
    } else if arch.archid.starts_with("PowerPC:") {
        Some("vle")
    } else {
        None
    };
    let Some(var) = compressed_var else {
        return base;
    };
    let value = context
        .iter()
        .rev()
        .find_map(|&(name, val)| (name == var).then_some(val))
        .or_else(|| {
            let probe = Address::new(Rc::clone(code_space), entry);
            arch.with_context_db(|db| db.get_variable_value(var.as_bytes(), &probe).ok())
        });
    match value {
        Some(0) => base.max(4),
        Some(_) => base.max(2),
        None => base,
    }
}

/// Mask clearing a branch/call target's ISA mode bit on architectures that
/// encode mode in bit 0 (ARM32 Thumb, MIPS16/microMIPS). Byte-aligned ISAs
/// such as x86 keep bit 0 intact.
fn target_isa_mask(arch: &Architecture) -> u64 {
    if crate::loadimage_object::is_arm32_language(&arch.archid) || arch.archid.starts_with("MIPS:") {
        !1
    } else {
        !0
    }
}

/// Merge overlapping and adjacent half-open ranges, preserving every gap.
fn merge_ranges(ranges: &mut Vec<(u64, u64)>) {
    ranges.sort_unstable();
    let mut count = 0;
    for index in 0..ranges.len() {
        let (start, end) = ranges[index];
        if count > 0 && start <= ranges[count - 1].1 {
            ranges[count - 1].1 = ranges[count - 1].1.max(end);
        } else {
            ranges[count] = (start, end);
            count += 1;
        }
    }
    ranges.truncate(count);
}

/// The end of the executable range holding `addr`, if one does.
fn range_holding(ranges: &[(u64, u64)], addr: u64) -> Option<u64> {
    ranges
        .iter()
        .find_map(|&(start, end)| (addr >= start && addr < end).then_some(end))
}

/// The return-search budget of one walk; past it a callee is taken to return.
const RETURN_SEARCH_BUDGET: usize = 1 << 22;

/// The held calls and the flow between decoded instructions they are judged by.
#[derive(Default)]
struct HeldCalls {
    /// Each decoded instruction's followed successors and whether it returns.
    flow: BTreeMap<u64, (bool, Vec<u64>)>,
    /// Call address to its callee and fall-through.
    held: BTreeMap<u64, (u64, u64)>,
    returns: ReturnSearch<u64>,
    budget: usize,
}

impl HeldCalls {
    /// Release the fall-through of every held call whose callee reaches a
    /// return. A callee the walk could not decode at its entry, and one that
    /// reaches a held call of itself, are taken to return.
    fn release(&mut self) -> Vec<u64> {
        let (flow, held, returns) = (&self.flow, &self.held, &mut self.returns);
        let budget = &mut self.budget;
        let mut verdicts: BTreeMap<u64, bool> = BTreeMap::new();
        let ready: Vec<u64> = held
            .iter()
            .filter(|&(_, &(callee, _))| {
                *verdicts.entry(callee).or_insert_with(|| {
                    !flow.contains_key(&callee)
                        || returns.find(callee, budget, true, |at, next| {
                            let Some((returns, successors)) = flow.get(&at) else { return false };
                            next.extend(successors);
                            *returns || held.get(&at).is_some_and(|&(inner, _)| inner == callee)
                        })
                })
            })
            .map(|(&at, _)| at)
            .collect();
        let mut released = Vec::with_capacity(ready.len());
        for at in ready {
            let Some((_, fall_through)) = self.held.remove(&at) else { continue };
            if let Some((_, successors)) = self.flow.get_mut(&at) {
                successors.push(fall_through);
            }
            released.push(fall_through);
        }
        released
    }
}

/// Decode from `entry` with the seed in place, following fall-through, direct
/// branches, and direct calls whose SLEIGH `globalset` commits do not switch
/// any overridden context variable at the target, and report the instruction
/// ranges decoded plus whether the budget stopped the walk.
///
/// Infallible by construction: an address that will not decode, or whose
/// instruction leaves its range, ends that path rather than the walk, so the
/// caller's restore is never skipped.
#[allow(clippy::too_many_arguments)]
fn walk_from_entry(
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    ranges: &[(u64, u64)],
    entry: u64,
    alignment: u64,
    context_bits: &[(kuna_sleigh::globalcontext::ContextBitRange, u32)],
    noreturn: &[u64],
    hold_calls: bool,
) -> (Vec<(u64, u64)>, bool) {
    let translate = arch.translate();
    let isa_mask = target_isa_mask(arch);
    let mut pending = vec![entry];
    let mut visited = BTreeSet::new();
    let mut painted: Vec<(u64, u64)> = Vec::new();
    let mut calls = HeldCalls { budget: RETURN_SEARCH_BUDGET, ..HeldCalls::default() };
    loop {
        let Some(addr) = pending.pop() else {
            pending = calls.release();
            if pending.is_empty() {
                break;
            }
            continue;
        };
        if !addr.is_multiple_of(alignment) || visited.contains(&addr) {
            continue;
        }
        let Some(end) = range_holding(ranges, addr) else {
            continue;
        };
        if visited.len() >= MAX_INSTRUCTIONS {
            return (painted, true);
        }
        visited.insert(addr);
        let Ok(decoded) = decode_one(translate, addr, code_space, false, false) else {
            continue;
        };
        let Some(instruction_end) = addr.checked_add(u64::from(decoded.len)) else {
            continue;
        };
        if decoded.len == 0 || instruction_end > end {
            continue;
        }
        painted.push((addr, instruction_end));
        let commits = translate.last_context_commits();
        let preserves_context = |target: u64| {
            let masked = target & isa_mask;
            !commits.iter().any(|commit| {
                commit.addr.get_space().is_some_and(|sp| Rc::ptr_eq(sp, code_space))
                    && (commit.addr.get_offset() & isa_mask) == masked
                    && context_bits.iter().any(|&(bits, expected)| {
                        let field_mask = bits.get_mask() << bits.get_shift();
                        commit.word == bits.get_word()
                            && (commit.mask & field_mask) == field_mask
                            && ((commit.value >> bits.get_shift()) & bits.get_mask()) != expected
                    })
            })
        };
        let classified = classify(&decoded.ops, addr, decoded.len);
        for &target in classified.calls() {
            if preserves_context(target) {
                pending.push(target & isa_mask);
            }
        }
        // A branch into the other mode leaves this flow as a return does.
        let mut leaves = return_evidence(classified.flow, true);
        let mut successors = Vec::new();
        for &target in classified.branches() {
            if preserves_context(target) {
                successors.push(target & isa_mask);
            } else {
                leaves = true;
            }
        }
        pending.extend(&successors);
        // Only an unconditional no-return call removes fall-through. A
        // predicated call (such as an ARM IT guard) leaves fall-through live.
        let returns = classified.flow.is_conditional
            || !matches!(classified.calls(), [target] if noreturn.contains(&(target & isa_mask)));
        if let Some(fall_through) = classified.fall_through.filter(|_| returns) {
            match classified.calls() {
                &[target]
                    if hold_calls
                        && !classified.flow.is_conditional
                        && preserves_context(target) =>
                {
                    calls.held.insert(addr, (target & isa_mask, fall_through));
                }
                _ => {
                    successors.push(fall_through);
                    pending.push(fall_through);
                }
            }
        }
        if hold_calls {
            calls.flow.insert(addr, (leaves, successors));
        }
    }
    (painted, false)
}

/// The `TMode` values already recorded across `[start, end)`, as
/// `(start, end, value)` runs, so the seed can be undone exactly rather than
/// flattened to whatever held at the range start. `None` when the active
/// language registers no `TMode` at all.
pub fn tmode_runs(
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    start: u64,
    end: u64,
) -> Option<Vec<(u64, u64, u32)>> {
    context_runs(arch, code_space, TMODE, start, end)
}

/// The values of SLEIGH context variable `var` already recorded across
/// `[start, end)`, as `(start, end, value)` runs. `None` when the active
/// language does not register `var`.
pub fn context_runs(
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    var: &[u8],
    start: u64,
    end: u64,
) -> Option<Vec<(u64, u64, u32)>> {
    let mut runs = Vec::new();
    let mut addr = start;
    while addr < end {
        let probe = Address::new(Rc::clone(code_space), addr);
        let (value, bound) = arch.with_context_db_mut(|db| {
            let value = db.get_variable_value(var, &probe).ok()?;
            let (_, _, last) = db.get_context_bounds(&probe);
            Some((value, last))
        })?;
        // `bound` is the inclusive last offset the region covers; a region that
        // runs to the top of the space, or one that somehow ends at `addr`,
        // must still advance the cursor.
        let run_end = bound.saturating_add(1).max(addr + 1).min(end);
        runs.push((addr, run_end, value));
        addr = run_end;
    }
    Some(runs)
}
