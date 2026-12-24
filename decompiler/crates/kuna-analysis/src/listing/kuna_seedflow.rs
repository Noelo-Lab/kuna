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
//! takes that function over, up to the next function start. Nor does it enter,
//! in another mode, the function of another seed.
//!
//! Both decode in a private [`kuna_sleigh::kuna_contextscope::ContextScope`]
//! that is dropped, with the seeded variables protected from decode-time writes,
//! since a commit fills the database up to the next change point.
//!
//! The instruction after an unconditional direct call is held back until the
//! callee is shown to return. A stripped image names no no-return function, and
//! the bytes after a call to one are often another function in another mode.

use std::collections::{BTreeMap, BTreeSet};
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
use super::xrefs::{self, XrefKind};
use crate::kuna_imageview::ImageView;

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
    /// The functions with a jump table nothing read, up to the next start: their
    /// cases can be anywhere in there.
    open: Vec<(u64, u64)>,
}

/// The switches of an image, for one whose discovery kept no walk that knows
/// them.
#[derive(Default)]
pub struct Switches {
    /// The case bodies, by dispatching instruction.
    cases: BTreeMap<u64, Vec<u64>>,
    /// The computed jumps through a table that was not read, or not to its end.
    unread: Vec<u64>,
}

impl Switches {
    /// The switches the functions at `entries` reach, as the reference walk
    /// reads them.
    pub fn read(view: &dyn ImageView, arch: &Architecture, entries: &[u64]) -> Switches {
        // The walk may publish the modes of the frames it recovers.
        let _scope = arch.translate().context_scope();
        let index = xrefs::build_in(view, arch, arch.translate(), entries);
        let mut switches =
            Switches { cases: BTreeMap::new(), unread: index.unread_tables_in(view, arch, None) };
        for table in index.switch_tables() {
            let jumps = index.refs_from_instruction(table.dispatch).into_iter();
            let cases = jumps.filter(|r| r.kind == XrefKind::Jump).map(|r| r.to).collect();
            switches.cases.insert(table.dispatch, cases);
            if table.truncated {
                switches.unread.push(table.dispatch);
            }
        }
        switches
    }
}

/// One value of a context variable over `[addr, end)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ContextPaint {
    pub var: String,
    pub addr: u64,
    pub end: u64,
    pub value: u32,
}

/// What a seed's walk adds to the image.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SeedFlow {
    /// The context of the instructions decoded, by variable and address, each
    /// variable's spans disjoint.
    pub paints: Vec<ContextPaint>,
    /// The targets of the calls it decoded, ascending, without the seed itself.
    pub callees: Vec<u64>,
    /// The seeded function itself, in the order of `paints`: what the walk
    /// reaches without a call, up to the next function start. Kept for a seed
    /// that adds nothing too, since the caller stated its context all the same.
    pub body: Vec<ContextPaint>,
    /// Where the seeded function ends at the latest: the next function start or
    /// the limit the walk was given.
    pub end: u64,
}

