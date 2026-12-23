//! ARM modes belong to queued control-flow edges and successful instruction spans.
//! Decoder mode commits are evidence for successors, never global range writes.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::{address::Address, space::AddrSpace};
use kuna_decomp::architecture::Architecture;
use kuna_sleigh::translate::{ContextCommitRecord, Translate};

pub(super) struct WalkContext<'a> {
    translate: &'a dyn Translate,
    word: usize,
    shift: u32,
    bits: u32,
    saved_writes: u32,
    original: Vec<(u64, u64, u32)>,
    calls: BTreeMap<u64, u32>,
    /// The call targets a `blx` commit wrote a mode at.
    written: BTreeMap<u64, u32>,
    inventory: BTreeMap<u64, u32>,
    carrying: bool,
    known: KnownModes,
    /// Whether a call target's mode reaches unstated seeds above it: not when
    /// the input states the ISA, which then holds for code nothing else states.
    reach: bool,
}

/// The decode modes the loader states: over `[start, end)` spans (mapping
/// symbols, explicit-extent paints, retained recovery spans) and at function
/// symbols, with every address where the loader's painted mode changes, every
/// change point the database holds before the walk, and every section edge.
/// A direct branch cannot change mode, so in a carrying walk a stated span
/// beats the mode an edge carries into it.
#[derive(Default)]
pub(super) struct KnownModes {
    spans: BTreeMap<u64, (u64, u32)>,
    points: BTreeMap<u64, u32>,
    changes: BTreeSet<u64>,
    bounds: BTreeSet<u64>,
    edges: BTreeSet<u64>,
}

impl KnownModes {
    /// State `mode` over `[start, end)`, replacing what an earlier call stated there.
    pub fn paint(&mut self, start: u64, end: u64, mode: u32) {
        if start >= end {
            return;
        }
        self.changes.extend([start, end]);
        if let Some((&lo, &(hi, old))) = self.spans.range(..start).next_back() {
            if hi > start {
                self.spans.insert(lo, (start, old));
                if hi > end {
                    self.spans.insert(end, (hi, old));
                }
            }
        }
        let inside: Vec<u64> = self.spans.range(start..end).map(|(&lo, _)| lo).collect();
        for lo in inside {
            if let Some((hi, old)) = self.spans.remove(&lo) {
                if hi > end {
                    self.spans.insert(end, (hi, old));
                }
            }
        }
        self.spans.insert(start, (end, mode));
    }

    /// State `mode` for the function a symbol starts at `at`. The database
    /// paints only an odd symbol (see `change`), so this bounds no reach.
    pub fn point(&mut self, at: u64, mode: u32) {
        self.points.insert(at, mode);
    }

    /// Record that the painted mode changes at `at`: a point paint.
    pub fn change(&mut self, at: u64) {
        self.changes.insert(at);
    }

    /// Record a change point the database holds, such as the inventory's
    /// paint over the code it decoded: a `blx` write does not reach across
    /// it, but it states no mode and leaves a seed it reaches unpainted.
    pub fn bound(&mut self, at: u64) {
        self.bounds.insert(at);
    }

    /// Record a section edge: no mode reaches across it.
    pub fn edge(&mut self, at: u64) {
        self.edges.insert(at);
    }

    /// Whether a change, database change point or edge lies in `(from, to]`.
    fn crossed(&self, from: u64, to: u64) -> bool {
        (from < to
            && (self.changes.range(from + 1..=to).next().is_some()
                || self.bounds.range(from + 1..=to).next().is_some()))
            || self.crossed_edge(from, to)
    }

    /// Whether a section edge lies in `(from, to]`.
    fn crossed_edge(&self, from: u64, to: u64) -> bool {
        from < to && self.edges.range(from + 1..=to).next().is_some()
    }

    /// Whether a paint reaches `at` from its section's start.
    fn painted(&self, at: u64) -> bool {
        self.changes.range(..=at).next_back().is_some_and(|&change| !self.crossed_edge(change, at))
    }

    pub fn at(&self, at: u64) -> Option<u32> {
        self.spans
            .range(..=at)
            .next_back()
            .filter(|(_, &(end, _))| at < end)
            .map(|(_, &(_, mode))| mode)
    }
}

