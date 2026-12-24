//! (kuna `seededentry`) The walk of a function entry a caller seeds with a
//! decode mode of its own (`ConsoleProgram::seed_function`), over code the image
//! does not already decode as part of a function.
//!
//! [`CodeCover`] is what the image's own functions decode, each read from its
//! entry in the committed context. [`seed_flow`] decodes from the seed, carrying
//! the seed's context along direct branches and calls, and follows a
//! mode-switching call or branch (ARM `blx`, MIPS `jalx`) into the mode its
//! SLEIGH `globalset` commits at the target. It never enters covered code, with
//! one exception: a seed at an address the image decodes in another context
//! takes that function over, up to the next function start.
//!
//! Both decode in a private [`kuna_sleigh::kuna_contextscope::ContextScope`]
//! that is dropped, with the seeded variables protected from decode-time writes,
//! since a commit fills the database up to the next change point.
//!
//! The instruction after an unconditional direct call is held back until the
//! callee is shown to return. A stripped image names no no-return function, and
//! the bytes after a call to one are often another function in another mode.

use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::kuna_fasthash::FxHashMap;
use kuna_sleigh::globalcontext::ContextBitRange;
use kuna_sleigh::translate::ContextCommitRecord;
use smallvec::SmallVec;

use super::classify::Classified;
use super::decode::decode_flow;
use super::kuna_armwalkmode::{ReturnSearch, return_evidence};

/// The return-search budget of one walk; past it a callee is taken to return.
const RETURN_SEARCH_BUDGET: usize = 1 << 22;

/// The program a walk decodes: its architecture, code space and the ascending,
/// disjoint executable `(start, end)` ranges.
pub struct SeedImage<'a> {
    pub arch: &'a Architecture,
    pub code_space: &'a Rc<AddrSpace>,
    pub ranges: &'a [(u64, u64)],
    /// Ascending entries of the functions known not to return.
    pub noreturn: &'a [u64],
}

/// One decoded instruction: whether it leaves the function as a return does,
/// and the successors followed inside the function.
#[derive(Default)]
struct Step {
    leaves: bool,
    successors: SmallVec<[u64; 2]>,
}

/// The code the image's own functions decode.
#[derive(Default)]
pub struct CodeCover {
    steps: FxHashMap<u64, Step>,
    spans: Vec<(u64, u64)>,
    starts: Vec<u64>,
}

/// What a seed's walk adds to the image.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SeedFlow {
    /// The `(variable, start, end, value)` context of the instructions decoded.
    pub paints: Vec<(String, u64, u64, u32)>,
    /// The targets of the calls it decoded, ascending, without the seed itself.
    pub callees: Vec<u64>,
}

impl SeedImage<'_> {
    fn at(&self, vma: u64) -> Address {
        Address::new(Rc::clone(self.code_space), vma)
    }

    /// Clears a target's mode bit where bit 0 encodes the mode.
    fn isa_mask(&self) -> u64 {
        let id = &self.arch.archid;
        if crate::loadimage_object::is_arm32_language(id) || id.starts_with("MIPS:") { !1 } else { !0 }
    }

    /// The instruction at `vma`, ending inside its executable range.
    fn decode(&self, vma: u64) -> Option<(u64, Classified)> {
        let after = self.ranges.partition_point(|&(lo, _)| lo <= vma);
        let &(_, range_end) = self.ranges[..after].last().filter(|&&(_, hi)| vma < hi)?;
        let (len, classified) = decode_flow(self.arch.translate(), vma, self.code_space).ok()?;
        let end = vma.checked_add(u64::from(len)).filter(|&end| len != 0 && end <= range_end)?;
        Some((end, classified))
    }

    /// The fall-through, unless an unconditional call to a no-return function
    /// takes it. A predicated call leaves it live.
    fn fall_through(&self, classified: &Classified, mask: u64) -> Option<u64> {
        let ends = !classified.flow.is_conditional
            && matches!(classified.calls(), [target]
                if self.noreturn.binary_search(&(target & mask)).is_ok());
        classified.fall_through.filter(|_| !ends)
    }
}

