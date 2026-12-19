//! (kuna `rawdiscover`) Function discovery for a headerless raw image.
//!
//! `--raw-image` loads a file that carries no object header, so the whole
//! discovery tier declines: [`crate::passes::run_listing_consumers`] opens with
//! `parse_object(bytes)` and every seed oracle under it reads an `object::File`
//! — a symbol table, an exception table, a section list. A raw image has none
//! of them, and the inventory is therefore exactly the `--entry` addresses the
//! caller typed. On a 147 KiB firmware image with one entry that is a single
//! "function" spanning the whole file.
//!
//! Neither of the two things that actually find functions needs that metadata:
//!
//! 1. the recursive descent ([`crate::listing::walk`]) follows direct call
//!    targets from the seeds and promotes each to an entry;
//! 2. a **linear call-target sweep** over the executable bytes, which decodes
//!    straight through the image and collects the target of every direct call
//!    it sees, then hands those to the descent as additional roots.
//!
//! The descent alone recovers only the seeds' direct-call closure. On firmware
//! that dispatches through pointer tables and interrupt vectors that is a small
//! fraction of the image — on the 147 KiB ATWINC1500 image this was written
//! against, one entry reaches 21 of about 555 functions. The sweep is what
//! reaches the rest, and a call target is a strong claim: it is an address some
//! instruction names as a subroutine, not a byte pattern that resembles one.
//!
//! The sweep decodes bytes that may be data, and data decodes as *something*,
//! so a junk "call" can mint a junk entry. Three things bound that: a target
//! must land inside the executable ranges, the sweep resynchronizes on the
//! instruction alignment after a failed decode rather than cascading, and every
//! surviving root is then re-walked by the descent, which decodes it for real.
//! An MS-DOS executable, whose load module is mostly data, also hands the
//! sweep its relocations ([`super::kuna_mzsweep`]). `--define-function`
//! remains the way to assert a boundary neither oracle found.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::kuna_fasthash::FxHashSet;
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
use kuna_sleigh::translate::{PcodeEmit, Translate};

use crate::listing::classify::classify;
use crate::listing::decode::decode_ops;
use crate::listing::kuna_dosexit::{self, DosExits};
use crate::listing::kuna_mzsweep::{self, MzEvidence, SweepRun};
use crate::listing::kuna_rawextent;
use crate::listing::{Listing, ListingDetail};

/// What [`discover`] finds in a raw image.
pub struct RawDiscovery {
    /// Every function entry, sorted.
    pub entries: Vec<u64>,
    /// The DOS exits of the code the descent decoded ([`kuna_dosexit`]).
    pub dos_exits: DosExits,
    /// Proven x86 real-mode or ARM32 flow ends; absent entries keep the clip.
    pub flow_ends: Option<BTreeMap<u64, u64>>,
    /// Evidence for reads of direct Thumb call results.
    pub call_returns: kuna_decomp::kuna_callerreads::RawThumbCallReturns,
    /// Bounded mode changes reached through the raw ARM32 seeds' control flow.
    pub mode_paints: Vec<crate::pass::ContextPaint>,
    /// The instruction/function partition, when there was anything to walk
    /// and no entry-only ARM32 declaration resumed (consumed) it. A raw ARM32
    /// input's partition is decoded in the modes `mode_paints` gives.
    pub listing: Option<Listing>,
}

/// Caller-seeded decode-context evidence passed to raw discovery alongside the
/// ordinary seeds. Empty by default, leaving discovery unchanged.
#[derive(Debug, Default, Clone)]
#[non_exhaustive]
pub struct RawSeedContext<'a> {
    /// Whole-image context hints installed before any caller seed painted over
    /// them (for example `("TMode", 0 | 1)` on 32-bit ARM).
    pub(crate) input_contexts: Vec<(&'a str, u32)>,
    /// Explicit `(var, vma, value)` context assertions stated by caller seeds.
    pub(crate) seed_contexts: &'a [(&'a str, u64, u32)],
    /// Bounded `(var, start, end, value)` paints produced by caller seeds'
    /// context walks.
    pub(crate) context_paints: &'a [(String, u64, u64, u32)],
}

impl<'a> RawSeedContext<'a> {
    /// Start an empty raw seed context configuration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a whole-image processor-context hint that was already installed on
    /// the context database before any caller seed painted over it (so raw
    /// discovery does not have to infer the image's default mode by probing
    /// `seeds[0]`). Does not write to the context database itself. Setting the
    /// same variable twice keeps the last value.
    pub fn input_context(mut self, var: &'a str, value: u32) -> Self {
        if let Some((_, existing)) = self.input_contexts.iter_mut().find(|(name, _)| *name == var) {
            *existing = value;
        } else {
            self.input_contexts.push((var, value));
        }
        self
    }

