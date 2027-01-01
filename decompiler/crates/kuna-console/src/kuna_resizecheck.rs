//! (kuna `--assert`) Which edits of a function's locals hold once it is decompiled again.
//!
//! A local is renamed or retyped in a finished function, and only the next decompile tells what
//! came of it. An edit that decompile does not show is undone, and so is a resize of a stack
//! local that changed something else in the frame (`kuna_decomp`'s
//! `p6_variables/kuna_framelayout.rs`): the function is decompiled from the start with the
//! others alone, so a refused edit leaves the C as it is without it. [`settle`] decides which,
//! for `--assert` directives (`project.rs`) and console commands (`kuna_localedits.rs`) alike.

use std::collections::BTreeSet;

use kuna_decomp::funcdata::Funcdata;
use kuna_decomp::kuna_framelayout::Layout;

use crate::assertions::Expected;

/// A decompile with a batch of edits. Each edit is its index in the batch.
pub(crate) struct Run {
    /// The edits it does not show, with the reasons.
    pub unshown: Vec<(usize, String)>,
    /// The frame before the edits and after them.
    pub before: Layout,
    pub after: Layout,
    /// The `type` edits that gave a stack local another width.
    pub resized: Vec<Resized>,
    /// Another edit that can change the frame was applied.
    pub others: bool,
    /// How many operations the function has.
    pub size: usize,
}

/// The edits that resized one local, and the bytes it had or has.
#[derive(Clone)]
pub(crate) struct Resized {
    edits: Vec<usize>,
    bytes: (i64, i64),
}

impl Run {
    /// The run that gave `fd`, where `expected` is what the batch must show, `is_type` tells its
    /// `type` edits and `lays_out` any other that can change the frame.
    pub fn of(
        arch: &kuna_decomp::architecture::Architecture,
        before: Layout,
        fd: &Funcdata,
        expected: &[Expected],
        is_type: impl Fn(usize) -> bool,
        lays_out: bool,
    ) -> Run {
        let types = |local: &Expected| local.directives.iter().copied().filter(|&i| is_type(i)).collect::<Vec<_>>();
        let resized: Vec<Resized> = expected
            .iter()
            .filter_map(|local| Some(Resized { edits: types(local), bytes: local.resized? }))
            .collect();
        let others = lays_out || expected.iter().any(|local| local.resized.is_none() && !types(local).is_empty());
        Run { unshown: crate::assertions::unshown(arch, fd, expected, is_type), before, after: Layout::of(arch, fd), resized, others, size: fd.obank().num_alive() }
    }
}

/// Decompile with `run`, which leaves out the edits it is given, until every edit left holds, and
/// return the others with the reasons. The last run is the one without exactly those; `run`
/// returns `None` where it applied nothing or failed.
pub(crate) fn settle(run: impl FnMut(&BTreeSet<usize>) -> Option<Run>) -> Vec<(usize, String)> {
    let mut batch = Batch { run, refused: Vec::new(), last: BTreeSet::new(), runs: 0, most: 0 };
    let mut held: Option<Search> = None;
    // An edit that a refused one stood in the way of applies once that one is undone, so the
    // frame is checked again after each refusal.
    while let Some(whole) = batch.without(&[]) {
        if whole.resized.is_empty() || whole.before.change(&whole.after, &bytes(&whole.resized)).is_none() {
            break;
        }
        batch.most = (MOST_OPERATIONS / whole.size.max(1)).clamp(*RUNS.start(), *RUNS.end());
        let refused = batch.refused.len();
        // What held in the round before does so still, unless nothing new is there to blame.
        let known = |resized: &Resized| held.as_ref().is_some_and(|held| held.holds.contains(&resized.edits));
        let (old, new): (Vec<_>, Vec<_>) = whole.resized.iter().cloned().partition(known);
        let (mut search, set) = match held.take() {
            Some(held) if !new.is_empty() => (Search { left: new.clone(), aside: Vec::new(), ..held }, new),
            _ => {
                let set = [old, new].concat();
                let mut search = Search { layout: whole.before.clone(), left: set.clone(), holds: BTreeSet::new(), aside: Vec::new() };
                // Another edit may have made the change.
                if whole.others {
                    if let Some(run) = batch.with(&mut search, &[]) {
                        search.layout = run.after;
                    }
                }
                (search, set)
            }
        };
        batch.sift(&mut search, set, &whole.after);
        if batch.refused.len() == refused {
            batch.finish();
            break;
        }
        held = Some(search);
    }
    batch.refused
}

