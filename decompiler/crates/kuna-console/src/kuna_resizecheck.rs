//! (kuna `--assert`) Which edits of a function's locals hold once it is decompiled again.
//!
//! A local is renamed or retyped in a finished function, and only the next decompile tells what
//! came of it. An edit that decompile does not show is undone, and so is a resize of a stack
//! local that changed something else in the frame (`kuna_decomp`'s
//! `p6_variables/kuna_framelayout.rs`): the function is decompiled from the start with the
//! others alone, so a refused edit leaves the C as it is without it. [`settle`] decides which,
//! for `--assert` directives (`project.rs`) and console commands (`kuna_localedits.rs`) alike.

use std::collections::{BTreeSet, VecDeque};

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
        Run { unshown: crate::assertions::unshown(arch, fd, expected, is_type), before, after: Layout::of(fd), resized, others }
    }
}

/// Decompile with `run`, which leaves out the edits it is given, until every edit left holds, and
/// return the others with the reasons. The last run is the one without exactly those; `run`
/// returns `None` where it applied nothing or failed.
pub(crate) fn settle(run: impl FnMut(&BTreeSet<usize>) -> Option<Run>) -> Vec<(usize, String)> {
    let mut batch = Batch { run, refused: Vec::new(), last: BTreeSet::new() };
    // An edit that a refused one stood in the way of applies once that one is undone, so the
    // frame is checked again after each refusal.
    while let Some(whole) = batch.without(&[]) {
        let bytes: Vec<_> = whole.resized.iter().map(|resized| resized.bytes).collect();
        let Some(reason) = whole.before.change(&whole.after, &bytes).filter(|_| !bytes.is_empty()) else {
            break;
        };
        let refused = batch.refused.len();
        match &whole.resized[..] {
            [only] if !whole.others => batch.refuse(only, &reason),
            // Another edit may have made the change, or one resize of several: add them one at a time.
            _ => {
                let mut waiting = VecDeque::from(whole.resized.clone());
                let mut layout = batch.without(&edits(&waiting)).map_or(whole.before, |run| run.after);
                while let Some(next) = waiting.pop_front() {
                    let Some(run) = batch.without(&edits(&waiting)) else { continue };
                    match layout.change(&run.after, &[next.bytes]) {
                        Some(reason) => batch.refuse(&next, &reason),
                        None => layout = run.after,
                    }
                }
            }
        }
        if batch.refused.len() == refused {
            batch.finish();
            break;
        }
    }
    batch.refused
}

fn edits(resized: &VecDeque<Resized>) -> Vec<usize> {
    resized.iter().flat_map(|resized| resized.edits.iter().copied()).collect()
}

struct Batch<R> {
    run: R,
    refused: Vec<(usize, String)>,
    /// What the last run left out.
    last: BTreeSet<usize>,
}

impl<R: FnMut(&BTreeSet<usize>) -> Option<Run>> Batch<R> {
    /// The run without the `waiting` edits that shows all it applied.
    fn without(&mut self, waiting: &[usize]) -> Option<Run> {
        loop {
            self.last = self.refused.iter().map(|(i, _)| *i).chain(waiting.iter().copied()).collect();
            let run = (self.run)(&self.last)?;
            let unshown: Vec<_> = run.unshown.iter().filter(|(i, _)| !self.last.contains(i)).cloned().collect();
            if unshown.is_empty() {
                return Some(run);
            }
            self.refused.extend(unshown);
        }
    }

    fn refuse(&mut self, resized: &Resized, reason: &str) {
        let reason = format!("With this width, {reason}");
        self.refused.extend(resized.edits.iter().map(|&i| (i, reason.clone())));
    }

    /// Run without the refused edits alone, unless the last run was that one.
    fn finish(&mut self) {
        if self.last != self.refused.iter().map(|(i, _)| *i).collect() {
            self.without(&[]);
        }
    }
}