    /// Supply explicit `(var, vma, value)` processor-context pairs stated by
    /// caller seeds.
    pub fn seed_contexts(mut self, contexts: &'a [(&'a str, u64, u32)]) -> Self {
        self.seed_contexts = contexts;
        self
    }

    /// Supply bounded `(var, start, end, value)` context paints produced by
    /// caller seeds' context walks.
    pub fn context_paints(mut self, paints: &'a [(String, u64, u64, u32)]) -> Self {
        self.context_paints = paints;
        self
    }

    pub(crate) fn input_context_value(&self, var: &str) -> Option<u32> {
        self.input_contexts.iter().find_map(|&(name, value)| (name == var).then_some(value))
    }
}

/// Every function entry a raw image yields: the seeds, the targets of every
/// direct call in the executable bytes, and the direct-call closure of both,
/// with the DOS exits and any flow ends the raw Listing can measure.
///
/// A seed is never dropped, so the inventory can only grow; an image whose
/// seeds reach no call and whose gaps hold no code returns exactly what the
/// caller passed.
///
/// `exec_ranges` bounds every decode. An address outside it is not decoded and
/// contributes no successor, so a call into unmapped space is dropped rather
/// than walked into the void. `mz`, an MS-DOS executable's evidence, holds the
/// sweep to the calls [`super::kuna_mzsweep`] keeps and the targets that open
/// with code.
///
/// Mapped ARM32 `assertion_roots` can supply private extent evidence after
/// the ordinary partition; they cannot publish entries or affect its decode.
/// Every `declared` function start (sorted) bounds the raw ARM32 mode spans
/// as an entry does, without being published.
#[allow(clippy::too_many_arguments)]
pub fn discover(
    arch: &Architecture,
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
    seeds: &[u64],
    assertion_roots: BTreeSet<u64>,
    declared: &[u64],
    mz: Option<&MzEvidence>,
) -> RawDiscovery {
    discover_with_context(
        arch,
        translate,
        code_space,
        exec_ranges,
        seeds,
        assertion_roots,
        declared,
        mz,
        &RawSeedContext::default(),
    )
}

/// Like [`discover`], also supplying caller-seeded entry context overrides and
/// paints so raw discovery and partition measurements decode seeded entries in
/// their asserted SLEIGH processor context.
#[allow(clippy::too_many_arguments)]
pub fn discover_with_context(
    arch: &Architecture,
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
    seeds: &[u64],
    mut assertion_roots: BTreeSet<u64>,
    declared: &[u64],
    mz: Option<&MzEvidence>,
    seeded: &RawSeedContext<'_>,
) -> RawDiscovery {
    if seeds.is_empty() || exec_ranges.is_empty() {
        return RawDiscovery {
            entries: seeds.to_vec(),
            dos_exits: DosExits::default(),
            flow_ends: None,
            call_returns: Default::default(),
            mode_paints: Vec::new(),
            listing: None,
        };
    }
    if mz.is_none() {
        let arm = super::kuna_rawarmdiscover::discover(
            arch, translate, code_space, exec_ranges, seeds, &mut assertion_roots, declared, seeded,
        );
        if let Some(arm) = arm {
            return arm;
        }
    }
    let arm32 = crate::loadimage_object::is_arm32_language(&arch.archid);
    let thumb = arm32
        && (seeded.input_context_value("TMode") == Some(1)
            || (arch.input_arm_isa_override
                && arch.with_context_db(|db| {
                    db.get_variable_value(b"TMode", &Address::new(Rc::clone(code_space), seeds[0]))
                        .ok()
                }) == Some(1))
            || seeded
                .seed_contexts
                .iter()
                .any(|&(var, _, value)| var == "TMode" && value == 1)
            || seeded
                .context_paints
                .iter()
                .any(|(var, _, _, value)| var == "TMode" && *value == 1));
    let _seed_scope = if !seeded.context_paints.is_empty() || !seeded.seed_contexts.is_empty() {
        let scope = translate.context_scope();
        let mut protected: BTreeSet<&str> = BTreeSet::new();
        for &(var, vma, value) in seeded.seed_contexts {
            let begin = Address::new(Rc::clone(code_space), vma);
            let end_addr = Address::new(Rc::clone(code_space), vma.saturating_add(1));
            let _ = arch.with_context_db_mut(|db| {
                db.set_variable_region(var.as_bytes(), &begin, &end_addr, value)
            });
            protected.insert(var);
        }
        for (var, start, end, value) in seeded.context_paints {
            let begin = Address::new(Rc::clone(code_space), *start);
            let end_addr = Address::new(Rc::clone(code_space), *end);
            let _ = arch.with_context_db_mut(|db| {
                db.set_variable_region(var.as_bytes(), &begin, &end_addr, *value)
            });
            protected.insert(var.as_str());
        }
        if let Some(scope) = &scope {
            for var in protected {
                let _ = scope.protect_variable(var.as_bytes());
            }
        }
        scope
    } else {
        None
    };
    let mut roots: Vec<u64> = seeds.to_vec();
    roots.extend(crate::loader::kuna_realmodecs::without_commits(arch, translate, || {
        let swept = sweep_call_targets(translate, code_space, exec_ranges, mz, || {});
        match mz {
            Some(mz) => swept
                .into_iter()
                .filter(|&target| {
                    seeds.contains(&target)
                        || kuna_mzsweep::opens_as_code(translate, code_space, exec_ranges, mz, target)
                })
                .collect(),
            None => swept,
        }
    }));
    roots.sort_unstable();
    roots.dedup();

    // Preserve the ordinary seed/sweep descent. The partition listing retains
    // length and flow records without disassembly text or cross-references.
    let listing = Listing::build_raw(
        arch,
        translate,
        code_space,
        exec_ranges,
        &roots,
        ListingDetail::PARTITION_ONLY,
    );

    let mut out: Vec<u64> = seeds.to_vec();
    out.extend(listing.functions().map(|(&vma, _)| vma));
    out.sort_unstable();
    out.dedup();
    let dos_exits = kuna_dosexit::analyze(arch, translate, code_space, &listing);
    let mut flow_ends = kuna_rawextent::measure(arch, translate, code_space, &listing, &out, &dos_exits);
    let call_returns = if thumb {
        super::kuna_callerreads::raw_call_returns(&listing)
    } else {
        Default::default()
    };
    let mut partition = Some(listing);
    if arm32 {
        measure_declared_roots(
            arch, translate, code_space, exec_ranges, &mut partition, &roots, &out, assertion_roots,
            &mut flow_ends,
        );
    }
    RawDiscovery { entries: out, dos_exits, flow_ends, call_returns, mode_paints: Vec::new(), listing: partition }
}