/// Whether one of `paints` gives a byte another value than one of `bodies`,
/// which are ordered as [`SeedFlow::paints`].
pub fn paints_disagree(paints: &[ContextPaint], bodies: &[&ContextPaint]) -> bool {
    paints.iter().any(|paint| {
        let first = bodies.partition_point(|body| (&body.var, body.end) <= (&paint.var, paint.addr));
        bodies[first..]
            .iter()
            .take_while(|body| body.var == paint.var && body.addr < paint.end)
            .any(|body| body.value != paint.value)
    })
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
    /// with `vars` protected. The cases of a switch come from `switches`, or from
    /// `walked`, the merged instruction spans the commit's own discovery decoded:
    /// it knows the jump tables, but also starts no function is listed at, so its
    /// code counts only in a function with a computed jump.
    pub fn build(
        image: &SeedImage<'_>,
        entries: &[u64],
        vars: &[&str],
        walked: &[(u64, u64)],
        switches: &Switches,
    ) -> KunaResult<CodeCover> {
        let _scope = private_context(image, vars)?;
        let mask = image.isa_mask();
        let mut cover = CodeCover::default();
        cover.starts = entries.iter().map(|vma| vma & mask).collect();
        cover.starts.sort_unstable();
        cover.starts.dedup();
        let mut switching = BTreeSet::new();
        let mut pending: Vec<u64> = cover.starts.iter().rev().copied().collect();
        while let Some(vma) = pending.pop() {
            if cover.steps.contains_key(&vma) {
                continue;
            }
            let Some((end, classified)) = image.decode(vma) else { continue };
            let flow = classified.flow;
            let mut step = Step { leaves: return_evidence(flow, true), ..Step::default() };
            step.successors.extend(classified.branches().iter().map(|target| target & mask));
            step.successors.extend(image.fall_through(&classified, mask));
            if let Some(cases) = switches.cases.get(&vma) {
                step.successors.extend(cases.iter().map(|case| case & mask));
            }
            pending.extend_from_slice(&step.successors);
            cover.steps.insert(vma, step);
            cover.spans.push((vma, end));
            let (start, next) = cover.function(vma);
            if flow.is_computed && flow.is_jump && !flow.is_call && switching.insert(start) {
                let first = walked.partition_point(|&(_, hi)| hi <= start);
                for &(lo, hi) in walked[first..].iter().take_while(|&&(lo, _)| lo < next) {
                    cover.spans.push((lo.max(start), hi.min(next)));
                    pending.push(lo.max(start));
                }
            }
        }
        merge_spans(&mut cover.spans);
        for &dispatch in switches.unread.iter().filter(|at| cover.steps.contains_key(at)) {
            cover.open.push(cover.function(dispatch));
        }
        merge_spans(&mut cover.open);
        Ok(cover)
    }

    /// Whether a function of the image decodes the byte at `vma`.
    pub fn contains(&self, vma: u64) -> bool {
        in_spans(&self.spans, vma)
    }

    /// The function start at or below `vma`, or `vma` itself, and the next one.
    fn function(&self, vma: u64) -> (u64, u64) {
        let after = self.starts.partition_point(|&start| start <= vma);
        (self.starts[..after].last().copied().unwrap_or(vma), self.next_start(vma))
    }

    /// The first function start above `vma`.
    fn next_start(&self, vma: u64) -> u64 {
        self.starts.get(self.starts.partition_point(|&at| at <= vma)).copied().unwrap_or(u64::MAX)
    }
}