impl CodeCover {
    /// Decode every function of `image` from its entry in the committed context,
    /// with `vars` protected. `walked` adds `(start, end)` instruction spans the
    /// commit's own discovery decoded, which knows the jump tables.
    pub fn build(
        image: &SeedImage<'_>,
        entries: &[u64],
        vars: &[&str],
        walked: Vec<(u64, u64)>,
    ) -> KunaResult<CodeCover> {
        let _scope = private_context(image, vars)?;
        let mask = image.isa_mask();
        let mut cover = CodeCover { spans: walked, ..CodeCover::default() };
        cover.starts = entries.iter().map(|vma| vma & mask).collect();
        cover.starts.sort_unstable();
        cover.starts.dedup();
        for at in 0..cover.starts.len() {
            let mut pending: SmallVec<[u64; 16]> = SmallVec::from_slice(&[cover.starts[at]]);
            while let Some(vma) = pending.pop() {
                if cover.steps.contains_key(&vma) {
                    continue;
                }
                let Some((end, classified)) = image.decode(vma) else { continue };
                let mut step =
                    Step { leaves: return_evidence(classified.flow, true), ..Step::default() };
                step.successors.extend(classified.branches().iter().map(|target| target & mask));
                step.successors.extend(image.fall_through(&classified, mask));
                pending.extend_from_slice(&step.successors);
                cover.steps.insert(vma, step);
                cover.spans.push((vma, end));
            }
        }
        merge_spans(&mut cover.spans);
        Ok(cover)
    }

    /// Whether a function of the image decodes the byte at `vma`.
    pub fn contains(&self, vma: u64) -> bool {
        let after = self.spans.partition_point(|&(lo, _)| lo <= vma);
        after > 0 && vma < self.spans[after - 1].1
    }

    /// The first function start above `vma`.
    fn next_start(&self, vma: u64) -> u64 {
        self.starts.get(self.starts.partition_point(|&at| at <= vma)).copied().unwrap_or(u64::MAX)
    }
}

/// Walk from `entry` in `context` over the code of `image` that `cover` does not
/// hold. An entry `cover` holds in the same context adds nothing.
pub fn seed_flow(
    image: &SeedImage<'_>,
    cover: &CodeCover,
    entry: u64,
    context: &BTreeMap<String, u32>,
) -> KunaResult<SeedFlow> {
    let own = if cover.contains(entry) {
        let at = image.at(entry);
        let same = image.arch.with_context_db(|db| {
            context.iter().all(|(var, value)| {
                db.get_variable_value(var.as_bytes(), &at).is_ok_and(|now| now == *value)
            })
        });
        if same {
            return Ok(SeedFlow::default());
        }
        entry..cover.next_start(entry)
    } else {
        0..0
    };
    let vars: Vec<&str> = context.keys().map(String::as_str).collect();
    let hull = image.ranges.first().map_or(0, |r| r.0)..image.ranges.last().map_or(0, |r| r.1);
    let modes = vars
        .iter()
        .map(|var| {
            context_runs(image.arch, image.code_space, var.as_bytes(), hull.start, hull.end)
                .unwrap_or_default()
        })
        .collect();
    let _scope = private_context(image, &vars)?;
    let bits = vars
        .iter()
        .map(|var| image.arch.with_context_db(|db| db.get_variable(var.as_bytes())))
        .collect::<KunaResult<Vec<_>>>()?;
    let mut walk = SeedWalk {
        image,
        cover,
        own,
        modes,
        vars: &vars,
        bits,
        mask: image.isa_mask(),
        pending: BTreeMap::new(),
        steps: FxHashMap::default(),
        held: BTreeMap::new(),
        returns: ReturnSearch::default(),
        budget: RETURN_SEARCH_BUDGET,
        spans: BTreeMap::new(),
        callees: Vec::new(),
    };
    walk.pending.insert(context.values().copied().collect(), vec![entry]);
    walk.run()?;
    Ok(walk.finish(entry))
}

/// The values of the seed's variables, in the order of [`SeedWalk::vars`].
type Mode = SmallVec<[u32; 2]>;

