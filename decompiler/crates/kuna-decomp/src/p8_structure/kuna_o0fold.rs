//! (kuna `condfold auto`) In a function the unoptimized detector flags, a chain
//! of tests into an ordinary block folds into one condition only where that
//! removes a goto the source does not have:
//!
//! ```c
//! if (get_in(m) == 0 || get_in(m) == get_out(m)) put(..); else put2(..);
//! ```
//!
//! gcc -O0 leaves each test of such a chain a call, a copy and a branch, so
//! `BlockBasic::isComplex` refuses the later tests and the chain prints as two
//! nested `if`s, the inner one jumping past the outer one's shared arm.
//! `ActionBlockStructure` structures the function as before; when that prints a
//! goto [`gotos`] calls unwritten, it structures it once more with the fold
//! granted ([`crate::p8_structure::kuna_fatalchain::may_grant`] says whether the
//! fold can change anything) and keeps that only if it prints fewer unwritten
//! gotos and as many written ones.  Otherwise the first structuring is put back
//! as it was ([`Structured`]), without being built a third time.  Where the
//! first tree already settles the outcome (it prints a written goto) the second
//! structuring is skipped.

use std::collections::BTreeSet;

use kuna_base::address::Address;
use kuna_base::types::int4;

use crate::context::BlockId;
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_o0jumps as o0j;

/// The gotos the structure prints to a label the record of the author's `goto`
/// statements marks ([`crate::p8_structure::kuna_o0gotos::keeps`]), and the
/// others, except those to a return tail `gotoreduce` copies into the jump.
pub(crate) fn gotos(data: &Funcdata) -> (usize, usize) {
    let mode = data.get_arch().goto_reduce;
    let leaf = |t: BlockId| data.sblocks_ref().block(t).get_copy();
    let written = |t: BlockId| leaf(t).is_some_and(|b| crate::p8_structure::kuna_o0gotos::keeps(data, b));
    let duplicated = |t: BlockId| {
        leaf(t).is_some_and(|b| {
            (mode.return_tails() && crate::p8_structure::kuna_gotoreduce::return_tail_chain(data, b).is_some())
                || (mode.call_tails() && crate::p8_structure::kuna_taildup::return_call_tail_chain(data, b).is_some())
        })
    };
    (o0j::gotos_to(data, &written), o0j::gotos_to(data, &|t| !written(t) && !duplicated(t)))
}

/// What a structuring starts from besides the graph: the branch orientation,
/// the fold bookkeeping it adds to and the `loopcontinue` gate.
pub(crate) struct Start {
    orientation: Vec<(BlockId, BlockId)>,
    relaxed: BTreeSet<Address>,
    any: bool,
    given_up: bool,
    gate: (bool, u32),
}

impl Start {
    pub(crate) fn save(data: &Funcdata) -> Start {
        Start {
            orientation: o0j::orientation(data),
            relaxed: data.fatalchain_relaxed().clone(),
            any: data.chainfold_any(),
            given_up: data.chainfold_given_up(),
            gate: o0j::gate_state(),
        }
    }

    /// Clear the structure and put the start back, with the fold `granted`.
    pub(crate) fn restore(&self, data: &mut Funcdata, granted: bool) {
        data.sblocks_clear();
        o0j::restore_orientation(data, &self.orientation);
        o0j::restore_gate(self.gate);
        data.set_fatalchain_relaxed(self.relaxed.clone());
        data.set_chainfold_any(self.any);
        data.restore_chainfold_given_up(self.given_up);
        data.set_chainfold_granted(granted);
    }

    /// The flag that asks the drive for a decompile without folds, as it stood
    /// at this start.
    pub(crate) fn any(&self) -> bool {
        self.any
    }

    /// Whether no block starting at one of `drops` was relaxed before, so a
    /// fold of any of them counts as new.
    pub(crate) fn fresh(&self, drops: &[Address]) -> bool {
        drops.iter().all(|a| !self.relaxed.contains(a))
    }
}

/// A finished structuring taken out of the function so another can be tried:
/// the tree, the basic blocks' links to it, and what it left behind.
pub(crate) struct Structured {
    sblocks: crate::block::BlockGraph,
    copies: Vec<Option<BlockId>>,
    end: Start,
    flips: Vec<BlockId>,
    count: int4,
}

impl Structured {
    /// Take the structure out of `data`; `count` is the change count it made.
    pub(crate) fn take(data: &mut Funcdata, count: int4) -> Structured {
        let g = data.bblocks_ref();
        let copies = (0..data.bblocks_get_size()).map(|i| g.block(data.bblocks_get_block(i)).get_copy_map()).collect();
        Structured {
            end: Start::save(data),
            flips: data.kuna_structure_flips_mut().clone(),
            sblocks: std::mem::take(data.sblocks_mut()),
            copies,
            count,
        }
    }

    /// Put the structure back as it was taken; returns its change count.
    pub(crate) fn restore(self, data: &mut Funcdata) -> int4 {
        self.end.restore(data, false);
        *data.sblocks_mut() = self.sblocks;
        for (i, c) in self.copies.into_iter().enumerate() {
            let b = data.bblocks_get_block(i as int4);
            data.bblocks_mut().set_copy_map(b, c);
        }
        *data.kuna_structure_flips_mut() = self.flips;
        self.count
    }
}