impl<'a> WalkContext<'a> {
    pub fn new(
        enabled: bool,
        translate: &'a dyn Translate,
        arch: &Architecture,
        space: &Rc<AddrSpace>,
        exec: &[(u64, u64)],
    ) -> Option<Self> {
        if !enabled {
            return None;
        }
        let var = arch
            .with_context_db_mut(|db| db.get_variable(b"TMode"))
            .ok()?;
        let word = var.get_word() as usize;
        let shift = var.get_shift() as u32;
        let bits = var.get_mask() << shift;
        let read_override = translate.set_context_read_override(word, 0, 0);
        translate.set_context_read_override(word, read_override.0, read_override.1);
        let original = arch.with_context_db_mut(|db| {
            let mut runs: Vec<(u64, u64, u32)> = Vec::new();
            for &(start, end) in exec {
                let mut at = start;
                while at < end {
                    let (words, _, last) =
                        db.get_context_bounds(&Address::new(Rc::clone(space), at));
                    let next = last.saturating_add(1).min(end);
                    let effective =
                        (words[word] & !read_override.0) | (read_override.1 & read_override.0);
                    let value = (effective & bits) >> shift;
                    if let Some(last) = runs.last_mut().filter(|run| run.1 == at && run.2 == value)
                    {
                        last.1 = next;
                    } else {
                        runs.push((at, next, value));
                    }
                    at = next;
                }
            }
            runs
        });
        let saved_writes = translate.set_context_write_mask(word, u32::MAX);
        translate.set_context_write_mask(word, saved_writes & !bits);
        Some(Self {
            translate,
            word,
            shift,
            bits,
            saved_writes,
            original,
            calls: BTreeMap::new(),
            written: BTreeMap::new(),
            inventory: BTreeMap::new(),
            carrying: false,
            known: KnownModes::default(),
            reach: false,
        })
    }

    /// Carry decode modes along flow edges in a non-frame-recovery ARM walk.
    ///
    /// Automatic SLEIGH `TMode` writes are masked while recorded commits remain
    /// readable through `last_context_commits()`, so a `blx` to a lower callee
    /// cannot overwrite the mode of the rest of the caller or of independent
    /// seeds above it. A mode in `known` beats the mode an edge carries there.
    pub fn carrying(
        translate: &'a dyn Translate,
        arch: &Architecture,
        known: KnownModes,
    ) -> Option<Self> {
        let var = arch
            .with_context_db_mut(|db| db.get_variable(b"TMode"))
            .ok()?;
        let word = var.get_word() as usize;
        let shift = var.get_shift() as u32;
        let bits = var.get_mask() << shift;
        let saved_writes = translate.set_context_write_mask(word, u32::MAX);
        translate.set_context_write_mask(word, saved_writes & !bits);
        Some(Self {
            translate,
            word,
            shift,
            bits,
            saved_writes,
            original: Vec::new(),
            calls: BTreeMap::new(),
            written: BTreeMap::new(),
            inventory: BTreeMap::new(),
            carrying: true,
            known,
            reach: !arch.input_arm_isa_override,
        })
    }

    pub fn seed_inventory_modes(&mut self, seeds: impl Iterator<Item = u64>, modes: &[(u64, u64, u32)]) {
        if modes.is_empty() { return; }
        for at in seeds {
            let Some(index) = modes.partition_point(|&(start, _, _)| start <= at).checked_sub(1) else { continue };
            let (_, end, mode) = modes[index];
            if at < end { self.inventory.insert(at, mode); }
        }
    }

    pub fn entry(&self, at: u64) -> Option<u32> {
        self.calls.get(&at).or_else(|| self.inventory.get(&at)).copied().or_else(|| {
            let index = self
                .original
                .partition_point(|&(start, _, _)| start <= at)
                .checked_sub(1)?;
            let (_, end, mode) = self.original[index];
            (at < end).then_some(mode)
        })
    }

    pub fn is_carrying(&self) -> bool {
        self.carrying
    }

    /// The mode stated for a function at `at`: a stated span, else the mode a
    /// call there recorded, else a function symbol's.
    pub fn stated(&self, at: u64) -> Option<u32> {
        self.known
            .at(at)
            .or_else(|| self.calls.get(&at).copied())
            .or_else(|| self.known.points.get(&at).copied())
    }

