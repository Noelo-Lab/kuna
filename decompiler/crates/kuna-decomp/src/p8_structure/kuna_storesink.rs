//! (kuna `storesink`) Print a store an optimizing compiler sank below an
//! `if`/`else` back into both arms when the function returns right after it.
//!
//! An optimizing compiler merges the two stores of
//! `if (c) *p = a; else *p = b;` into one store after the branch: each arm
//! computes its value into one register and the block the arms meet stores it
//! (`ite eq; biceq r3,..; orrne r3,..; str r3,[r0,#0xc]; bx lr`). That lifts to
//! a select feeding one store, which `iteregion` prints as a conditional value:
//!
//! ```c
//! v1 = (a1 != 8) ? a0[3] | 0x1000 : a0[3] & 0xffffefff;  // printed as
//! a0[3] = v1;                                            //   if (a1 != 8) a0[3] = a0[3] | 0x1000;
//!                                                        //   else a0[3] = a0[3] & 0xffffefff;
//! ```
//!
//! [`matched`] prints the store in each arm when the arms meet in a block that
//! holds only that store and a return without a value, the variable is a
//! register only the store reads, and only the select assigns it. Nothing runs
//! between an arm's assignment and the store, so storing the arm's value at the
//! end of the arm computes what the two statements did. A store followed by
//! more of the function keeps the select (the source wrote `s->f = c ? a : b;`
//! about as often there). Unoptimized functions store each arm themselves, so
//! the shape is a source select there and keeps printing as one.

use kuna_num::opcodes::OpCode;

use crate::block::BlockType;
use crate::context::{BlockId, HighVariableId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_iteregion::{leaf_bblock, printed_ops};

/// How many operators deep the store's address and the arms' values are read.
const READ_DEPTH: u32 = 32;

/// A store printed in both arms of the `if` it follows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct StoreSink {
    /// The store in the block the arms meet.
    pub store: OpId,
    /// The assignment of each arm, printed as the store of its value.
    pub arms: [OpId; 2],
    /// The select's variable: it is no longer printed, so it is not declared.
    pub high: HighVariableId,
}

