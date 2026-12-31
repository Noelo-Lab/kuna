//! Port of Ghidra `BlockGraph::scopeBreak` (`block.cc:1271`) and the per-block
//! `scopeBreak` overrides — loop-exit `goto` -> `break;` recovery (the angr
//! Phoenix/SAILR "loop-successor refinement"; Basque et al., USENIX Security
//! 2024 "SAILR", S8 structuring).
//!
//! # The structural gap
//!
//! After the structurer collapses the CFG into a structured AST, an edge that
//! leaves a loop to the loop's *single successor* is the semantic `break;`.
//! kuna's port of `ActionFinalStructure` ran `finalizePrinting` and
//! `markUnstructured` but left `scopeBreak` an explicit STUB stub
//! (`p8_structure/blockaction.rs`, `docs/rust-port/losses.md`): every such
//! loop-exit edge therefore rendered as a raw `goto <successor-label>;` plus a
//! synthesized label on the successor.  angr recovers the structured `break;`.
//!
//! On `1after909::doit` the command-processing `while` loop has **nine**
//! error/`quit` paths that exit to the shared cleanup block; kuna emitted nine
//! `goto label_239f;` + the label, where angr emits nine `break;`.
//!
//! # What this pass does
//!
//! [`kuna_scope_break`] is the faithful transcription of `BlockGraph::scopeBreak`
//! and the overrides for every structured block type.  It is a single recursive
//! walk of the already-collapsed structured tree, carrying:
//!
//!   * `curexit` — the structured block that executes next when `this` falls
//!     through (the C++ `getIndex()` of the next sibling in the parent list, or
//!     the parent's own exit at the end of a list);
//!   * `curloopexit` — the *innermost enclosing loop's* successor block (set by
//!     the loop nodes: `BlockWhileDo`/`BlockDoWhile`/`BlockInfLoop`/`BlockSwitch`
//!     rebind it to their own `curexit`).
//!
//! For each `BlockGoto` / goto-carrying `BlockIf` / `BlockSwitch` case whose goto
//! target equals `curloopexit`, the `gototype` flag is rewritten
//! `f_goto_goto -> f_break_goto`.  The printer
//! ([`PrintC::emit_goto_statement`](crate::printc)) already emits `break;` for
//! `f_break_goto` and `markUnstructured` (which runs *after* this pass) then skips
//! marking the now-`break` target's label, so the synthesized label disappears.
//!
//! Block identity: the C++ compares `getIndex()` values; in the kuna arena each
//! structured block has a unique [`BlockId`](crate::block) (1:1 with the C++
//! `index`), so [`BlockId`] equality is the faithful, re-index-stable analog.
//!
//! # The end of a switch case
//!
//! A `break;` only leaves the innermost loop or switch, and then control runs on
//! behind it. When that is the end of a switch case, the printer has to add the
//! `break;` that leaves the switch too. It does so for a case with `isexit`, which
//! `BlockSwitch` takes from the out edges of the case. A case that left only through
//! jumps has none, so upstream lets such a case run into the next one. The walk
//! therefore reports whether a new `break;` lets control reach the end of a block,
//! and marks the case as an exit.
//!
//! `scopeBreak` sets only `f_break_goto`; `f_continue_goto` is established earlier
//! during loop construction (the loop back-edge goto), so this pass needs no
//! continue handling.
//!
//! # Gating
//!
//! The decision is a P0 assertion: `option loopbreak_recovery on|off`
//! (`Architecture::recover_loop_break`).  `ActionFinalStructure` calls
//! [`kuna_scope_break`] between `finalizePrinting` and `markUnstructured` only
//! when the flag is set.  kuna ships it **DIV-7 default-on** (the ablation over
//! the 675-assertion datatest corpus plus the cargo golden suite is clean, and
//! it converges kuna toward upstream Ghidra, which runs `scopeBreak`
//! unconditionally); `option loopbreak_recovery off` restores the byte-identical
//! raw-`goto` rendering.
//!
//! ## STUB(W9) — `ArchOption` wiring
//!
//! Upstream `scopeBreak` is not optional (it always runs).  kuna gates it behind
//! [`OptionLoopBreakRecovery`] so the rendering stays flippable per
//! decompilation; the option parse is exposed here and the flag is threaded by
//! the W9 option dispatch (`architecture.rs`).

