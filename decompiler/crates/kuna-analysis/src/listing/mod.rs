//! The Listing/xref tier — a post-disassembly recursive-descent disassembler +
//! instruction/xref/function model that reuses the ported SLEIGH decoder.
//!
//! This is **scope-B**: an optional, default-OFF subsystem (the canonical spec
//! is `docs/history/listing-tier-design.md`). It performs program-wide recursive-descent
//! disassembly over loadimage bytes — reusing [`Translate::one_instruction`] and
//! a *lifted copy* of the S2 flow classifier ([`classify`]) — to build three
//! sub-models behind one [`Listing`] facade:
//!
//!  - the **instruction model** ([`model::Insn`]),
//!  - the **cross-reference model** ([`model::Reference`], Call/Code edges), and
//!  - the **discovered-function model** ([`model::DiscoveredFunction`]).
//!
//! # PR0 scope (this module)
//!
//! The keystone core: [`model`], [`decode`], [`classify`], [`walk`], and the
//! [`Listing`] facade. [`Listing::build`] is assembled but **not invoked from
//! the engine** (PR2) and has **no `--option` flag** (PR1) and **no
//! `AnalysisCtx` change** (PR1). `context.rs` (ARM/MIPS decode-context paint) is
//! PR5; x86-64 (the PR0 target) needs no context. The CodeUnit partition
//! *queries* are PR3, but the [`model::CodeUnit`] type and the `exec_ranges`
//! field are defined here now.
//!
//! Instruction-byte coverage is **derived**, never stored: `insns` already maps
//! each VMA to its length, so [`Listing::first_undefined_after`] and the AIF gap
//! walk read coverage straight off that map. An earlier `covered: RangeList`
//! mirror was write-only, and — because `RangeList` merges overlapping but not
//! *adjacent* ranges — a straight-line instruction run cost one B-tree node per
//! decoded instruction.

pub mod classify;
mod kuna_compactrefs;
mod kuna_insnindex;
mod kuna_insnstore;
pub mod context;
pub mod decode;
pub mod kuna_callbackentry;
pub mod kuna_calltable;
pub mod kuna_callerreads;
pub mod kuna_poolextents;
pub mod kuna_entrythumbflow;
pub mod kuna_floatglobals;
pub mod kuna_pdecode;
pub mod kuna_dosexit;
pub(crate) mod kuna_pcode;
mod kuna_dispatchframe;
pub mod kuna_mzsweep;
pub mod kuna_rawdiscover;
mod kuna_rawarmdiscover;
pub mod kuna_rawextent;
pub mod kuna_tailcallentry;
pub mod kuna_sizedend;
pub mod kuna_falseentry;
pub(crate) mod kuna_foreignframe;
pub mod kuna_thunkentry;
mod kuna_walkcontext;
mod kuna_fingerprintcontext;
mod kuna_flowmode;
pub(crate) mod kuna_armwalkmode;
pub(crate) mod kuna_framemode;
pub(crate) mod kuna_decodereuse;
mod kuna_pcform;
mod kuna_picbase;
mod kuna_ppc64switch;
mod kuna_ppc64toc;
mod kuna_tocreach;
mod kuna_picpool;
mod kuna_ppcgotbase;
pub(crate) mod kuna_poolref;
pub(crate) mod kuna_ptrrange;
mod kuna_gotcall;
mod kuna_regcarry;
mod kuna_mipspage;
mod kuna_regoffset;
pub(crate) mod kuna_returningname;
mod kuna_ppclocalentry;
mod kuna_pltstub;
mod kuna_a64switch;
mod kuna_guardvalue;
mod kuna_switchchain;
mod kuna_switchextent;
mod kuna_switchflow;
mod kuna_switchtable;
mod kuna_thumbswitch;
mod kuna_unreadtable;
mod kuna_a32switch;
mod kuna_x86listingswitch;
pub(crate) mod kuna_decodememo;
pub mod kuna_seedflow;
mod kuna_unmappedentry;
pub mod kuna_unflaggedcode;
pub mod model;
pub mod walk;
// (kuna) The read-only cross-reference query behind `kuna xrefs` -- a consumer of
// the same decode this tier performs, not a pass; nothing commits its output.
pub mod xrefs;

pub use kuna_pdecode::WalkPlan;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;
use kuna_sleigh::translate::Translate;
use object::Object;

use crate::loadimage_object::ObjectLoadImage;

pub use model::{
    CodeUnit, DiscoveredFunction, FlowKind, FlowType, Insn, Mnemonic, RawOp, RefKind, Reference,
};

/// What a Listing build captures beyond the instruction partition.
///
/// The partition (which bytes are instructions, and which addresses are
/// functions) is what the walk exists for; the disassembly TEXT and the
/// cross-reference MODEL are each an extra, and each costs per instruction —
/// the text a second full SLEIGH parse, one owned operand `String` per
/// instruction, and shared mnemonic storage per distinct spelling per decode
/// lane; the references need one collected edge and two sorted buffers for
/// incoming/outgoing queries. Neither is free to build and discard on a large
/// instruction partition.
///
/// Every consumer of either is gated on `--option listing on`, so a build that
/// only wants the partition ([`ListingDetail::PARTITION_ONLY`]) is asking for
/// the exact model it will read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingDetail {
    /// Capture each instruction's disassembly text (`mnemonic` / `operands`).
    pub assembly: bool,
    /// Build the cross-reference model (`refs_to` / `refs_from`).
    pub refs: bool,
}

impl ListingDetail {
    /// Everything: the partition, the disassembly text and the references.
    pub const FULL: ListingDetail = ListingDetail { assembly: true, refs: true };
    /// The instruction/function partition alone.
    pub const PARTITION_ONLY: ListingDetail = ListingDetail { assembly: false, refs: false };
}

/// Executable coverage may come from section headers, load segments or a
/// caller's mapping. Only section headers establish instruction-slot origins.
#[derive(Clone)]
struct ExecutableCoverage {
    ranges: Vec<(u64, u64)>,
    section_backed: bool,
}

impl ExecutableCoverage {
    fn from_object(file: &object::File) -> Self {
        let mut ranges: Vec<_> = crate::entry::executable_sections(file)
            .into_iter()
            .map(|(lo, hi, _)| (lo, hi))
            .collect();
        ranges.sort_unstable();
        Self { ranges, section_backed: file.sections().next().is_some() }
    }

    fn from_view(view: &dyn crate::kuna_imageview::ImageView) -> Self {
        let mut ranges = crate::kuna_imageview::executable_ranges(view);
        ranges.sort_unstable();
        Self { ranges, section_backed: view.object().is_some_and(|file| file.sections().next().is_some()) }
    }

    fn from_ranges(mut ranges: Vec<(u64, u64)>) -> Self {
        ranges.sort_unstable();
        Self { ranges, section_backed: false }
    }
}