struct SeedWalk<'a> {
    image: &'a SeedImage<'a>,
    cover: &'a CodeCover,
    /// The covered function the seed takes over.
    own: std::ops::Range<u64>,
    /// The image's own context runs, by variable.
    modes: Vec<Vec<(u64, u64, u32)>>,
    vars: &'a [&'a str],
    bits: Vec<ContextBitRange>,
    mask: u64,
    /// The addresses left to decode, by mode.
    pending: BTreeMap<Mode, Vec<u64>>,
    steps: FxHashMap<u64, Step>,
    /// Call address to its callee, its fall-through and the caller's mode.
    held: BTreeMap<u64, (u64, u64, Mode)>,
    returns: ReturnSearch<u64>,
    budget: usize,
    spans: BTreeMap<Mode, Vec<(u64, u64)>>,
    callees: Vec<u64>,
}

impl SeedWalk<'_> {
    fn free(&self, vma: u64) -> bool {
        self.own.contains(&vma) || !self.cover.contains(vma)
    }

    /// Whether the image decodes the function at `vma` in another mode than
    /// `mode`, so that its decode says nothing about the function.
    fn misread(&self, vma: u64, mode: &Mode) -> bool {
        !self.free(vma)
            && self.modes.iter().zip(mode).any(|(runs, value)| {
                let after = runs.partition_point(|&(lo, ..)| lo <= vma);
                after > 0 && runs[after - 1].2 != *value
            })
    }

    fn run(&mut self) -> KunaResult<()> {
        loop {
            // One mode at a time, so the database is painted per switch and not
            // per instruction.
            while let Some((mode, work)) = self.pending.pop_first() {
                for (var, &value) in self.vars.iter().zip(&mode) {
                    for &(lo, hi) in self.image.ranges {
                        let (lo, hi) = (self.image.at(lo), self.image.at(hi));
                        self.image.arch.with_context_db_mut(|db| {
                            db.set_variable_region(var.as_bytes(), &lo, &hi, value)
                        })?;
                    }
                }
                self.drain(&mode, work);
            }
            if !self.release() {
                return Ok(());
            }
        }
    }

    /// Decode everything reached from `work` without leaving `mode`.
    fn drain(&mut self, mode: &Mode, mut work: Vec<u64>) {
        let alignment = self.alignment(mode);
        while let Some(vma) = work.pop() {
            if !vma.is_multiple_of(alignment) || self.steps.contains_key(&vma) || !self.free(vma) {
                continue;
            }
            let Some((end, classified)) = self.image.decode(vma) else { continue };
            if !self.free(end - 1) {
                continue;
            }
            self.spans.entry(mode.clone()).or_default().push((vma, end));
            let commits = self.image.arch.translate().last_context_commits();
            let mut step = Step { leaves: return_evidence(classified.flow, true), ..Step::default() };
            for &target in classified.branches() {
                step.successors.push(target & self.mask);
                self.follow(mode, &commits, target & self.mask, &mut work);
            }
            let mut misread = false;
            for &target in classified.calls() {
                self.callees.push(target & self.mask);
                let entered = self.follow(mode, &commits, target & self.mask, &mut work);
                misread |= self.misread(target & self.mask, &entered);
            }
            if let Some(next) = self.image.fall_through(&classified, self.mask) {
                match classified.calls() {
                    &[target] if !classified.flow.is_conditional && !misread => {
                        self.held.insert(vma, (target & self.mask, next, mode.clone()));
                    }
                    _ => {
                        step.successors.push(next);
                        work.push(next);
                    }
                }
            }
            self.steps.insert(vma, step);
        }
    }

    /// Queue `target` in the mode the instruction's `commits` leave it in, and
    /// answer that mode.
    fn follow(
        &mut self,
        mode: &Mode,
        commits: &[ContextCommitRecord],
        target: u64,
        work: &mut Vec<u64>,
    ) -> Mode {
        let mut entered = mode.clone();
        for commit in commits {
            let here = commit.addr.get_space().is_some_and(|sp| Rc::ptr_eq(sp, self.image.code_space))
                && commit.addr.get_offset() & self.mask == target;
            for (value, bits) in entered.iter_mut().zip(&self.bits).filter(|_| here) {
                let field = bits.get_mask() << bits.get_shift();
                if commit.word == bits.get_word() && commit.mask & field == field {
                    *value = (commit.value >> bits.get_shift()) & bits.get_mask();
                }
            }
        }
        if entered == *mode {
            work.push(target);
        } else {
            self.pending.entry(entered.clone()).or_default().push(target);
        }
        entered
    }

    /// Queue the fall-through of every held call whose callee returns. A callee
    /// nothing decodes, one the image misreads (never held), and one that reaches
    /// a held call of itself are taken to.
    fn release(&mut self) -> bool {
        let (steps, held, cover) = (&self.steps, &self.held, self.cover);
        let (returns, budget) = (&mut self.returns, &mut self.budget);
        let mut verdicts: FxHashMap<u64, bool> = FxHashMap::default();
        let step_at = |at: u64| steps.get(&at).or_else(|| cover.steps.get(&at));
        let ready: Vec<u64> = held
            .iter()
            .filter(|&(_, &(callee, ..))| {
                *verdicts.entry(callee).or_insert_with(|| {
                    step_at(callee).is_none()
                        || returns.find(callee, budget, true, |at, next| {
                            let Some(step) = step_at(at) else { return cover.contains(at) };
                            next.extend(&step.successors);
                            step.leaves || held.get(&at).is_some_and(|&(inner, ..)| inner == callee)
                        })
                })
            })
            .map(|(&at, _)| at)
            .collect();
        for at in &ready {
            let Some((_, next, mode)) = self.held.remove(at) else { continue };
            if let Some(step) = self.steps.get_mut(at) {
                step.successors.push(next);
            }
            self.pending.entry(mode).or_default().push(next);
        }
        !ready.is_empty()
    }

    /// The instruction alignment in `mode`: a language with a compressed mode
    /// reports that mode's, and its standard mode (`0`) needs four.
    fn alignment(&self, mode: &Mode) -> u64 {
        let base = self.image.arch.translate().get_alignment().max(1) as u64;
        let standard = self.vars.iter().zip(mode).any(|(var, &value)| {
            value == 0 && matches!(*var, "TMode" | "ISA_MODE" | "vle")
        });
        if standard { base.max(4) } else { base }
    }

    fn finish(mut self, entry: u64) -> SeedFlow {
        let mut paints = Vec::new();
        for (mode, mut spans) in std::mem::take(&mut self.spans) {
            merge_spans(&mut spans);
            for (lo, hi) in spans {
                paints.extend(
                    self.vars.iter().zip(&mode).map(|(var, &value)| (var.to_string(), lo, hi, value)),
                );
            }
        }
        self.callees.sort_unstable();
        self.callees.dedup();
        self.callees.retain(|vma| *vma != entry && self.steps.contains_key(vma));
        SeedFlow { paints, callees: self.callees }
    }
}