    /// The mode a `blx` wrote at the nearest call target below `at`, when no
    /// change point of the loader or the database lies between them and the
    /// input does not state the ISA: in the database that mode reaches up to
    /// the next change point, so code nothing states decodes in it.
    fn reached(&self, at: u64) -> Option<u32> {
        if !self.reach {
            return None;
        }
        let (&target, &mode) = self.written.range(..=at).next_back()?;
        (!self.known.crossed(target, at)).then_some(mode)
    }

    /// Whether a carrying walk waits to start a seed at `at` until nothing else
    /// is left: nothing states its mode and no paint reaches it, so a call into
    /// it or a `blx` below it can still give it one.
    pub fn defers(&self, at: u64) -> bool {
        self.carrying && self.reach && self.stated(at).is_none() && !self.known.painted(at)
    }

    /// The mode a carrying walk starts a function at `at` in: the stated mode
    /// there, else the mode a `blx` below reaches it with, else the
    /// database's.
    pub fn start(&self, arch: &Architecture, space: &Rc<AddrSpace>, at: u64) -> u32 {
        if let Some(mode) = self.stated(at).or_else(|| self.reached(at)) {
            return mode;
        }
        let (mask, value) = self.translate.set_context_read_override(self.word, 0, 0);
        self.translate.set_context_read_override(self.word, mask, value);
        let word = arch.with_context_db_mut(|db| {
            db.get_context(&Address::new(Rc::clone(space), at))
                .get(self.word)
                .copied()
                .unwrap_or(0)
        });
        (((word & !mask) | (value & mask)) & self.bits) >> self.shift
    }

    /// The mode a carrying walk takes from an edge carrying `mode` to `at`: the
    /// stated mode there, else a call's mode there, so code a call reached in
    /// the other mode is not read in the mode of code that runs into it.
    pub fn carried(&self, at: u64, mode: Option<u32>) -> Option<u32> {
        if self.carrying {
            self.known.at(at).or_else(|| self.calls.get(&at).copied()).or(mode)
        } else {
            self.calls.get(&at).copied().or(mode)
        }
    }

    /// Whether a carrying walk stops fall-through at an unconditional direct
    /// call whose targets are all marked no-return in `arch.symboltab`. The
    /// bytes after such a call are a literal pool or the next function, not
    /// the caller's code.
    pub fn halts(
        &self,
        arch: &Architecture,
        space: &Rc<AddrSpace>,
        flows: &[u64],
        call_count: usize,
    ) -> bool {
        self.carrying
            && call_count > 0
            && call_count == flows.len()
            && flows.iter().all(|&at| {
                arch.symboltab
                    .function_is_no_return_across_scopes(&Address::new(Rc::clone(space), at))
            })
    }

    /// Select `mode` for decoding the instruction at `at`, reusing this
    /// context's cached `TMode` bit range.
    pub fn select(
        &self,
        arch: &'a Architecture,
        space: &'a Rc<AddrSpace>,
        at: u64,
        mode: Option<u32>,
    ) -> Option<InstructionMode<'a>> {
        let mode = mode?;
        let value = (mode << self.shift) & self.bits;
        let saved_read = self.translate.set_context_read_override(self.word, 0, 0);
        self.translate.set_context_read_override(
            self.word,
            saved_read.0 | self.bits,
            (saved_read.1 & !self.bits) | value,
        );
        Some(InstructionMode {
            arch,
            translate: self.translate,
            space,
            at,
            word: self.word,
            bits: self.bits,
            value,
            saved_read,
        })
    }

    pub fn successor(
        &self,
        at: u64,
        mode: Option<u32>,
        commits: &[ContextCommitRecord],
    ) -> Option<u32> {
        if let Some(known) = self.known.at(at) {
            return Some(known);
        }
        self.commit(at, commits).or(mode)
    }

    /// The mode a decode's context commit writes at `at` (a `blx` target).
    fn commit(&self, at: u64, commits: &[ContextCommitRecord]) -> Option<u32> {
        commits
            .iter()
            .rev()
            .find(|c| {
                c.addr.get_offset() == at
                    && c.word as usize == self.word
                    && c.mask & self.bits == self.bits
            })
            .map(|c| (c.value & self.bits) >> self.shift)
    }

    /// Record the `mode` a call to `at` takes when a context commit wrote it
    /// there: the database would carry it up to the next change.
    pub fn wrote(&mut self, at: u64, mode: Option<u32>, commits: &[ContextCommitRecord]) {
        if let Some(mode) = mode.filter(|_| self.carrying && self.commit(at, commits).is_some()) {
            self.written.entry(at).or_insert(mode);
        }
    }

    /// The mode a context commit wrote at the call target `at` ([`Self::wrote`]).
    pub fn written_at(&self, at: u64) -> Option<u32> {
        self.written.get(&at).copied()
    }

    pub fn called(&mut self, at: u64, mode: Option<u32>) {
        if let Some(mode) = mode {
            self.calls.entry(at).or_insert(mode);
        }
    }

    pub fn reset(&mut self) {
        self.calls.clear();
        self.written.clear();
    }
}

