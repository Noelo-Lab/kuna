//! (kuna) A stack layout that keeps coming back is kept.
//!
//! Each pass of the main loop derives the layout from the code, and the rules that write
//! frame addresses follow the layout (`&v1 + 4`, or an array of its own at that address).
//! If one form of an address leads to a layout that undoes that form, the pass reports a
//! change every time and the loop never ends. A layout the function already had, after
//! another one in between, is a step in such a circle. After [`MAX_RETURNS`] of them the
//! layout stays as it is, and the addresses settle on it.

use std::hash::{Hash, Hasher};

use crate::funcdata::Funcdata;

/// Layouts do return once or twice while the analysis still learns about the code.
const MAX_RETURNS: u32 = 16;

/// The layouts one analysis of a function had.
#[derive(Clone, Default)]
pub struct LayoutLog {
    seen: Vec<u64>,
    last: u64,
    returns: u32,
}

impl LayoutLog {
    /// Is the function going around in a circle?
    pub fn settled(&self) -> bool {
        self.returns >= MAX_RETURNS
    }

    /// Record the layout a pass made.
    pub fn note(&mut self, fd: &Funcdata) {
        let Some(lm) = fd.get_scope_local() else { return };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for (_, ct, addr, _) in lm.database().scope_space_local_var_specs(lm.scope_id(), lm.get_space_id().get_index() as usize) {
            (addr.get_offset(), ct.get_size(), ct.get_metatype() as i32).hash(&mut hasher);
        }
        self.record(hasher.finish());
    }

    fn record(&mut self, layout: u64) {
        if layout == self.last {
            return;
        }
        self.last = layout;
        if self.seen.contains(&layout) {
            self.returns += 1;
        } else {
            self.seen.push(layout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LayoutLog, MAX_RETURNS};

    #[test]
    fn a_circle_settles_and_progress_does_not() {
        let mut log = LayoutLog::default();
        for layout in 1..1000 {
            log.record(layout);
            log.record(layout);
        }
        assert!(!log.settled());
        let mut log = LayoutLog::default();
        for turn in 0..=u64::from(MAX_RETURNS) {
            assert!(!log.settled(), "turn {turn}");
            for layout in [1, 2, 3] {
                log.record(layout);
            }
            if log.settled() {
                return;
            }
        }
        panic!("a circle of three layouts never settled");
    }
}