/// The Listing facade: three sub-models sharing one decode pass (design §2.5).
pub struct Listing {
    /// Instruction model, keyed by VMA.
    insns: kuna_insnstore::InstructionStore,
    /// Cross-reference edges, indexed in both address orders.
    refs: kuna_compactrefs::ReferenceIndex,
    /// Discovered/seeded functions, keyed by entry VMA (ordered).
    funcs: BTreeMap<u64, DiscoveredFunction>,
    /// The coverage universe for the partition / gap walk (sorted, disjoint).
    coverage: ExecutableCoverage,
    /// Whether the instruction model carries disassembly text.
    has_assembly: bool,
    /// Whether the reference model was built (vs. deliberately skipped).
    has_refs: bool,
    /// Bounded, deduplicated x86 `PUSH imm` candidates collected for fast discovery.
    stack_callback_refs: Vec<(u64, u64)>,
    /// The code after a Delphi `finally` block, whose address the function pushed
    /// and jumps to ([`walk`]'s pushed jumps), with that push.
    pushed_code: BTreeMap<u64, u64>,
    /// See [`Listing::past_pushes`].
    past_pushes: BTreeSet<u64>,
    /// The `(start, end, mode)` ARM decode-mode runs [`kuna_flowmode`] proved
    /// and the context database disagrees with; empty when it has none.
    mode_runs: Vec<(u64, u64, u32)>,
    /// (kuna `armfuncmode`) The extents painted A32 from function-symbol
    /// evidence (see [`crate::loader::kuna_armfuncmode`]); empty otherwise.
    a32_extents: Vec<(u64, u64)>,
    /// A resume must rebuild ordinary coverage after optional i386 expansion.
    x86_switch_rebuild: bool,
    /// The MIPS lazy-binding stub transfers the loader proved, `(site, end)`;
    /// kept so a resumed walk ends them as the first walk did.
    mips_transfers: Vec<(u64, u64)>,
    /// The no-return seeds that name no discovered function: an import's GOT
    /// slot, which a memory-indirect call reads its target from.
    noreturn_slots: BTreeSet<u64>,
    /// (kuna `aiflinear`) The addresses decoded code names as data: what it
    /// reads, or forms as a value (a switch's table base among them). Set on
    /// the gap walk's partition Listing only.
    named_data: BTreeSet<u64>,
    /// The functions a fingerprint named (see [`Self::with_library_names`]).
    library_names: Vec<(u64, String)>,
}

/// The loaded ranges and immutable table bytes available to FID's switch proof.
/// FID inspects these only at a computed jump in the body it is fingerprinting.
pub(crate) struct BoundedSwitches {
    pool: kuna_poolref::PoolImage<'static>,
    exec: Vec<(u64, u64)>,
    max_entries: usize,
}

impl BoundedSwitches {
    pub(crate) fn from_loader(arch: &Architecture, code_space: &AddrSpace) -> Option<Self> {
        use kuna_sleigh::loadimage::{section_flags as flags, LoadImageSection};

        let loader = arch.translate().loader_rc();
        let loader = loader.borrow();
        let loaded = loader.shared_bytes()?;
        let mut exec = Vec::new();
        let mut ro = Vec::new();
        let mut record = |lo: u64, size: u64, bits: u32| {
            let Some(hi) = lo.checked_add(size).filter(|&hi| hi > lo) else { return };
            if bits & (flags::UNALLOC | flags::NOLOAD) == 0 {
                if bits & flags::CODE != 0 {
                    exec.push((lo, hi));
                }
                if bits & flags::READONLY != 0 {
                    ro.push((lo, hi));
                }
            }
        };
        loader.open_section_info();
        let mut has_sections = false;
        loop {
            let mut section = LoadImageSection::default();
            let more = loader.get_next_section(&mut section);
            if section.size != 0 {
                has_sections = true;
                record(section.address.get_offset(), section.size, section.flags);
            }
            if !more {
                break;
            }
        }
        loader.close_section_info();
        if !has_sections {
            for (lo, size, bits) in loader.get_segments() {
                record(lo, size, bits);
            }
        }
        drop(loader);

        exec.sort_unstable();
        let data_space = arch.manage().get_default_data_space().map_or(code_space, Rc::as_ref);
        let ptr = data_space.get_addr_size();
        if exec.is_empty() || !matches!(ptr, 4 | 8) {
            return None;
        }
        Some(Self {
            pool: kuna_poolref::PoolImage::from_loaded(ro, loaded, ptr, !data_space.is_big_endian())?,
            exec,
            max_entries: match arch.max_jumptable_size {
                0 => kuna_switchtable::DEFAULT_MAX_ENTRIES,
                n => n as usize,
            },
        })
    }

    /// A proven table with every entry read, plus the only permitted entry to
    /// the contiguous proof chain ending at `dispatch`.
    pub(crate) fn prove_targets(
        &self,
        arch: &Architecture,
        translate: &dyn Translate,
        code_space: &Rc<AddrSpace>,
        decoded: &std::collections::HashSet<u64>,
        dispatch: u64,
    ) -> Option<(u64, Vec<u64>)> {
        // Other Listing solvers discover candidates, but do not prove that
        // their counts bound a dispatch on all paths. Do not fall back to them.
        if !arch.archid.starts_with("x86:LE:64:") {
            return None;
        }
        let data = arch.manage().get_default_data_space()?;
        kuna_switchtable::proof::targets(
            translate, code_space, data, decoded, dispatch, &self.pool, &self.exec, self.max_entries,
        )
    }
}

impl Listing {
    /// Build the Listing by recursive-descent over the loadimage, seeded from
    /// `seeds` (design §3). `file` supplies the executable-range universe;
    /// `image` and `arch` are part of the keystone contract (the partition uses
    /// the exec ranges; the decode reads through the engine loader). `translate`
    /// drives the SLEIGH decoder.
    ///
    /// `seed_names` is an optional `(addr, name)` overlay for the seed functions
    /// (e.g. from `existing_function_addrs` / entry-name overlays). `from_symbol`
    /// is recorded for every seed listed in `funcsym_seeds`.
    ///
    /// Captures assembly text (see [`Listing::build_with_meta`]'s `want_assembly`).
    pub fn build(
        file: &object::File,
        _image: &ObjectLoadImage,
        arch: &Architecture,
        translate: &dyn Translate,
        seeds: &[u64],
    ) -> Listing {
        Self::build_without_image(file, arch, translate, seeds)
    }

    pub fn build_without_image(
        file: &object::File,
        arch: &Architecture,
        translate: &dyn Translate,
        seeds: &[u64],
    ) -> Listing {
        Self::build_with_meta_without_image(
            file, arch, translate, seeds, &[], &[], ListingDetail::FULL,
        )
    }