/// The most operations [`settle`] decompiles to find the resizes at fault, and the bounds on how
/// often it tries a part of the batch for it.
const MOST_OPERATIONS: usize = 200_000;
const RUNS: std::ops::RangeInclusive<usize> = 16..=64;

fn edits(resized: &[Resized]) -> Vec<usize> {
    resized.iter().flat_map(|resized| resized.edits.iter().copied()).collect()
}

fn bytes(resized: &[Resized]) -> Vec<(i64, i64)> {
    resized.iter().map(|resized| resized.bytes).collect()
}

/// The resizes of the edits in `holds` gave `layout`; those `left` are not decided. The edits
/// `aside` apply only without one of those, and wait for the next check of the whole batch.
struct Search {
    layout: Layout,
    left: Vec<Resized>,
    holds: BTreeSet<Vec<usize>>,
    aside: Vec<usize>,
}

impl Search {
    fn decided(&mut self, set: &[Resized]) {
        self.left.retain(|resized| !set.iter().any(|other| other.edits == resized.edits));
    }
}

struct Batch<R> {
    run: R,
    refused: Vec<(usize, String)>,
    /// What the last run left out.
    last: BTreeSet<usize>,
    /// How many runs there were, and may be while the resizes at fault are not found.
    runs: usize,
    most: usize,
}

impl<R: FnMut(&BTreeSet<usize>) -> Option<Run>> Batch<R> {
    /// The run without the `waiting` edits that shows all it applied.
    fn without(&mut self, waiting: &[usize]) -> Option<Run> {
        loop {
            self.last = self.refused.iter().map(|(i, _)| *i).chain(waiting.iter().copied()).collect();
            self.runs += 1;
            let run = (self.run)(&self.last)?;
            let unshown: Vec<_> = run.unshown.iter().filter(|(i, _)| !self.last.contains(i)).cloned().collect();
            if unshown.is_empty() {
                return Some(run);
            }
            self.refused.extend(unshown);
        }
    }

    /// The run with the resizes that hold and `set` alone.
    fn with(&mut self, search: &mut Search, set: &[Resized]) -> Option<Run> {
        loop {
            let waits = |resized: &&Resized| !set.iter().any(|other| other.edits == resized.edits);
            let waiting: Vec<Resized> = search.left.iter().filter(waits).cloned().collect();
            let run = self.without(&[edits(&waiting), search.aside.clone()].concat())?;
            let late: Vec<Resized> =
                run.resized.iter().filter(waits).filter(|resized| !search.holds.contains(&resized.edits)).cloned().collect();
            if late.is_empty() {
                return Some(run);
            }
            search.aside.extend(edits(&late));
        }
    }

    /// Find the resizes of `set` that change something else, where the ones that hold and `set`
    /// gave the frame `after`, by halves.
    fn sift(&mut self, search: &mut Search, mut set: Vec<Resized>, after: &Layout) {
        set.retain(|resized| !resized.edits.iter().all(|i| self.refused.iter().any(|(refused, _)| refused == i)));
        let Some(reason) = search.layout.change(after, &bytes(&set)).filter(|_| !set.is_empty()) else {
            search.decided(&set);
            search.holds.extend(set.into_iter().map(|resized| resized.edits));
            search.layout = after.clone();
            return;
        };
        if set.len() == 1 {
            search.decided(&set);
            return self.refuse(&set, &format!("With this width, {reason}"));
        }
        let later = set.split_off(set.len() / 2);
        let refused = self.refused.len();
        self.attempt(search, set, &reason);
        if self.refused.len() == refused {
            self.sift(search, later, after);
        } else {
            self.attempt(search, later, &reason);
        }
    }