impl Drop for WalkContext<'_> {
    fn drop(&mut self) {
        self.translate
            .set_context_write_mask(self.word, self.saved_writes);
    }
}

/// Select the effective read mode without changing database values or boundaries.
/// A failed decode publishes nothing; success publishes only its full byte span.
pub(super) struct InstructionMode<'a> {
    arch: &'a Architecture,
    translate: &'a dyn Translate,
    space: &'a Rc<AddrSpace>,
    at: u64,
    word: usize,
    bits: u32,
    value: u32,
    saved_read: (u32, u32),
}

impl<'a> InstructionMode<'a> {
    pub fn select(
        arch: &'a Architecture,
        translate: &'a dyn Translate,
        space: &'a Rc<AddrSpace>,
        at: u64,
        mode: Option<u32>,
    ) -> Option<Self> {
        let mode = mode?;
        let var = arch
            .with_context_db_mut(|db| db.get_variable(b"TMode"))
            .ok()?;
        let word = var.get_word() as usize;
        let bits = var.get_mask() << var.get_shift();
        let value = (mode << var.get_shift()) & bits;
        let saved_read = translate.set_context_read_override(word, 0, 0);
        translate.set_context_read_override(
            word,
            saved_read.0 | bits,
            (saved_read.1 & !bits) | value,
        );
        Some(Self {
            arch,
            translate,
            space,
            at,
            word,
            bits,
            value,
            saved_read,
        })
    }

    pub fn context_word(&self, index: usize, value: u32) -> u32 {
        if index == self.word {
            (value & !self.bits) | self.value
        } else {
            value
        }
    }

    pub fn accept(&self, len: u32) {
        let end = self.at.saturating_add(u64::from(len));
        self.arch.with_context_db_mut(|db| {
            let addr = Address::new(Rc::clone(self.space), self.at);
            let (words, _, last) = db.get_context_bounds(&addr);
            let current = words.get(self.word).copied().unwrap_or(0) & self.bits;
            if current != self.value || last.saturating_add(1) < end {
                let end_addr = Address::new(Rc::clone(self.space), end);
                db.get_region_for_set(
                    &addr,
                    &end_addr,
                    self.word as i32,
                    self.bits,
                    &mut |blob| {
                        blob[self.word] = (blob[self.word] & !self.bits) | self.value;
                    },
                );
            }
        });
    }
}

impl Drop for InstructionMode<'_> {
    fn drop(&mut self) {
        self.translate
            .set_context_read_override(self.word, self.saved_read.0, self.saved_read.1);
    }
}

#[cfg(test)]
mod tests {
    use super::KnownModes;

    #[test]
    fn a_later_span_replaces_the_part_it_covers() {
        let mut known = KnownModes::default();
        known.paint(0x100, 0x200, 1);
        known.paint(0x140, 0x180, 0);
        assert_eq!(known.at(0x13e), Some(1));
        assert_eq!(known.at(0x140), Some(0));
        assert_eq!(known.at(0x17e), Some(0));
        assert_eq!(known.at(0x180), Some(1));
        assert_eq!(known.at(0x200), None);
    }

    #[test]
    fn a_paint_reaches_up_to_the_next_section_edge() {
        let mut known = KnownModes::default();
        for edge in [0x100, 0x200, 0x300] {
            known.edge(edge);
        }
        known.change(0x120);
        known.point(0x160, 0);
        assert!(!known.painted(0x110));
        assert!(known.painted(0x120) && known.painted(0x1fe));
        assert!(!known.painted(0x210));
        assert!(known.crossed(0x110, 0x120));
        assert!(!known.crossed(0x120, 0x1fe), "a function symbol is no paint");
        assert!(known.crossed(0x1fe, 0x200));
        assert!(!known.crossed(0x120, 0x120));
    }
}