use kuna_base::error::KunaResult;
use kuna_base::types::uint4;

use crate::block::{block_flags, BlockGraph, BlockKind, BlockType};
use crate::options::on_or_off;
use crate::context::BlockId;

use kuna_base::marshal::ElementId;

/// Marshaling element `<loopbreakrecovery>` (kuna).  ElementIds live in the
/// 4000+ range.
pub const ELEM_LOOPBREAK_RECOVERY: ElementId = ElementId::new("loopbreakrecovery", 4092);

//===========================================================================
// scopeBreak: the structured-tree walk that lowers loop-exit gotos to breaks.
//===========================================================================

/// (kuna) Entry point: run `scopeBreak(-1,-1)` over the structured tree rooted
/// at `root` (C++ `BlockGraph::scopeBreak(-1,-1)` as called from
/// `ActionFinalStructure`).
///
/// `None` is the faithful analog of the C++ sentinel index `-1` ("no fixed
/// exit").
pub fn kuna_scope_break(bg: &mut BlockGraph, root: BlockId) {
    scope_break(bg, root, None, None, &mut false);
}

/// The per-block recursion (C++ virtual `FlowBlock::scopeBreak` dispatched by
/// block type).  `curexit` is the block reached on fall-through; `curloopexit`
/// is the innermost enclosing loop's successor.  A goto whose target equals
/// `curloopexit` is a `break`, and sets `broke`.
///
/// Returns whether one of those breaks lets control run off the end of `this`, to
/// `curexit` (kuna).
fn scope_break(
    bg: &mut BlockGraph,
    this_id: BlockId,
    curexit: Option<BlockId>,
    curloopexit: Option<BlockId>,
    broke: &mut bool,
) -> bool {
    match bg.block(this_id).get_type() {
        // BlockGraph::scopeBreak (block.cc:1271): each component exits either to
        // the next component in the list, or (at the end) to the parent exit.
        BlockType::Graph | BlockType::Ls => {
            let n = bg.block(this_id).get_size();
            let mut ends = false;
            for i in 0..n {
                let curbl = bg.block(this_id).get_block(i);
                let ind = if i + 1 < n {
                    Some(bg.block(this_id).get_block(i + 1))
                } else {
                    curexit
                };
                // Only the last component ends the list.
                ends = scope_break(bg, curbl, ind, curloopexit, broke);
            }
            ends
        }
        // BlockGoto::scopeBreak (block.cc:2914).
        BlockType::Goto => {
            let b0 = bg.block(this_id).get_block(0);
            let target = bg.block(this_id).get_goto_target();
            scope_break(bg, b0, target, curloopexit, broke);
            if target.is_some() && target == curloopexit {
                set_goto_type(bg, this_id, block_flags::f_break_goto);
                *broke = true;
            }
            false // The jump stands at the end.
        }
        // BlockMultiGoto::scopeBreak (block.cc:2966).
        BlockType::MultiGoto => {
            let b0 = bg.block(this_id).get_block(0);
            scope_break(bg, b0, None, curloopexit, broke);
            false
        }
        // BlockCondition::scopeBreak (block.cc:3082): both halves, no fixed exit.
        BlockType::Condition => {
            let b0 = bg.block(this_id).get_block(0);
            let b1 = bg.block(this_id).get_block(1);
            scope_break(bg, b0, None, curloopexit, broke);
            scope_break(bg, b1, None, curloopexit, broke);
            false
        }
        // BlockIf::scopeBreak (block.cc:3123).
        BlockType::If => {
            let b0 = bg.block(this_id).get_block(0);
            scope_break(bg, b0, None, curloopexit, broke);
            let n = bg.block(this_id).get_size();
            let mut ends = false;
            for i in 1..n {
                let bi = bg.block(this_id).get_block(i);
                ends |= scope_break(bg, bi, curexit, curloopexit, broke);
            }
            let target = bg.block(this_id).get_if_goto_target();
            if target.is_some() && target == curloopexit {
                set_if_goto_type(bg, this_id, block_flags::f_break_goto);
                *broke = true;
            }
            ends
        }
        // BlockWhileDo::scopeBreak (block.cc:3372): a new loop scope -- the loop's
        // own curexit becomes the body's curloopexit.
        BlockType::WhileDo => {
            let b0 = bg.block(this_id).get_block(0);
            let b1 = bg.block(this_id).get_block(1);
            let mut left = false;
            scope_break(bg, b0, None, curexit, &mut left);
            scope_break(bg, b1, Some(b0), curexit, &mut left);
            left
        }
        // BlockDoWhile::scopeBreak (block.cc:3485).
        BlockType::DoWhile => {
            let b0 = bg.block(this_id).get_block(0);
            let mut left = false;
            scope_break(bg, b0, None, curexit, &mut left);
            left
        }
        // BlockInfLoop::scopeBreak (block.cc:3513): exits into itself.
        BlockType::InfLoop => {
            let b0 = bg.block(this_id).get_block(0);
            let mut left = false;
            scope_break(bg, b0, Some(b0), curexit, &mut left);
            left
        }
        // BlockSwitch::scopeBreak (block.cc:3664): a new scope, curloopexit=curexit.
        BlockType::Switch => {
            let b0 = bg.block(this_id).get_block(0);
            let mut left = false;
            scope_break(bg, b0, None, curexit, &mut left);
            let cases: Vec<(usize, BlockId, uint4)> = bg
                .block(this_id)
                .switch_caseblocks()
                .iter()
                .enumerate()
                .map(|(i, c)| (i, c.block, c.gototype))
                .collect();
            let last = cases.len().saturating_sub(1);
            for (i, bl, gototype) in cases {
                if gototype != 0 {
                    // A goto that goes straight to the switch exit is an (empty) break.
                    if Some(bl) == curexit {
                        if let Some(cbs) = bg.block_mut(this_id).switch_caseblocks_mut() {
                            cbs[i].gototype = block_flags::f_break_goto;
                        }
                        left = true;
                    }
                } else if scope_break(bg, bl, curexit, curexit, &mut left) {
                    left = true;
                    // The last case runs off the end of the switch.
                    if i < last {
                        if let Some(cbs) = bg.block_mut(this_id).switch_caseblocks_mut() {
                            cbs[i].isexit = true;
                        }
                    }
                }
            }
            left
        }
        // Base FlowBlock::scopeBreak (block.hh:205) does nothing: t_basic/t_copy/t_plain.
        _ => false
    }
}