/// Measure the extents of mapped ARM32 `assertion_roots` that the partition
/// built from `roots` neither starts nor calls, and add them to `flow_ends`.
/// `entries` is the inventory, ascending. Measuring resumes (consumes) the
/// partition, leaving `None`.
#[allow(clippy::too_many_arguments)]
pub(super) fn measure_declared_roots(
    arch: &Architecture,
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
    partition: &mut Option<Listing>,
    roots: &[u64],
    entries: &[u64],
    mut assertion_roots: BTreeSet<u64>,
    flow_ends: &mut Option<BTreeMap<u64, u64>>,
) {
    let Some(listing) = partition.as_ref() else { return };
    assertion_roots.retain(|entry| roots.binary_search(entry).is_err());
    remove_discovered_roots(listing, roots, &mut assertion_roots);
    if assertion_roots.is_empty() {
        return;
    }
    // Continue instead of redecoding the ordinary bodies, and discard
    // the extra roots' context commits when done with their extents.
    let Some(_scope) = translate.decode_context_scope() else { return };
    let listing = partition.take().expect("raw partition listing");
    let declared: Vec<_> = assertion_roots.iter().copied().collect();
    let resumed = super::walk::WalkState {
        insns: listing.insns,
        refs: Vec::new(),
        funcs: listing.funcs,
        stack_callback_refs: BTreeMap::new(),
        mode_runs: Vec::new(),
    };
    let evidence = Listing::build_raw_resuming(
        arch, translate, code_space, exec_ranges, &declared,
        ListingDetail::PARTITION_ONLY, Some(resumed),
    );
    let mut bounds = entries.to_vec();
    bounds.extend(&declared);
    bounds.sort_unstable();
    bounds.dedup();
    let ends = kuna_rawextent::measure_arm(
        arch, translate, code_space, &evidence, &bounds, Some(&assertion_roots),
    );
    if !ends.is_empty() {
        flow_ends.get_or_insert_with(BTreeMap::new).extend(ends);
    }
}

/// Remove declaration-only candidates already called by the ordinary
/// partition. A local branch from a call instruction is not a callee.
fn remove_discovered_roots(listing: &Listing, roots: &[u64], deferred: &mut BTreeSet<u64>) {
    if deferred.is_empty() {
        return;
    }
    let mut pending = roots.to_vec();
    let mut seen = FxHashSet::default();
    while let Some(vma) = pending.pop() {
        if !seen.insert(vma) {
            continue;
        }
        let Some(insn) = listing.instruction_at(vma) else { continue };
        for target in insn.calls() {
            deferred.remove(target);
        }
        if deferred.is_empty() {
            return;
        }
        pending.extend(insn.calls());
        pending.extend(insn.branches());
        pending.extend(insn.fall_through);
    }
}