    /// [`sift`](Self::sift) `set` by a run with it, or refuse it for the `reason` it was part
    /// of once there were too many.
    fn attempt(&mut self, search: &mut Search, set: Vec<Resized>, reason: &str) {
        if self.runs >= self.most {
            search.decided(&set);
            return self.refuse(&set, &format!(
                "With the widths of this batch, {reason}, and {} tries did not tell which \
                 directives do it; state this one alone or with fewer others", self.runs
            ));
        }
        match self.with(search, &set) {
            Some(run) => self.sift(search, set, &run.after),
            None => search.decided(&set),
        }
    }

    fn refuse(&mut self, set: &[Resized], reason: &str) {
        self.refused.extend(edits(set).into_iter().map(|i| (i, reason.to_string())));
    }

    /// Run without the refused edits alone, unless the last run was that one.
    fn finish(&mut self) {
        if self.last != self.refused.iter().map(|(i, _)| *i).collect() {
            self.without(&[]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARRAY: (i64, i64) = (-1000, -900);

    /// Settle `edits` resizes of a function of `size` operations. Those in `bad` change the array;
    /// the one in `late` applies only without the edit it is paired with.
    fn settled(edits: usize, size: usize, bad: &[usize], late: Option<(usize, usize)>) -> (Vec<(usize, String)>, usize, BTreeSet<usize>) {
        let (mut runs, mut last) = (0, BTreeSet::new());
        let refused = settle(|left_out| {
            runs += 1;
            last = left_out.clone();
            let applied: Vec<usize> = (0..edits)
                .filter(|i| !left_out.contains(i))
                .filter(|i| late.is_none_or(|(edit, other)| edit != *i || left_out.contains(&other)))
                .collect();
            let layout = |array: (i64, i64)| Layout::from_iter([(array, "array".to_string())]);
            let at = |i: usize| -8 * (i as i64 + 1); // cast: a small index
            Some(Run {
                unshown: Vec::new(),
                before: layout(ARRAY),
                after: layout(if applied.iter().any(|i| bad.contains(i)) { (-1000, -992) } else { ARRAY }),
                resized: applied.iter().map(|&i| Resized { edits: vec![i], bytes: (at(i), at(i) + 8) }).collect(),
                others: false,
                size,
            })
        });
        (refused, runs, last)
    }

    fn indices(refused: &[(usize, String)]) -> BTreeSet<usize> {
        refused.iter().map(|(i, _)| *i).collect()
    }

    #[test]
    fn the_resizes_at_fault_are_found_by_halves() {
        assert_eq!(settled(40, 500, &[], None).1, 1);
        let (refused, runs, last) = settled(40, 500, &[3, 17], None);
        assert_eq!(indices(&refused), BTreeSet::from([3, 17]));
        assert_eq!(indices(&refused), last);
        assert!(refused.iter().all(|(_, why)| why.starts_with("With this width, `array` at stack - 0x3e8")), "{refused:?}");
        assert!(runs <= 18, "{runs}");
    }

    #[test]
    fn a_large_function_is_decompiled_a_bounded_number_of_times() {
        let (refused, runs, last) = settled(40, 1_000_000, &[3, 17, 30], None);
        assert!(runs <= RUNS.start() + 1, "{runs}");
        assert_eq!(indices(&refused), last);
        assert!(indices(&refused).is_superset(&BTreeSet::from([3, 17, 30])) && refused.len() < 40, "{refused:?}");
        assert!(refused.iter().any(|(_, why)| why.contains("16 tries did not tell which directives do it")), "{refused:?}");
    }

    #[test]
    fn a_resize_that_applies_after_a_refusal_is_the_only_one_checked_again() {
        let (refused, runs, last) = settled(40, 500, &[5, 9], Some((9, 5)));
        assert_eq!(indices(&refused), BTreeSet::from([5, 9]));
        assert_eq!(indices(&refused), last);
        assert!(runs <= 14, "{runs}");
    }
}
