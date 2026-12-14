//! (kuna `voidtailreturn break`) A bare `return;` inside the loop a void
//! function ends with prints as `break;`.
//!
//! A loop that leaves through the middle of its body for the end of a void
//! function, `while (n) { ...; if (!refill(f)) break; ... }`, has its exit
//! printed as `return;` once the epilogue is copied to that exit (gcc emits a
//! copy per path at -O2, and `ActionReturnSplit` copies the shared one for a
//! jump into it).  When nothing prints between the end of the loop and the end
//! of the function, leaving the loop is returning, so the exit prints as the
//! `break` the source wrote.
//!
//! The rewrite is exact.  A leaf qualifies when the last op it prints is a
//! RETURN of no value in a function whose prototype returns void, and the
//! innermost loop or `switch` around it is a loop (a `break` then leaves that
//! loop).  From that loop up to the function body every enclosing construct
//! must end where its child ends: the child is the last statement of a list
//! (or is followed only by a leaf that prints nothing but the elided trailing
//! `return;`, under no label), or an arm of an `if`.  Any other parent (a loop,
//! a `switch`, a goto block) stops the walk.  `break` then jumps to the end of
//! the body, which returns, on exactly the path the `return;` did.  C only.

use std::collections::{BTreeMap, BTreeSet};

use crate::block::BlockType;
use crate::context::{BlockId, OpId};
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;
use kuna_num::opcodes::OpCode;

/// The bare `return;` leaves of the loops a void function ends with.
#[derive(Default)]
pub(crate) struct VoidExits {
    /// The leaves whose `return;` prints as `break;`.
    pub breaks: Vec<BlockId>,
    /// Every such leaf of every loop that ends the function: leaving that loop
    /// is returning (`loopexitcond` folds one that opens a `while( true )`).
    pub exits: BTreeSet<BlockId>,
}

/// The exits of the loops that end void function `fd`.
/// `tail_return` is the function's trailing `return;` the printer elides.
pub(crate) fn void_exits(fd: &Funcdata, tail_return: Option<OpId>, top: &BTreeSet<BlockId>) -> VoidExits {
    let mut found = VoidExits::default();
    let Some(out) = fd.get_func_proto().get_output_type() else { return found };
    if out.get_metatype() != type_metatype::TYPE_VOID {
        return found;
    }
    let graph = fd.sblocks_ref();
    let Some(root) = graph.root else { return found };
    let mut exits: BTreeMap<BlockId, Vec<BlockId>> = BTreeMap::new();
    let mut stack = vec![root];
    while let Some(b) = stack.pop() {
        let blk = graph.block(b);
        match blk.get_type() {
            BlockType::Copy | BlockType::Basic => {
                if bare_return(fd, b).is_some() {
                    if let Some(lp) = enclosing_loop(fd, b) {
                        exits.entry(lp).or_default().push(b);
                    }
                }
            }
            _ => stack.extend(blk.get_list().iter().copied()),
        }
    }
    for (lp, leaves) in exits {
        if !ends_function(fd, lp, root, tail_return) {
            continue;
        }
        let keep = match graph.block(lp).get_type() {
            BlockType::WhileDo => true,
            BlockType::DoWhile => top.contains(&lp),
            _ => leaves.len() == 1,
        };
        if keep {
            found.breaks.extend(leaves.iter().copied());
        }
        found.exits.extend(leaves);
    }
    found
}

/// The bare RETURN leaf `b` prints last, when it prints one.
pub(crate) fn bare_return(fd: &Funcdata, b: BlockId) -> Option<OpId> {
    if crate::p8_structure::kuna_boolret::value_leaf(fd, b).is_some() {
        return None;
    }
    let ret = match crate::p8_structure::kuna_tailform::only_return(fd, b) {
        Some(r) => r,
        None => {
            let blk = fd.sblocks_ref().block(b);
            let tail = match blk.get_copy() {
                Some(under) => fd.bb_op_tail(under)?,
                None => match blk.kind() {
                    crate::block::BlockKind::Basic(x) => x.op_tail?,
                    _ => return None,
                },
            };
            if crate::p8_structure::kuna_tailform::skipped_return(fd, b) == Some(tail) {
                return None;
            }
            tail
        }
    };
    let op = fd.obank().get(ret)?;
    (op.code() == OpCode::CPUI_RETURN
        && op.num_input() == 1
        && !op.not_printed()
        && crate::kuna_decodehalt::halt_call_name(op.get_halt_type()).is_none())
    .then_some(ret)
}

/// The innermost loop around `b`, when no `switch` is nearer.
fn enclosing_loop(fd: &Funcdata, b: BlockId) -> Option<BlockId> {
    let graph = fd.sblocks_ref();
    let mut cur = b;
    while let Some(p) = graph.block(cur).get_parent() {
        match graph.block(p).get_type() {
            BlockType::WhileDo | BlockType::DoWhile | BlockType::InfLoop => return Some(p),
            BlockType::Switch => return None,
            _ => cur = p,
        }
    }
    None
}

/// Whether nothing prints after block `b` before the end of the body.
fn ends_function(fd: &Funcdata, b: BlockId, root: BlockId, tail_return: Option<OpId>) -> bool {
    let graph = fd.sblocks_ref();
    let mut cur = b;
    loop {
        if cur == root {
            return true;
        }
        let Some(p) = graph.block(cur).get_parent() else { return false };
        let parent = graph.block(p);
        match parent.get_type() {
            BlockType::Ls => {}
            BlockType::Graph if p == root => {}
            BlockType::If => {
                if parent.get_size() < 2 || parent.get_block(0) == cur || parent.get_if_goto_target().is_some() {
                    return false;
                }
            }
            _ => return false,
        }
        if matches!(parent.get_type(), BlockType::Ls | BlockType::Graph) {
            let list = parent.get_list();
            let Some(i) = list.iter().position(|&x| x == cur) else { return false };
            if !list[i + 1..].iter().all(|&x| prints_nothing(fd, x, tail_return)) {
                return false;
            }
        }
        cur = p;
    }
}

/// Whether leaf `b` prints nothing: no label, and no printed op but the
/// elided trailing `return;`.
fn prints_nothing(fd: &Funcdata, b: BlockId, tail_return: Option<OpId>) -> bool {
    let blk = fd.sblocks_ref().block(b);
    if !matches!(blk.get_type(), BlockType::Copy | BlockType::Basic) || blk.is_unstructured_target() {
        return false;
    }
    crate::p9_emit::kuna_voidtailswitch::printed_ops(fd, b)
        .is_some_and(|ops| ops.iter().all(|&o| Some(o) == tail_return))
}