/// A private copy of the context in which decoding cannot write `vars`.
fn private_context<'a>(
    image: &SeedImage<'a>,
    vars: &[&str],
) -> KunaResult<kuna_sleigh::kuna_contextscope::ContextScope<'a>> {
    let scope = image
        .arch
        .translate()
        .context_scope()
        .ok_or_else(|| KunaError::lowlevel("seeded entry: the translator has no private context"))?;
    for var in vars {
        scope.protect_variable(var.as_bytes())?;
    }
    Ok(scope)
}

/// Merge overlapping and adjacent half-open spans.
pub fn merge_spans(spans: &mut Vec<(u64, u64)>) {
    spans.sort_unstable();
    spans.dedup_by(|next, last| {
        let joined = next.0 <= last.1;
        if joined {
            last.1 = last.1.max(next.1);
        }
        joined
    });
}

/// The `(start, end, value)` runs context variable `var` holds over
/// `[start, end)`, or `None` when the language does not register it.
pub fn context_runs(
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    var: &[u8],
    start: u64,
    end: u64,
) -> Option<Vec<(u64, u64, u32)>> {
    let mut runs = Vec::new();
    let mut at = start;
    while at < end {
        let probe = Address::new(Rc::clone(code_space), at);
        let (value, last) = arch.with_context_db_mut(|db| {
            let value = db.get_variable_value(var, &probe).ok()?;
            let (_, _, last) = db.get_context_bounds(&probe);
            Some((value, last))
        })?;
        let run_end = last.saturating_add(1).max(at + 1).min(end);
        runs.push((at, run_end, value));
        at = run_end;
    }
    Some(runs)
}
