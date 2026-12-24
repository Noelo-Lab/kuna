//! (kuna `rulecache`) A subvariable trace that declined is not run again until
//! something it read changes.
//!
//! The subvariable rules trace a value across the function before most of them
//! decline, and a rule-pool run that makes many passes repeats every trace in
//! every pass. From the [`FIRST_PASS`]th pass of a run on, the trace notes what
//! it reads, through [`Funcdata::read_vn`] and [`Funcdata::read_op`], and a
//! decline is kept under what the trace started from, with the generation of
//! each Varnode read and of the first input of each op read, which every change
//! to the op advances ([`Funcdata::bump_cse_root`]). The next trace from there
//! whose generations all still match would decline again and is skipped. The
//! entries live for one run of the pool, so what only other actions change
//! (prototypes, heritage, locked types) cannot make one stale.

use std::cell::{Cell, RefCell};

use kuna_base::types::uintb;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::FxHashMap;
use crate::op::PcodeOp;
use crate::varnode::Varnode;

/// The pass of a pool run from which declines are kept. A shorter run, which
/// is every run on most functions, pays nothing for the cache.
const FIRST_PASS: u32 = 8;

/// The most declines a run keeps before it starts over.
const MAX_ENTRIES: usize = 200_000;

/// What a subvariable trace starts from: with the graph, all that decides it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Start {
    pub root: VarnodeId,
    pub mask: uintb,
    pub aggr: bool,
    pub sext: bool,
    pub big: bool,
    /// The trace declines a web `flagwidth` keeps.
    pub keep: bool,
}

/// The generations a declined trace read.
type Decline = Box<[(VarnodeId, u64)]>;

/// The declines of the current pool run, and what the trace now running read.
#[derive(Default)]
pub(crate) struct RuleCache {
    /// `None` until the run is long enough to keep declines.
    declines: Option<FxHashMap<Start, Decline>>,
    /// The number of the current long pool run, 0 before its [`FIRST_PASS`].
    run: u32,
    runs: u32,
    noting: Cell<bool>,
    vns: RefCell<Vec<VarnodeId>>,
    ops: RefCell<Vec<OpId>>,
}

impl RuleCache {
    #[cold]
    #[inline(never)]
    fn note_vn(&self, vn: VarnodeId) {
        let mut vns = self.vns.borrow_mut();
        if vns.last() != Some(&vn) {
            vns.push(vn);
        }
    }

    #[cold]
    #[inline(never)]
    fn note_op(&self, op: OpId) {
        let mut ops = self.ops.borrow_mut();
        if ops.last() != Some(&op) {
            ops.push(op);
        }
    }
}

impl Funcdata {
    /// Read a Varnode in a trace whose decline may be kept.
    #[inline(always)]
    pub(crate) fn read_vn(&self, vn: VarnodeId) -> Option<&Varnode> {
        if self.rule_cache.noting.get() {
            self.rule_cache.note_vn(vn);
        }
        self.vbank().get(vn)
    }

    /// Read an op in a trace whose decline may be kept.
    #[inline(always)]
    pub(crate) fn read_op(&self, op: OpId) -> Option<&PcodeOp> {
        if self.rule_cache.noting.get() {
            self.rule_cache.note_op(op);
        }
        self.obank().get(op)
    }

    /// Stop noting: the running trace read or recorded something the
    /// generations do not cover, so its decline must not be kept.
    pub(crate) fn drop_rule_reads(&self) {
        self.rule_cache.noting.set(false);
    }

    /// A rule pool begins pass `pass` (from 1) of a run.
    pub(crate) fn start_rule_pass(&mut self, pass: u32) {
        if pass < FIRST_PASS {
            self.rule_cache.run = 0;
        } else if self.rule_cache.run == 0 {
            self.rule_cache.runs += 1;
            self.rule_cache.run = self.rule_cache.runs;
        }
        if pass < FIRST_PASS || !self.get_arch().rulecache {
            self.rule_cache.declines = None;
        } else if self.rule_cache.declines.is_none() {
            self.rule_cache.declines = Some(Default::default());
        }
    }

    /// The number of the current long pool run, or 0 in a run too short to
    /// remember anything, in which a change to an op advances no generation.
    #[inline(always)]
    pub(crate) fn long_rule_run(&self) -> u32 {
        self.rule_cache.run
    }

    /// Would the trace from `start` decline again, having read only what is
    /// unchanged? If not, its reads are noted from here on.
    #[inline]
    pub(crate) fn trace_declines(&self, start: &Start) -> bool {
        self.rule_cache.declines.as_ref().is_some_and(|d| self.known_decline(d, start))
    }

    #[inline(never)]
    fn known_decline(&self, declines: &FxHashMap<Start, Decline>, start: &Start) -> bool {
        let known = declines.get(start).is_some_and(|e| {
            e.iter().all(|&(id, gen)| self.vbank().get(id).is_some_and(|v| v.dirty_gen() == gen))
        });
        if !known {
            self.rule_cache.vns.borrow_mut().clear();
            self.rule_cache.ops.borrow_mut().clear();
            self.rule_cache.noting.set(true);
        }
        known
    }

    /// The trace from `start` is over. Keep its decline unless it applied or
    /// its reads were dropped.
    #[inline]
    pub(crate) fn finish_trace(&mut self, start: Start, declined: bool) {
        if let Some(mut declines) = self.rule_cache.declines.take() {
            self.keep_decline(&mut declines, start, declined);
            self.rule_cache.declines = Some(declines);
        }
    }

    #[inline(never)]
    fn keep_decline(&self, declines: &mut FxHashMap<Start, Decline>, start: Start, declined: bool) {
        let cache = &self.rule_cache;
        if !cache.noting.replace(false) || !declined {
            declines.remove(&start);
            return;
        }
        let mut vns = cache.vns.borrow_mut();
        for &op in cache.ops.borrow().iter() {
            let Some(first) = self.obank().get(op).and_then(|o| o.get_in(0)) else {
                declines.remove(&start);
                return;
            };
            vns.push(first);
        }
        vns.sort_unstable();
        vns.dedup();
        let gens: Option<Decline> = vns.iter().map(|&id| Some((id, self.vbank().get(id)?.dirty_gen()))).collect();
        let Some(decline) = gens else {
            declines.remove(&start);
            return;
        };
        if declines.len() >= MAX_ENTRIES {
            declines.clear();
        }
        declines.insert(start, decline);
    }
}