/// Walk from `entry` in `context` over the code of `image` that `cover` does not
/// hold, and that `taken`, the functions of other seeds ordered as
/// [`SeedFlow::paints`], does not state in another context. The function at
/// `entry` ends at `limit`, the next seeded entry, if at no function start
/// before. An entry `cover` holds in the same context adds nothing.
pub fn seed_flow(
    image: &SeedImage<'_>,
    cover: &CodeCover,
    entry: u64,
    limit: u64,
    context: &BTreeMap<String, u32>,
    taken: &[&ContextPaint],
) -> KunaResult<SeedFlow> {
    let covered = cover.contains(entry);
    let at = image.at(entry);
    let known = covered && image.arch.with_context_db(|db| {
        context.iter().all(|(var, value)| {
            db.get_variable_value(var.as_bytes(), &at).is_ok_and(|now| now == *value)
        })
    });
    let next = cover.next_start(entry).min(limit);
    let own = if covered || in_spans(&cover.open, entry) { entry..next } else { 0..0 };
    let vars: Vec<&str> = context.keys().map(String::as_str).collect();
    let hull = image.ranges.first().map_or(0, |r| r.0)..image.ranges.last().map_or(0, |r| r.1);
    let modes = vars
        .iter()
        .map(|var| {
            context_runs(image.arch, image.code_space, var.as_bytes(), hull.start, hull.end)
                .unwrap_or_default()
        })
        .collect();
    let taken = vars
        .iter()
        .map(|var| {
            let of_var = taken.iter().filter(|paint| paint.var == *var);
            of_var.map(|paint| (paint.addr, paint.end, paint.value)).collect()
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
        taken,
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
    let flow = walk.finish(entry, next);
    Ok(if known { SeedFlow { body: flow.body, end: next, ..SeedFlow::default() } } else { flow })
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
    /// What other seeds state for their own functions, by variable.
    taken: Vec<Vec<(u64, u64, u32)>>,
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
        self.own.contains(&vma) || !(self.cover.contains(vma) || in_spans(&self.cover.open, vma))
    }

    /// Whether another seed's function holds `vma` in another mode than `mode`.
    fn taken(&self, vma: u64, mode: &Mode) -> bool {
        self.taken.iter().zip(mode).any(|(runs, value)| {
            let after = runs.partition_point(|&(lo, ..)| lo <= vma);
            after > 0 && vma < runs[after - 1].1 && runs[after - 1].2 != *value
        })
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
            if !vma.is_multiple_of(alignment)
                || self.steps.contains_key(&vma)
                || !self.free(vma)
                || self.taken(vma, mode)
            {
                continue;
            }
            let Some((end, classified)) = self.image.decode(vma) else { continue };
            if !self.free(end - 1) || self.taken(end - 1, mode) {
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

    /// The walk's result, for the function from `entry` up to `next`.
    fn finish(mut self, entry: u64, next: u64) -> SeedFlow {
        let mut inside = BTreeSet::new();
        let mut pending = vec![entry];
        while let Some(vma) = pending.pop() {
            if let Some(step) = self.steps.get(&vma) {
                if inside.insert(vma) {
                    pending.extend_from_slice(&step.successors);
                }
            }
        }
        let (mut paints, mut body) = (Vec::new(), Vec::new());
        // Where two modes decoded one byte, the higher one holds it.
        let mut over: Vec<(u64, u64)> = Vec::new();
        for (mode, mut spans) in std::mem::take(&mut self.spans).into_iter().rev() {
            let mut own: Vec<_> = spans
                .iter()
                .copied()
                .filter(|(at, _)| (entry..next).contains(at) && inside.contains(at))
                .collect();
            for (spans, out) in [(&mut own, &mut body), (&mut spans, &mut paints)] {
                merge_spans(spans);
                for (lo, hi) in subtract_spans(spans, &over) {
                    out.extend(self.vars.iter().zip(&mode).map(|(var, &value)| ContextPaint {
                        var: var.to_string(),
                        addr: lo,
                        end: hi,
                        value,
                    }));
                }
            }
            over.extend(spans);
            merge_spans(&mut over);
        }
        paints.sort_unstable();
        body.sort_unstable();
        self.callees.sort_unstable();
        self.callees.dedup();
        self.callees.retain(|vma| *vma != entry && self.steps.contains_key(vma));
        SeedFlow { paints, callees: self.callees, body, end: next }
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

/// Whether merged `spans` hold `vma`.
fn in_spans(spans: &[(u64, u64)], vma: u64) -> bool {
    let after = spans.partition_point(|&(lo, _)| lo <= vma);
    after > 0 && vma < spans[after - 1].1
}

/// Merged `spans` without the bytes of merged `over`.
fn subtract_spans(spans: &[(u64, u64)], over: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut out = Vec::with_capacity(spans.len());
    for &(mut lo, hi) in spans {
        let first = over.partition_point(|&(_, end)| end <= lo);
        for &(start, end) in over[first..].iter().take_while(|&&(start, _)| start < hi) {
            if lo < start {
                out.push((lo, start));
            }
            lo = end;
        }
        if lo < hi {
            out.push((lo, hi));
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(var: &str, addr: u64, end: u64, value: u32) -> ContextPaint {
        ContextPaint { var: var.to_string(), addr, end, value }
    }

    #[test]
    fn paints_disagree_only_where_one_variable_has_two_values() {
        let bodies = [paint("TMode", 0, 8, 1), paint("TMode", 0x10, 0x40, 0), paint("vle", 0, 4, 1)];
        let bodies: Vec<_> = bodies.iter().collect();
        for same in [
            paint("TMode", 0, 8, 1),
            paint("TMode", 8, 0x10, 0),
            paint("vle", 4, 8, 0),
            paint("LRset", 0, 8, 0),
        ] {
            assert!(!paints_disagree(std::slice::from_ref(&same), &bodies), "{same:?}");
        }
        for other in [paint("TMode", 6, 8, 0), paint("TMode", 0, 0x40, 1), paint("vle", 2, 8, 0)] {
            assert!(paints_disagree(std::slice::from_ref(&other), &bodies), "{other:?}");
        }
    }

    #[test]
    fn subtracting_spans_keeps_the_rest() {
        let over = [(2, 4), (6, 8), (0x10, 0x20)];
        let spans = [(0, 0xa), (0x10, 0x18), (0x1e, 0x30)];
        assert_eq!(subtract_spans(&spans, &over), [(0, 2), (4, 6), (8, 0xa), (0x20, 0x30)]);
        assert_eq!(subtract_spans(&[(3, 5)], &[]), [(3, 5)]);
    }
}