/// Decode `exec_ranges` end to end and return the target of every direct call.
///
/// This is a linear sweep, not a flow walk: it starts at each range's low
/// address and steps by the decoded instruction length, so it reads code and
/// data alike. A byte that does not decode, or decodes to nothing, advances the
/// cursor to the next instruction-alignment boundary instead of stopping, which
/// is what lets the sweep resynchronize after a run of data rather than
/// abandoning the rest of the range - and, on a language that aligns its
/// instructions, keeps a misaligned address from decoding to a phantom call.
///
/// Only *statically* derivable targets count: an indirect call through a
/// register contributes nothing, because there is no address to contribute.
/// Targets outside `exec_ranges` are dropped.
///
/// [`discover`] runs it with x86 real-mode segment commits masked off
/// ([`crate::loader::kuna_realmodecs::without_commits`]): a branch decoded from
/// data must not move the segment the code after its target decodes in.
pub(super) fn sweep_call_targets(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
    mz: Option<&MzEvidence>,
    mut observe_decode: impl FnMut(),
) -> Vec<u64> {
    // An instruction can never start off the language's alignment, so that is
    // both the smallest honest resynchronization step and the one that keeps a
    // misaligned probe from inventing a call. `1` on a language with no
    // requirement, which is what `get_alignment` documents.
    let step = translate.translate_base().get_alignment().max(1) as u64;
    let mut out: Vec<u64> = Vec::new();
    let mut ops = Vec::new();
    for &(lo, hi) in exec_ranges {
        let mut vma = lo;
        let mut run = SweepRun::default();
        while vma < hi {
            let before = out.len();
            let len = match mz {
                Some(_) => decode_ops(translate, vma, code_space, &mut ops),
                None => translate.one_instruction(
                    &mut CallTargets { entries: &mut out, ranges: exec_ranges },
                    &Address::new(Rc::clone(code_space), vma),
                ).map(|len| len.max(0) as u32),
            };
            observe_decode();
            let Ok(len @ 1..) = len else {
                out.truncate(before);
                run.undecodable();
                vma = next_aligned(vma, step);
                continue;
            };
            if let Some(mz) = mz {
                let c = classify(&ops, vma, len);
                if run.step(mz, vma, len, &c.flow) {
                    out.extend(c.calls().iter().copied().filter(|t| in_ranges(exec_ranges, *t)));
                }
            }
            vma = vma.saturating_add(u64::from(len));
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The plain sweep consumes only direct call targets; avoid copying and
/// classifying the other p-code the translator emits for each instruction.
struct CallTargets<'a> {
    entries: &'a mut Vec<u64>,
    ranges: &'a [(u64, u64)],
}

impl PcodeEmit for CallTargets<'_> {
    fn dump(&mut self, _addr: &Address, op: OpCode, _out: Option<&VarnodeData>, inputs: &[VarnodeData]) {
        if op != OpCode::CPUI_CALL {
            return;
        }
        if let Some(addr) = inputs.first().map(VarnodeData::get_addr) {
            let target = addr.get_offset();
            if !addr.is_constant() && in_ranges(self.ranges, target) {
                self.entries.push(target);
            }
        }
    }
}

/// The next address strictly after `vma` that is a multiple of `step`.
///
/// A decode that fails part-way into an instruction leaves the cursor off the
/// alignment, so advancing by `step` alone would keep it off for the rest of
/// the range.
fn next_aligned(vma: u64, step: u64) -> u64 {
    let next = vma.saturating_add(step);
    next - (next % step)
}

/// Whether `vma` lies in any half-open executable range.
fn in_ranges(ranges: &[(u64, u64)], vma: u64) -> bool {
    ranges.iter().any(|&(lo, hi)| vma >= lo && vma < hi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listing::{FlowKind, FlowType, Insn};

    #[test]
    fn ordinary_calls_do_not_promote_their_local_branch_edges() {
        let instruction = |addr, flows, fall_through| Insn {
            addr,
            len: 4,
            call_count: 1,
            fall_through,
            flow: FlowType { kind: FlowKind::Call, is_call: true, ..FlowType::default() },
            flows,
            mnemonic: Default::default(),
            operands: String::new(),
            pcode: None,
        };
        let listing = Listing::from_insns_for_test(vec![
            instruction(0x20, vec![0x60, 0x40], Some(0x24)),
            instruction(0x24, vec![0xa0], None),
            instruction(0x40, vec![0x80], None),
        ], false);
        let mut deferred = BTreeSet::from([0x40, 0x60, 0x80, 0xa0]);
        remove_discovered_roots(&listing, &[0x20], &mut deferred);
        assert_eq!(deferred, BTreeSet::from([0x40]));
    }
}