    /// A Listing assembled from a partition someone else already decoded.
    ///
    /// The reference walk ([`xrefs::build`]) is a recursive descent over the same
    /// loadimage and leaves behind the same two facts the AIF gap-walk consumes —
    /// which bytes are instructions, and which addresses are functions — so it can
    /// hand them here instead of paying for a second decode of the program. Only
    /// the partition is populated: `mnemonic` is filled for the prologues the
    /// fingerprint histogram reads and empty everywhere else, and the reference
    /// model is empty (the gap-walk reads neither).
    pub fn from_partition(
        insns: BTreeMap<u64, Insn>,
        funcs: BTreeMap<u64, DiscoveredFunction>,
        exec_ranges: Vec<(u64, u64)>,
    ) -> Listing {
        Self::from_partition_store(insns.into_iter().collect(), funcs, ExecutableCoverage::from_ranges(exec_ranges))
    }

    fn from_partition_store(
        insns: kuna_insnstore::InstructionStore,
        funcs: BTreeMap<u64, DiscoveredFunction>,
        coverage: ExecutableCoverage,
    ) -> Listing {
        Listing {
            insns,
            refs: kuna_compactrefs::ReferenceIndex::default(),
            funcs,
            coverage,
            has_assembly: true,
            has_refs: false,
            stack_callback_refs: Vec::new(),
            pushed_code: BTreeMap::new(),
            past_pushes: BTreeSet::new(),
            mode_runs: Vec::new(),
            a32_extents: Vec::new(),
            x86_switch_rebuild: false,
            mips_transfers: Vec::new(),
            noreturn_slots: BTreeSet::new(),
            named_data: BTreeSet::new(),
            library_names: Vec::new(),
        }
    }