/// The store the `if`/`else` at structured block `blk` selects a value for,
/// if it prints in both arms.
pub(crate) fn matched(fd: &Funcdata, blk: BlockId) -> Option<StoreSink> {
    if !fd.get_arch().store_sink || crate::p3_dataflow::kuna_unoptimized::is_unoptimized(fd) {
        return None;
    }
    let g = fd.sblocks_ref();
    let node = g.block(blk);
    if node.get_type() != BlockType::If || node.get_size() != 3 || node.get_if_goto_target().is_some() {
        return None;
    }
    let arm_blocks = [leaf_bblock(fd, node.get_block(1))?, leaf_bblock(fd, node.get_block(2))?];
    // Each arm assigns one value: an expression or a call's result.
    let arms = [arm(fd, arm_blocks[0])?, arm(fd, arm_blocks[1])?];

    // Both arms fall into one block that only they reach.
    let bb = fd.bblocks_ref();
    let join = {
        let (a, b) = (bb.block(arm_blocks[0]), bb.block(arm_blocks[1]));
        if a.size_out() != 1 || b.size_out() != 1 || a.get_out(0) != b.get_out(0) {
            return None;
        }
        a.get_out(0)
    };
    let j = bb.block(join);
    if j.size_in() != 2 || (0..2).any(|i| !arm_blocks.contains(&j.get_in(i))) {
        return None;
    }

    // The block the arms meet holds the store and a return without a value.
    let [store, ret] = printed_ops(fd, join)[..] else { return None };
    let (s, r) = (fd.obank().get(store)?, fd.obank().get(ret)?);
    if s.code() != OpCode::CPUI_STORE || r.code() != OpCode::CPUI_RETURN || r.num_input() != 1 {
        return None;
    }
    if crate::kuna_stackmem::access(fd, store).is_some() {
        return None;
    }

    // The structured `if` is followed by that block.
    let parent = node.get_parent()?;
    let list = g.block(parent);
    let at = (0..list.get_size()).find(|&i| list.get_block(i) == blk)?;
    if at + 1 >= list.get_size() || leaf_bblock(fd, list.get_block(at + 1)) != Some(join) {
        return None;
    }

    // The stored value is the merge of the two assignments and nothing else
    // reads it or them.
    let value = s.get_in(2)?;
    let v = fd.vbank().get(value)?;
    if v.is_implied() || !crate::p8_structure::kuna_truthselect::register(fd, value) {
        return None;
    }
    let phi = v.get_def()?;
    let p = fd.obank().get(phi)?;
    if p.code() != OpCode::CPUI_MULTIEQUAL || p.get_parent() != Some(join) || p.num_input() != 2 {
        return None;
    }
    if fd.lone_descend(value) != Some(store) {
        return None;
    }
    let outs = [fd.obank().get(arms[0])?.get_out()?, fd.obank().get(arms[1])?.get_out()?];
    if !(0..2).all(|i| p.get_in(i).is_some_and(|w| outs.contains(&w))) || outs[0] == outs[1] {
        return None;
    }
    if outs.iter().any(|&o| fd.lone_descend(o) != Some(phi) || !crate::p8_structure::kuna_truthselect::register(fd, o)) {
        return None;
    }
    let high = fd.vbank().get(value)?.get_high()?;
    let h = fd.high_bank().get(high)?;
    if crate::p8_structure::kuna_truthselect::global_variable(fd, h) {
        return None;
    }
    // Only the two arms assign the variable: one that held a value before the
    // `if`, or a parameter's storage, is the source's own variable, updated and
    // then stored (`if (dir) addr |= 1; else addr &= ~1; reg->dr = addr;`).
    if !(0..h.num_instances()).all(|i| [value, outs[0], outs[1]].contains(&h.get_instance(i))) {
        return None;
    }
    let category = fd.get_scope_local().and_then(|l| l.containing_category_for_varnode(v.get_addr(), v.get_size()));
    if category == Some(crate::database::symbol_category::FUNCTION_PARAMETER) {
        return None;
    }

    // The address reads nothing the join block computes, and nothing that a
    // call in an arm could change before the store.
    let mut address = Reads::default();
    if !address.read(fd, s.get_in(1)?, READ_DEPTH) || address.call {
        return None;
    }
    let computed_in_join = |l: VarnodeId| {
        fd.vbank().get(l).filter(|w| !w.is_implied()).and_then(|w| w.get_def()).and_then(|d| fd.obank().get(d))
            .is_some_and(|d| d.get_parent() == Some(join))
    };
    if address.leaves.iter().any(|&l| computed_in_join(l)) {
        return None;
    }
    // C leaves the order of the address and the value open: an address read
    // from memory needs values that neither read memory nor call.
    if address.memory {
        for &arm in &arms {
            let o = fd.obank().get(arm)?;
            let mut value = Reads { memory: o.code() == OpCode::CPUI_LOAD, call: side_effect(o.code()), ..Reads::default() };
            if !(0..o.num_input()).all(|i| o.get_in(i).is_some_and(|w| value.read(fd, w, READ_DEPTH))) || value.memory || value.call {
                return None;
            }
        }
    }
    Some(StoreSink { store, arms, high })
}

/// The one printed statement of the arm `bb`, when it assigns a value.
fn arm(fd: &Funcdata, bb: BlockId) -> Option<OpId> {
    let [op] = printed_ops(fd, bb)[..] else { return None };
    let o = fd.obank().get(op)?;
    o.get_out()?;
    o.get_in(0)?;
    let effect = matches!(
        o.code(),
        OpCode::CPUI_STORE
            | OpCode::CPUI_CALLOTHER
            | OpCode::CPUI_RETURN
            | OpCode::CPUI_BRANCH
            | OpCode::CPUI_CBRANCH
            | OpCode::CPUI_BRANCHIND
            | OpCode::CPUI_MULTIEQUAL
            | OpCode::CPUI_INDIRECT
    );
    (!effect).then_some(op)
}

/// Whether an operator calls a function or writes memory.
fn side_effect(code: OpCode) -> bool {
    matches!(code, OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER | OpCode::CPUI_STORE)
}

/// What a printed expression reads.
#[derive(Default)]
struct Reads {
    /// The variables and constants it reads.
    leaves: Vec<VarnodeId>,
    /// It loads from memory or reads a global.
    memory: bool,
    /// It calls a function or writes memory.
    call: bool,
}

impl Reads {
    /// Read the expression `vn`; `false` when it is deeper than `depth`.
    fn read(&mut self, fd: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
        let Some(v) = fd.vbank().get(vn) else { return false };
        self.leaves.push(vn);
        if !v.is_implied() {
            // A global (a register at a fixed address too) is read from memory where it prints.
            self.memory |= v.is_persist();
            return true;
        }
        let Some(op) = v.get_def().and_then(|d| fd.obank().get(d)) else { return true };
        if depth == 0 {
            return false;
        }
        self.memory |= op.code() == OpCode::CPUI_LOAD;
        self.call |= side_effect(op.code());
        (0..op.num_input()).all(|i| op.get_in(i).is_some_and(|w| self.read(fd, w, depth - 1)))
    }
}