/// Set a `BlockGoto`'s `gototype` flag (C++ `BlockGoto::gototype = ...`).
fn set_goto_type(bg: &mut BlockGraph, id: BlockId, ty: uint4) {
    if let BlockKind::Goto { gototype, .. } = bg.block_mut(id).kind_mut() {
        *gototype = ty;
    }
}

/// Set a `BlockIf`'s if-goto `gototype` flag (C++ `BlockIf::gototype = ...`).
fn set_if_goto_type(bg: &mut BlockGraph, id: BlockId, ty: uint4) {
    if let BlockKind::If { gototype, .. } = bg.block_mut(id).kind_mut() {
        *gototype = ty;
    }
}

//===========================================================================
// Option gate
//===========================================================================

/// (kuna) Toggle loop-exit `goto` -> `break;` recovery:
/// `loopbreak_recovery on|off`.
///
/// kuna ships this DIV-7 default-on (it recovers structured `break;` statements
/// out of loops, matching angr and upstream Ghidra's unconditional `scopeBreak`);
/// "off" restores the byte-identical raw-`goto` rendering of kuna's prior port.
pub struct OptionLoopBreakRecovery;

impl OptionLoopBreakRecovery {
    /// The option name.
    pub const NAME: &'static str = "loopbreak_recovery";

    /// Parse `on|off`; returns the resolved flag plus a confirmation message.
    /// The caller writes the flag into `Architecture::recover_loop_break`.
    pub fn apply(&self, p1: &str) -> KunaResult<(bool, String)> {
        let val = on_or_off(p1)?;
        let prop = if val { "on" } else { "off" };
        Ok((val, format!("Loop break/continue recovery turned {prop}")))
    }
}

#[cfg(test)]
#[path = "kuna_loopbreak_recovery/tests.rs"]
mod tests;