    /// Like [`Listing::build`], but with seed metadata: `funcsym_seeds` is the
    /// subset of `seeds` that came from a real funcsym (sets `from_symbol`), and
    /// `seed_names` is an `(addr, name)` overlay for naming seed functions.
    ///
    /// `detail` selects what is captured beyond the instruction/function
    /// partition (see [`ListingDetail`]).
    ///
    /// `detail.assembly` selects whether each [`Insn`] carries its disassembly
    /// text. Every consumer that reads it runs behind `--option listing on`,
    /// except AIF's prologue fingerprint, which re-decodes the two addresses it
    /// needs; the `fast_funcdisc`-only path therefore passes `false` and skips a
    /// second full SLEIGH parse per instruction (see [`decode::decode_one`]).
    ///
    /// `detail.refs` selects whether the reference model is built at all. Its
    /// consumers — the `noreturn_disc` Listing pass, `tailcallentry` and static
    /// format-string analysis — are all gated on `--option listing on`, so the
    /// `fast_funcdisc`-only path passes `false` and skips filing (and then
    /// sorting, and then dropping) one edge per control-flow successor of every
    /// instruction in the program.
    #[allow(clippy::too_many_arguments)]
    pub fn build_with_meta(
        file: &object::File,
        _image: &ObjectLoadImage,
        arch: &Architecture,
        translate: &dyn Translate,
        seeds: &[u64],
        funcsym_seeds: &[u64],
        seed_names: &[(u64, String)],
        detail: ListingDetail,
    ) -> Listing {
        Self::build_with_meta_without_image(
            file, arch, translate, seeds, funcsym_seeds, seed_names, detail,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_with_meta_without_image(
        file: &object::File,
        arch: &Architecture,
        translate: &dyn Translate,
        seeds: &[u64],
        funcsym_seeds: &[u64],
        seed_names: &[(u64, String)],
        detail: ListingDetail,
    ) -> Listing {
        Self::build_with_meta_planned_without_image(
            file,
            arch,
            translate,
            seeds,
            funcsym_seeds,
            seed_names,
            detail,
            &WalkPlan::serial(),
        )
    }

    /// [`Listing::build_with_meta`] with the walk's thread plan.
    ///
    /// `plan` decides whether the recursive descent runs on one thread or on N
    /// decode lanes (`kuna --jobs N`, see [`kuna_pdecode`]); the lanes produce
    /// the same Listing, so every caller that has no opinion keeps the serial
    /// signature above.
    #[allow(clippy::too_many_arguments)]
    pub fn build_with_meta_planned(
        file: &object::File,
        _image: &ObjectLoadImage,
        arch: &Architecture,
        translate: &dyn Translate,
        seeds: &[u64],
        funcsym_seeds: &[u64],
        seed_names: &[(u64, String)],
        detail: ListingDetail,
        plan: &WalkPlan,
    ) -> Listing {
        Self::build_with_meta_planned_without_image(
            file, arch, translate, seeds, funcsym_seeds, seed_names, detail, plan,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_with_meta_planned_without_image(
        file: &object::File,
        arch: &Architecture,
        translate: &dyn Translate,
        seeds: &[u64],
        funcsym_seeds: &[u64],
        seed_names: &[(u64, String)],
        detail: ListingDetail,
        plan: &WalkPlan,
    ) -> Listing {
        Self::build_tracking_frames_without_image(file, arch, translate, seeds, funcsym_seeds,
            seed_names, detail, plan, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_tracking_frames_without_image(
        file: &object::File,
        arch: &Architecture,
        translate: &dyn Translate,
        seeds: &[u64],
        funcsym_seeds: &[u64],
        seed_names: &[(u64, String)],
        detail: ListingDetail,
        plan: &WalkPlan,
        frames: Option<&mut kuna_framemode::FrameModes>,
        memo: Option<&kuna_decodememo::DecodeMemo>,
    ) -> Listing {
        let sites: std::collections::HashSet<u64> =
            arch.loader_transfer_sites.iter().map(kuna_base::address::Address::get_offset).collect();
        let mips_transfers = (!sites.is_empty())
            .then(|| crate::loader::kuna_mipsstubs::linkage(file))
            .flatten()
            .map(|linkage| linkage.transfers.into_iter().filter(|(site, _)| sites.contains(site)).collect())
            .unwrap_or_default();
        Self::build_resuming(file, arch, translate, seeds, funcsym_seeds, seed_names, detail, plan,
            frames, None, memo, mips_transfers)
    }

    /// (kuna `addrtakenentry`) Continue this Listing's walk with `seeds`, the old
    /// ones included. The instructions, functions and references already found
    /// are kept and moved, not copied, so the walk decodes only what the new
    /// seeds reach; the result is the Listing a fresh build from `seeds` makes,
    /// because a decode at an address does not depend on who reached it first.
    /// An optionally expanded i386 Listing rebuilds ordinary coverage first:
    /// new seeds can invalidate the proof behind previously decoded cases.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resume(
        self,
        file: &object::File,
        arch: &Architecture,
        translate: &dyn Translate,
        seeds: &[u64],
        funcsym_seeds: &[u64],
        seed_names: &[(u64, String)],
        detail: ListingDetail,
        plan: &WalkPlan,
    ) -> Listing {
        if self.x86_switch_rebuild
            || (arch.analysis_x86listingswitch
                && file.architecture() == object::Architecture::I386
                && arch.archid.starts_with("x86:LE:32:"))
        {
            return Self::build_resuming(
                file, arch, translate, seeds, funcsym_seeds, seed_names, detail, plan,
                None, None, None, self.mips_transfers,
            );
        }
        let prior = walk::WalkState {
            insns: self.insns,
            refs: self.refs.into_edges(),
            funcs: self.funcs,
            stack_callback_refs: self.stack_callback_refs.into_iter().map(|(s, t)| (t, s)).collect(),
            pushed_code: self.pushed_code,
            past_pushes: self.past_pushes,
            mode_runs: self.mode_runs,
        };
        Self::build_resuming(file, arch, translate, seeds, funcsym_seeds, seed_names, detail, plan,
            None, Some(prior), None, self.mips_transfers)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_resuming(
        file: &object::File,
        arch: &Architecture,
        translate: &dyn Translate,
        seeds: &[u64],
        funcsym_seeds: &[u64],
        seed_names: &[(u64, String)],
        detail: ListingDetail,
        plan: &WalkPlan,
        frames: Option<&mut kuna_framemode::FrameModes>,
        resumed: Option<walk::WalkState>,
        memo: Option<&kuna_decodememo::DecodeMemo>,
        mips_transfers: Vec<(u64, u64)>,
    ) -> Listing {
        debug_assert!(
            plan.built_from(arch),
            "the plan's decode recipe was captured from another architecture than {}",
            arch.archid
        );
        // The executable-range universe (design §2.4 / §3.4 out-of-bounds gate),
        // sorted by low VMA so the partition / gap queries can binary-search it.
        let coverage = ExecutableCoverage::from_object(file);

        // The code space the Addresses are built in.
        let code_space = match arch.manage().get_default_code_space() {
            Some(s) => Rc::clone(s),
            None => {
                // No code space ⇒ nothing decodable; return an empty Listing.
                // There was no walk, so there is no reference model whatever the
                // caller asked for: `has_refs` reports what was built, not what
                // was requested.
                return Listing {
                    insns: kuna_insnstore::InstructionStore::default(),
                    refs: kuna_compactrefs::ReferenceIndex::default(),
                    funcs: BTreeMap::new(),
                    coverage,
                    has_assembly: detail.assembly,
                    has_refs: false,
                    stack_callback_refs: Vec::new(),
                    pushed_code: BTreeMap::new(),
                    past_pushes: BTreeSet::new(),
                    mode_runs: Vec::new(),
                    a32_extents: Vec::new(),
                    x86_switch_rebuild: false,
                    mips_transfers: Vec::new(),
                    noreturn_slots: BTreeSet::new(),
                    named_data: BTreeSet::new(),
                    library_names: Vec::new(),
                };
            }
        };

        // Build the seed metadata map. `funcsym_seeds` is indexed first: a linear
        // `contains` per seed is O(|seeds| x |funcsym_seeds|), which on a
        // several-hundred-thousand-seed image is a membership test in the billions
        // of comparisons.
        let name_of: BTreeMap<u64, String> =
            seed_names.iter().map(|(a, n)| (*a, n.clone())).collect();
        let funcsym_set: BTreeSet<u64> = funcsym_seeds.iter().copied().collect();
        let mut seed_funcs: BTreeMap<u64, DiscoveredFunction> = BTreeMap::new();
        for &entry in seeds {
            seed_funcs.insert(
                entry,
                DiscoveredFunction {
                    entry,
                    name: name_of.get(&entry).cloned(),
                    from_symbol: funcsym_set.contains(&entry),
                    has_no_return: false,
                    call_fixup: None,
                },
            );
        }

        // Resolve the decode-mode context (ARM TMode / MIPS ISA_MODE) by reusing
        // the marker logic (design §4.2 / PR5). On x86-64 (and any language with no
        // decode-mode context) this painter is empty and the walk decodes exactly
        // as before; on ARM/MIPS it paints Thumb/MIPS16 mode so alt-ISA functions
        // decode correctly instead of as A32/MIPS32 garbage.
        let painter = context::ContextPainter::new(file, arch);
        let flow_mode = kuna_flowmode::FlowMode::for_object(file, arch, &painter);
        let arm_walk = kuna_armwalkmode::ArmWalkMode::for_object(file, arch, &painter);

        // The PPC64 ELFv2 local-entry fold (`ppclocalentry`): an intra-module `bl`
        // targets `st_value + <localentry>`, which is a point inside the callee,
        // not a function of its own. Empty on every other architecture (see
        // `kuna_ppclocalentry`).
        let local_entries = kuna_ppclocalentry::fold_map(file, seeds);
        let tail_transfers: BTreeMap<u64, u64> = mips_transfers.iter().copied().collect();
        // A worker leaves the discovery to its parent but follows a function's own
        // pushed jumps itself.
        let want_stack_callbacks = (arch.analysis_fast_funcdisc || kuna_decomp::kuna_pushedjump::applies(arch))
            && matches!(file.architecture(), object::Architecture::I386 | object::Architecture::X86_64);

        let tables = kuna_thumbswitch::HalfwordTables::new(
            file,
            arch.manage().get_default_data_space().cloned(),
            arch.max_jumptable_size as usize,
        );
        let a32_pool = kuna_a32switch::applies(&crate::kuna_imageview::ObjectView::new(file), arch).then(|| kuna_poolref::PoolImage::new(file)).flatten();
        let a32_tables = a32_pool.as_ref().map(|pool| kuna_a32switch::A32Tables::new(arch, pool));
        let a64_pool = kuna_a64switch::applies(file).then(|| kuna_poolref::PoolImage::new(file)).flatten();
        let a64_tables = a64_pool.as_ref().map(|pool| kuna_a64switch::A64Tables::new(arch, pool, seeds));
        let x86_tables = arch
            .analysis_x86listingswitch
            .then(|| kuna_x86listingswitch::X86Tables::new(file, arch))
            .flatten();
        let st = walk::walk(
            translate,
            arch,
            &code_space,
            &coverage.ranges,
            seeds,
            &seed_funcs,
            &painter,
            flow_mode.as_ref(),
            arm_walk.as_ref(),
            &local_entries,
            &tail_transfers,
            detail,
            want_stack_callbacks,
            plan,
            frames,
            resumed,
            tables.as_ref(),
            a32_tables.as_ref(),
            a64_tables.as_ref(),
            x86_tables.as_ref(),
            memo,
        );

        let refs = kuna_compactrefs::ReferenceIndex::new(st.refs);

        Listing {
            insns: st.insns,
            refs,
            funcs: st.funcs,
            coverage,
            has_assembly: detail.assembly,
            has_refs: detail.refs,
            stack_callback_refs: st
                .stack_callback_refs
                .into_iter()
                .filter(|_| arch.analysis_fast_funcdisc)
                .map(|(target, source)| (source, target))
                .collect(),
            pushed_code: st.pushed_code,
            past_pushes: if arch.analysis_fast_funcdisc { BTreeSet::new() } else { st.past_pushes },
            mode_runs: st.mode_runs,
            a32_extents: painter.a32_extents().to_vec(),
            x86_switch_rebuild: x86_tables.is_some(),
            mips_transfers,
            noreturn_slots: BTreeSet::new(),
            named_data: BTreeSet::new(),
            library_names: Vec::new(),
        }
    }

    /// (kuna `rawdiscover`) Build a Listing for a **headerless** image, from
    /// explicit executable ranges and seeds rather than from an `object::File`.
    ///
    /// The three inputs [`Listing::build_with_meta_planned`] reads off the object
    /// file have honest inert values here: the executable universe is the raw
    /// loader's synthetic `CODE` section, the decode-mode painter is empty (a raw
    /// image carries no ARM `$t` markers or Cortex-M vector table, and
    /// `--isa arm|thumb` has already painted any whole-image claim), and the
    /// PPC64 local-entry fold is empty. The walk itself is the same one.
    ///
    /// Returns an empty Listing when the architecture publishes no default code
    /// space, matching the object-backed constructor.
    pub fn build_raw(
        arch: &Architecture,
        translate: &dyn Translate,
        code_space: &Rc<AddrSpace>,
        exec_ranges: &[(u64, u64)],
        seeds: &[u64],
        detail: ListingDetail,
    ) -> Listing {
        Self::build_raw_resuming(arch, translate, code_space, exec_ranges, seeds, detail, None)
    }

    /// Continue a raw partition for private evidence. Previously decoded
    /// instructions keep their ordinary partition records.
    #[allow(clippy::too_many_arguments)]
    fn build_raw_resuming(
        arch: &Architecture,
        translate: &dyn Translate,
        code_space: &Rc<AddrSpace>,
        exec_ranges: &[(u64, u64)],
        seeds: &[u64],
        detail: ListingDetail,
        resumed: Option<walk::WalkState>,
    ) -> Listing {
        let coverage = ExecutableCoverage::from_ranges(exec_ranges.to_vec());
        let seed_funcs: BTreeMap<u64, DiscoveredFunction> = seeds
            .iter()
            .map(|&entry| {
                (
                    entry,
                    DiscoveredFunction {
                        entry,
                        name: None,
                        // A raw image has no symbol table, so no seed came from one.
                        from_symbol: false,
                        has_no_return: false,
                        call_fixup: None,
                    },
                )
            })
            .collect();
        let st = walk::walk(
            translate,
            arch,
            code_space,
            &coverage.ranges,
            seeds,
            &seed_funcs,
            &context::ContextPainter::empty(),
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            detail,
            /* want_stack_callbacks = */ false,
            &WalkPlan::serial(),
            None,
            resumed,
            None,
            None,
            None,
            None,
            None,
        );
        let refs = kuna_compactrefs::ReferenceIndex::new(st.refs);
        Listing {
            insns: st.insns,
            refs,
            funcs: st.funcs,
            coverage,
            has_assembly: detail.assembly,
            has_refs: detail.refs,
            stack_callback_refs: Vec::new(),
            pushed_code: BTreeMap::new(),
            past_pushes: BTreeSet::new(),
            mode_runs: Vec::new(),
            a32_extents: Vec::new(),
            x86_switch_rebuild: false,
            mips_transfers: Vec::new(),
            noreturn_slots: BTreeSet::new(),
            named_data: BTreeSet::new(),
            library_names: Vec::new(),
        }
    }

    /// Test-only: a Listing over exactly `insns`, with no xrefs, no discovered
    /// functions and one all-covering exec range. `has_assembly` selects whether the
    /// instruction model claims to carry disassembly text, so a consumer's own unit
    /// tests can pin either path without a live SLEIGH decoder.
    #[cfg(test)]
    pub(crate) fn from_insns_for_test(insns: Vec<Insn>, has_assembly: bool) -> Listing {
        Listing {
            insns: insns.into_iter().map(|i| (i.addr, i)).collect(),
            refs: kuna_compactrefs::ReferenceIndex::default(),
            funcs: BTreeMap::new(),
            coverage: ExecutableCoverage::from_ranges(vec![(0, u64::MAX)]),
            has_assembly,
            has_refs: false,
            stack_callback_refs: Vec::new(),
            pushed_code: BTreeMap::new(),
            past_pushes: BTreeSet::new(),
            mode_runs: Vec::new(),
            a32_extents: Vec::new(),
            x86_switch_rebuild: false,
            mips_transfers: Vec::new(),
            noreturn_slots: BTreeSet::new(),
            named_data: BTreeSet::new(),
            library_names: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_model_for_test(
        insns: Vec<Insn>,
        funcs: Vec<DiscoveredFunction>,
        stack_callback_refs: Vec<(u64, u64)>,
        exec_ranges: Vec<(u64, u64)>,
    ) -> Listing {
        Listing {
            insns: insns.into_iter().map(|i| (i.addr, i)).collect(),
            refs: kuna_compactrefs::ReferenceIndex::default(),
            funcs: funcs.into_iter().map(|f| (f.entry, f)).collect(),
            coverage: ExecutableCoverage::from_ranges(exec_ranges),
            has_assembly: true,
            has_refs: false,
            stack_callback_refs,
            pushed_code: BTreeMap::new(),
            past_pushes: BTreeSet::new(),
            mode_runs: Vec::new(),
            a32_extents: Vec::new(),
            x86_switch_rebuild: false,
            mips_transfers: Vec::new(),
            noreturn_slots: BTreeSet::new(),
            named_data: BTreeSet::new(),
            library_names: Vec::new(),
        }
    }

    /// Test-only: the same Listing going on at each target of `pushes`, a push and
    /// its value.
    #[cfg(test)]
    pub(crate) fn with_pushed_code_for_test(mut self, pushes: Vec<(u64, u64)>) -> Listing {
        self.pushed_code = pushes.iter().map(|&(push, target)| (target, push)).collect();
        self.stack_callback_refs = pushes;
        self
    }

    /// Test-only: the same Listing with `refs` as its cross-reference model.
    #[cfg(test)]
    pub(crate) fn with_refs_for_test(mut self, refs: Vec<Reference>) -> Listing {
        self.refs = kuna_compactrefs::ReferenceIndex::new(refs);
        self.has_refs = true;
        self
    }

    /// Seed the discovered-function model's `has_no_return` / `call_fixup` flags
    /// from the load-time Known passes (the `noreturn_known` / `callfixup` pass
    /// outputs, by entry VMA), so a Listing consumer can skip already-modeled
    /// callees and treat a Known-no-return callee as terminal evidence.
    ///
    /// Consumes and returns `self` (a builder-style post-build refinement): the
    /// keystone walk does not know the Known/fixup facts (they come from sibling
    /// passes), so they are layered on after `build`. A no-return seed VMA with
    /// no matching `DiscoveredFunction` is kept in [`Self::noreturn_slots`] (an
    /// import's GOT slot carries one); a call-fixup seed without one is ignored.
    #[must_use]
    pub fn with_noreturn_seeds(mut self, noreturn: &[u64], callfixup: &[u64]) -> Listing {
        for &addr in noreturn {
            match self.funcs.get_mut(&addr) {
                Some(f) => f.has_no_return = true,
                None => {
                    self.noreturn_slots.insert(addr);
                }
            }
        }
        for &addr in callfixup {
            if let Some(f) = self.funcs.get_mut(&addr) {
                // A nonempty marker is all the consumer reads (`call_fixup.is_some()`).
                if f.call_fixup.is_none() {
                    f.call_fixup = Some(String::new());
                }
            }
        }
        self
    }

    /// Record the statically linked library functions the image has no symbol
    /// for, sorted by entry, so a consumer can treat them like imports.
    #[must_use]
    pub fn with_library_names(mut self, names: Vec<(u64, String)>) -> Listing {
        self.library_names = names;
        self
    }

    pub fn library_names(&self) -> &[(u64, String)] {
        &self.library_names
    }

    /// The no-return seeds that name no discovered function (see
    /// [`Self::with_noreturn_seeds`]).
    pub fn noreturn_slots(&self) -> &BTreeSet<u64> {
        &self.noreturn_slots
    }

    /// (kuna `aiflinear`) Name `named` as the addresses decoded code reads or
    /// forms as a value: the gap walk's linear decode stops at one.
    pub(crate) fn set_named_data(&mut self, named: BTreeSet<u64>) {
        self.named_data = named;
    }

    /// Whether decoded code names an address in `[start, end)` as data.
    pub(crate) fn names_data_in(&self, start: u64, end: u64) -> bool {
        self.named_data.range(start..end).next().is_some()
    }

    // ---- instruction model ----

    /// The instruction starting exactly at `vma`, if one was decoded.
    pub fn instruction_at(&self, vma: u64) -> Option<&Insn> {
        self.insns.get(&vma)
    }

    /// True iff a decoded instruction starts exactly at `vma`.
    pub fn is_instruction_start(&self, vma: u64) -> bool {
        self.insns.contains_key(&vma)
    }

    /// The number of decoded instructions.
    pub fn num_instructions(&self) -> usize {
        self.insns.len()
    }

    /// Iterate the decoded instructions in address order.
    pub fn instructions(&self) -> impl Iterator<Item = (&u64, &Insn)> {
        self.insns.iter()
    }

    /// Iterate decoded instructions in `[start, end)`, or from `start` onward
    /// when `end` is `None`.
    pub fn instructions_in_range(
        &self,
        start: u64,
        end: Option<u64>,
    ) -> impl DoubleEndedIterator<Item = (&u64, &Insn)> {
        let end = end.map(|end| end.max(start));
        self.insns.range((
            Bound::Included(start),
            end.map_or(Bound::Unbounded, Bound::Excluded),
        ))
    }

    /// The last decoded instruction that starts strictly before `vma`.
    pub fn instruction_before(&self, vma: u64) -> Option<&Insn> {
        self.instruction_entry_before(vma).map(|(_, insn)| insn)
    }

    /// The address and instruction of the last decoded instruction strictly before `vma`.
    pub(crate) fn instruction_entry_before(&self, vma: u64) -> Option<(u64, &Insn)> {
        self.insns
            .range(..vma)
            .next_back()
            .map(|(&address, insn)| (address, insn))
    }

    /// The VMA of the first decoded instruction that starts strictly after `vma`
    /// (the upper bound of an undefined gap that begins at `vma`). `None` if no
    /// decoded instruction starts after `vma` (the gap runs to the end of the
    /// executable image). Used by the AIF gap-walk to scope the "must-decode-here"
    /// interior of a gap (`aif`).
    pub fn next_instruction_start_after(&self, vma: u64) -> Option<u64> {
        self.insns.range(vma.checked_add(1)?..).next().map(|(&a, _)| a)
    }

    /// The executable-range universe `[lo, hi)` the Listing covers (sorted,
    /// disjoint). The AIF gap-walk (`aif`) needs it to bound its speculative
    /// gap decode (`memory.contains` / executable-block guard).
    pub fn exec_ranges(&self) -> &[(u64, u64)] {
        &self.coverage.ranges
    }

    /// Whether a reference model was built. False for a Listing built with
    /// [`ListingDetail::refs`] off — and for one with nothing to walk — where
    /// every reference query answers "none" because none were ever filed.
    ///
    /// A consumer whose result depends on the *absence* of a reference (the
    /// `tailcallentry` guards do) has to check this first: an empty bucket is
    /// otherwise indistinguishable from an unbuilt model.
    pub fn has_refs(&self) -> bool {
        self.has_refs
    }

    /// Whether [`Insn::mnemonic`]/[`Insn::operands`] carry disassembly text. False
    /// for a Listing built with [`ListingDetail::assembly`] off, whose only text
    /// reader (AIF's prologue fingerprint) re-decodes the addresses it needs.
    pub fn has_assembly(&self) -> bool {
        self.has_assembly
    }

    pub(crate) fn stack_callback_refs(&self) -> &[(u64, u64)] {
        &self.stack_callback_refs
    }

    /// Each address a function pushes and goes on at, which is no function's, with
    /// the push.
    pub(crate) fn pushed_code(&self) -> &BTreeMap<u64, u64> {
        &self.pushed_code
    }

    /// The functions that only code past [`Self::pushed_code`] calls; none with
    /// `fast_funcdisc`. The gap walk compares no gap with them, as more openings
    /// to compare with make it take more blocks for functions.
    pub(crate) fn past_pushes(&self) -> &BTreeSet<u64> {
        &self.past_pushes
    }

    /// The ARM `TMode` paints over proven code whose mode the context database
    /// disagrees with, for the analysis commit to apply after every other
    /// decode-mode paint (see [`kuna_flowmode`]).
    pub fn decode_mode_paints(&self) -> Vec<crate::pass::ContextPaint> {
        self.mode_runs
            .iter()
            .map(|&(addr, end, value)| crate::pass::ContextPaint {
                addr,
                end: Some(end),
                var: "TMode",
                value,
            })
            .collect()
    }

    /// (kuna `armfuncmode`) Whether `vma` lies in an extent the pass painted A32
    /// from function-symbol evidence.
    pub fn in_a32_symbol_extent(&self, vma: u64) -> bool {
        let at = self.a32_extents.partition_point(|&(start, _)| start <= vma);
        at > 0 && vma < self.a32_extents[at - 1].1
    }

    /// The decoded instruction whose `[addr, addr+len)` byte span contains `vma`
    /// (its start *or* interior), if any (ordered interior lookup).
    fn instruction_covering(&self, vma: u64) -> Option<&Insn> {
        let (_, insn) = self.insns.range(..=vma).next_back()?;
        let end = insn.addr.wrapping_add(insn.len as u64);
        (vma >= insn.addr && vma < end).then_some(insn)
    }

    // ---- code-unit partition (design §2.4 / §6) ----

    /// The code/data partition class of `vma` (design §2.4): the start-or-interior
    /// of a decoded instruction is [`CodeUnit::Instruction`]; any other VMA inside
    /// an executable range is [`CodeUnit::Undefined`]; everything outside the
    /// executable ranges is conservatively [`CodeUnit::Data`].
    ///
    /// This is the partition the walk leaves behind (`partition_code_units` in the
    /// design): the keystone has no per-byte symbol-typed-data model, so "Data"
    /// here means "not in an executable range" — the conservative split the two
    /// relevant consumers need (A's "fell into data" is `!is_instruction_start`;
    /// AIF's gap walk is `first_undefined_after`).
    pub fn code_unit_at(&self, vma: u64) -> CodeUnit {
        if let Some(insn) = self.instruction_covering(vma) {
            return CodeUnit::Instruction(insn.addr);
        }
        if self.in_exec(vma) {
            CodeUnit::Undefined
        } else {
            CodeUnit::Data(vma, 0)
        }
    }

    /// True iff `code_unit_at(vma)` is [`CodeUnit::Data`] (A's "fell into data").
    pub fn is_data(&self, vma: u64) -> bool {
        matches!(self.code_unit_at(vma), CodeUnit::Data(..))
    }

    /// True iff `code_unit_at(vma)` is [`CodeUnit::Undefined`] — an executable-range
    /// VMA that is neither code nor typed data.
    pub fn is_undefined(&self, vma: u64) -> bool {
        matches!(self.code_unit_at(vma), CodeUnit::Undefined)
    }

    /// The first [`CodeUnit::Undefined`] VMA strictly after `vma` (AIF gap walk).
    ///
    /// Scans forward from `vma + 1`, skipping over each decoded instruction's byte
    /// span; returns the first executable-range address that is not covered by an
    /// instruction, or `None` if every executable byte after `vma` is covered.
    pub fn first_undefined_after(&self, vma: u64) -> Option<u64> {
        self.first_undefined_at_or_after(vma.checked_add(1)?)
    }

    pub(crate) fn first_undefined_at_or_after(&self, mut probe: u64) -> Option<u64> {
        loop {
            // Advance past any executable range we have already fallen off the end
            // of, snapping `probe` up to the next range's low bound.
            let (lo, hi) = self.range_containing_or_after(probe)?;
            if probe < lo {
                probe = lo;
            }
            // Within [lo, hi): if covered by an instruction, jump to its end and
            // retry; otherwise this is the first undefined byte.
            match self.instruction_covering(probe) {
                Some(insn) => {
                    let end = insn.addr.wrapping_add(insn.len as u64);
                    if end <= probe {
                        return Some(probe); // degenerate; avoid a non-advancing loop
                    }
                    probe = end;
                    if probe >= hi {
                        // Fell off this range; continue with the next range.
                        probe = hi;
                    }
                }
                None => return Some(probe),
            }
        }
    }

    pub(crate) fn has_section_origins(&self) -> bool {
        self.coverage.section_backed
    }

    /// True iff `vma` lands inside any executable range `[lo, hi)`.
    fn in_exec(&self, vma: u64) -> bool {
        self.coverage.ranges.iter().any(|&(lo, hi)| vma >= lo && vma < hi)
    }

    /// The executable range containing `vma`, else the first range starting at-or
    /// -after `vma` (exec ranges are sorted by low bound).
    pub(crate) fn range_containing_or_after(&self, vma: u64) -> Option<(u64, u64)> {
        self.coverage.ranges.iter().copied().find(|&(_, hi)| vma < hi)
    }

    // ---- xref model (read-only, design §6 / PR4) ----
    //
    // Every reader below answers over the model that was actually built, so each
    // reports "none" on a PARTITION_ONLY Listing; `has_refs` is what tells that
    // apart from a genuinely unreferenced address. They stay callable there on
    // purpose — the walk-equivalence test reads them to pin that a
    // partition-only build files nothing.

    /// Incoming references to `to` (callers / branch sources), sorted by source
    /// VMA then kind, de-duplicated on `(from, to, kind)`.
    pub fn refs_to(&self, to: u64) -> &[Reference] {
        self.refs.to(to)
    }

    /// True iff a call names `entry`.
    pub fn is_called(&self, entry: u64) -> bool {
        self.refs_to(entry).iter().any(|r| r.kind == RefKind::Call)
    }

    /// Every function entry, address-sorted, without the `guessed` ones no call
    /// names: the gap walk accepts blocks inside a body too, so such an entry is no
    /// evidence that a function starts there.
    pub fn attested_functions(&self, guessed: &std::collections::BTreeSet<u64>) -> Vec<u64> {
        self.functions().map(|(&e, _)| e).filter(|e| !guessed.contains(e) || self.is_called(*e)).collect()
    }

    /// Outgoing references from `from`, sorted by target VMA then kind,
    /// de-duplicated on `(from, to, kind)`.
    pub fn refs_from(&self, from: u64) -> &[Reference] {
        self.refs.from(from)
    }

    /// Iterate every distinct reference *source* VMA in address order (the
    /// call-site / reference worklist a consumer drives).
    pub fn ref_source_iter(&self) -> impl Iterator<Item = u64> + '_ {
        self.refs.sources()
    }

    /// True iff anything references `to`.
    pub fn has_refs_to(&self, to: u64) -> bool {
        !self.refs.to(to).is_empty()
    }

    /// The number of (distinct) references to `to` — equal to the number of
    /// distinct referencing sites after dedup.
    pub fn ref_count_to(&self, to: u64) -> usize {
        self.refs.to(to).len()
    }

    // ---- function model (ordered, design §6 / PR3) ----

    /// The function entry at exactly `vma`, if any.
    pub fn function_at(&self, vma: u64) -> Option<&DiscoveredFunction> {
        self.funcs.get(&vma)
    }

    /// The function whose entry is the greatest `<= vma` — the function *containing*
    /// `vma` (ordered interval lookup, `range(..=vma).next_back()`, the faithful
    /// analog of Ghidra's ordered FunctionManager).
    ///
    /// Note this is an entry-ordered containment: it returns the nearest preceding
    /// function entry; it does not bound `vma` by that function's extent (the
    /// keystone tracks entries, not function bodies).
    pub fn function_containing(&self, vma: u64) -> Option<&DiscoveredFunction> {
        self.funcs.range(..=vma).next_back().map(|(_, f)| f)
    }

    /// The next function strictly after `vma`, by address (ordered query).
    pub fn next_function_after(&self, vma: u64) -> Option<&DiscoveredFunction> {
        self.funcs.range(vma.checked_add(1)?..).next().map(|(_, f)| f)
    }

    /// The number of discovered/seeded functions.
    pub fn function_count(&self) -> usize {
        self.funcs.len()
    }

    /// Take `entries` out of the function set; what the walk decoded stays.
    pub(crate) fn forget_functions(&mut self, entries: &std::collections::BTreeSet<u64>) {
        self.funcs.retain(|entry, _| !entries.contains(entry));
    }

    /// Iterate the functions in address order.
    pub fn functions(&self) -> impl Iterator<Item = (&u64, &DiscoveredFunction)> {
        self.funcs.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insn(addr: u64) -> Insn {
        Insn {
            addr,
            len: 1,
            call_count: 0,
            fall_through: addr.checked_add(1),
            flow: Default::default(),
            flows: Vec::new(),
            mnemonic: "".into(),
            operands: String::new(),
            pcode: None,
        }
    }

    #[test]
    fn instruction_ranges_are_start_inclusive_and_end_exclusive() {
        let insns = [0x10, 0x20, u64::MAX]
            .into_iter()
            .map(|addr| (addr, insn(addr)))
            .collect();
        let listing = Listing {
            insns,
            refs: kuna_compactrefs::ReferenceIndex::default(),
            funcs: BTreeMap::new(),
            coverage: ExecutableCoverage::from_ranges(Vec::new()),
            has_assembly: true,
            has_refs: true,
            stack_callback_refs: Vec::new(),
            pushed_code: BTreeMap::new(),
            past_pushes: BTreeSet::new(),
            mode_runs: Vec::new(),
            a32_extents: Vec::new(),
            x86_switch_rebuild: false,
            mips_transfers: Vec::new(),
            noreturn_slots: BTreeSet::new(),
            named_data: BTreeSet::new(),
            library_names: Vec::new(),
        };
        let addrs = |start, end| {
            listing
                .instructions_in_range(start, end)
                .map(|(&addr, _)| addr)
                .collect::<Vec<_>>()
        };

        assert_eq!(addrs(0x10, Some(0x20)), vec![0x10]);
        assert_eq!(addrs(0x15, Some(u64::MAX)), vec![0x20]);
        assert_eq!(addrs(0x20, None), vec![0x20, u64::MAX]);
        assert!(addrs(0x20, Some(0x20)).is_empty());
        assert!(addrs(0x20, Some(0x10)).is_empty());
    }

    #[test]
    fn x86_switch_resume_rebuilds_the_ordinary_partition_before_refusing_old_proofs() {
        use kuna_sleigh::{globalcontext::ContextInternal, sleigh::Sleigh};
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let path = root.join("decompiler/crates/kuna-analysis/tests/fixtures/x86listingswitch_i386");
        let path = path.to_str().unwrap();
        let bytes = std::fs::read(path).unwrap();
        let file = object::File::parse(&*bytes).unwrap();
        let sla = std::fs::read(root.join("specs/Ghidra/Processors/x86/data/languages/x86.sla")).unwrap();
        for detail in [ListingDetail::FULL, ListingDetail::PARTITION_ONLY] {
            for disable in [false, true] {
                let loader = ObjectLoadImage::from_bytes_silent(path, &bytes).unwrap();
                let mut engine = Sleigh::new(Box::new(loader), Box::new(ContextInternal::new()));
                engine.initialize_from_sla(&sla).unwrap();
                engine.base().manager().truncate_space("ram", 4).unwrap();
                engine.set_context_default("addrsize", 1);
                engine.set_context_default("opsize", 1);
                let mut loader = ObjectLoadImage::from_bytes_silent(path, &bytes).unwrap();
                loader.attach_to_space(Rc::clone(
                    engine.base().manager().get_default_code_space().unwrap(),
                ));
                engine.set_loader(Box::new(loader));
                let mut arch = Architecture::new("x86:LE:32:default:gcc", engine);
                arch.analysis_x86listingswitch = true;
                let mut seeds = vec![0x100000, 0x1004f0];
                let expanded = Listing::build_with_meta_without_image(
                    &file, &arch, arch.translate(), &seeds, &seeds, &[], detail,
                );
                assert!(expanded.is_instruction_start(0x100440));
                assert!(expanded.function_at(0x100510).is_some());
                if disable {
                    arch.analysis_x86listingswitch = false;
                } else {
                    seeds.push(0x10040d);
                }
                let resumed = expanded.resume(
                    &file, &arch, arch.translate(), &seeds, &seeds, &[], detail, &WalkPlan::serial(),
                );
                let fresh = Listing::build_with_meta_without_image(
                    &file, &arch, arch.translate(), &seeds, &seeds, &[], detail,
                );
                for case in [0x100440, 0x100460, 0x1004b0, 0x1004d0] {
                    assert!(!resumed.is_instruction_start(case));
                }
                assert!(resumed.function_at(0x100510).is_none());
                let partition = |listing: &Listing| {
                    listing.instructions()
                        .map(|(&at, insn)| (at, insn.len, insn.fall_through, insn.flow, insn.call_count, insn.flows.clone()))
                        .collect::<Vec<_>>()
                };
                assert_eq!(partition(&resumed), partition(&fresh));
                assert_eq!(resumed.funcs, fresh.funcs);
                assert_eq!(resumed.refs, fresh.refs);
            }
        }
    }

    #[test]
    fn a_noreturn_seed_with_no_function_is_kept_as_a_slot() {
        use crate::listing::model::DiscoveredFunction;
        let func = DiscoveredFunction { entry: 0x10, name: None, from_symbol: true, has_no_return: false, call_fixup: None };
        let listing = Listing::from_model_for_test(Vec::new(), vec![func], Vec::new(), vec![(0, 0x100)])
            .with_noreturn_seeds(&[0x10, 0x3fd8], &[0x3fe0]);
        assert!(listing.function_at(0x10).is_some_and(|f| f.has_no_return));
        assert_eq!(listing.noreturn_slots().iter().copied().collect::<Vec<_>>(), vec![0x3fd8]);
    }
}
