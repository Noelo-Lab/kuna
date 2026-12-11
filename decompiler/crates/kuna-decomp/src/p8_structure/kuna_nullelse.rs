//! (kuna `nullelse`) Print a null pointer an optimizing compiler set before a
//! test as the `else` arm of that test.
//!
//! An optimizing compiler lowers `p = c ? f(x) : NULL;` and
//! `if (c) p = f(x); else p = NULL;` to a load of the null default before the
//! test and a clause that overwrites it (`xor ebp,ebp; test rdx,rdx; je L;
//! call f; mov rbp,rax; L:`), which lifts to a copy of `0` as the condition
//! leaf's last statement and a one-statement clause assigning the same variable:
//!
//! ```c
//! v3 = NULL;              // printed as  if (a2) v3 = f(a2); else v3 = NULL;
//! if (a2)
//!   v3 = f(a2);
//! ```
//!
//! [`matched`] prints the default as the `else` arm when the default is a null
//! pointer and the clause computes its value (a call or an expression, not a
//! bare variable, constant or address, which `iteregion auto` already prints as a
//! select). The variable is a register local and neither the test nor the
//! clause reads it, so assigning the null after the test instead of before it
//! computes what the two statements did. Unoptimized functions keep the order
//! the binary records ([`crate::p8_structure::kuna_o0select`]).

use kuna_num::opcodes::OpCode;

use crate::block::BlockType;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_iteregion::{leaf_bblock, printed_ops};
use crate::p8_structure::kuna_truthselect::{assignment, global_variable, register};

/// How many operators deep the test's and the clause's expressions are read.
const READ_DEPTH: u32 = 32;

/// The null default that `if` statement `blk` prints as its `else` arm: the
/// copy of `0` printed last in the condition leaf before `cbranch`.
#[derive(Clone, Copy)]
pub(crate) struct NullElse {
    pub default_op: OpId,
}

/// The null default of the `if` without an `else` at `blk`, if it is one.
pub(crate) fn matched(fd: &Funcdata, blk: BlockId) -> Option<NullElse> {
    if !fd.get_arch().null_else || crate::p3_dataflow::kuna_unoptimized::is_unoptimized(fd) {
        return None;
    }
    let g = fd.sblocks_ref();
    let node = g.block(blk);
    if node.get_type() != BlockType::If || node.get_size() != 2 || node.get_if_goto_target().is_some() {
        return None;
    }
    let cond_block = crate::p8_structure::kuna_itecondlist::cond_list_tail(fd, node.get_block(0));
    let cond_bb = leaf_bblock(fd, cond_block)?;
    let ops = printed_ops(fd, cond_bb);
    let [.., default_op, cbranch] = ops[..] else { return None };
    if fd.obank().get(cbranch)?.code() != OpCode::CPUI_CBRANCH {
        return None;
    }

    // The default: `v = 0` with `0` printed as a null pointer.
    let d = fd.obank().get(default_op)?;
    if d.code() != OpCode::CPUI_COPY {
        return None;
    }
    let zero = d.get_in(0)?;
    if !fd.vbank().get(zero).is_some_and(|v| v.is_constant() && v.get_offset() == 0) {
        return None;
    }
    use crate::dtype::type_metatype::{TYPE_PTR, TYPE_PTRREL};
    if !matches!(fd.vn_type_read_facing(zero, default_op).get_metatype(), TYPE_PTR | TYPE_PTRREL) {
        return None;
    }

    let mut between = fd.bb_op_next(default_op);
    while let Some(op) = between.filter(|&op| op != cbranch) {
        if crate::kuna_stackbytes::assignment(fd, op).is_some() {
            return None;
        }
        between = fd.bb_op_next(op);
    }
    let clause = printed_ops(fd, leaf_bblock(fd, node.get_block(1))?);
    let [true_op] = clause[..] else { return None };

    // The clause computes the value: a bare value is the select `iteregion` reads.
    if assignment(fd, true_op).is_some() {
        return None;
    }
    let t = fd.obank().get(true_op)?;
    if t.is_branch() {
        return None;
    }
    let (dest, other) = (t.get_out()?, d.get_out()?);
    let high = |v: VarnodeId| fd.vbank().get(v).and_then(|v| v.get_high());
    if high(dest).is_none() || high(dest) != high(other) || !register(fd, dest) || !register(fd, other) {
        return None;
    }
    if fd.vbank().get(dest).is_some_and(|v| v.is_implied()) {
        return None;
    }
    if high(dest).and_then(|h| fd.high_bank().get(h)).is_none_or(|h| global_variable(fd, h)) {
        return None;
    }
    let reads_dest = |vn: VarnodeId| {
        let mut leaves = Vec::new();
        !read(fd, vn, READ_DEPTH, &mut leaves) || leaves.iter().any(|&l| high(l).is_some() && high(l) == high(dest))
    };
    let test = fd.obank().get(cbranch)?.get_in(1)?;
    if reads_dest(test) || (0..t.num_input()).any(|i| t.get_in(i).is_none_or(reads_dest)) {
        return None;
    }
    Some(NullElse { default_op })
}

/// Collect the variables the printed expression `vn` reads; `false` when it is
/// deeper than `depth`.
fn read(fd: &Funcdata, vn: VarnodeId, depth: u32, leaves: &mut Vec<VarnodeId>) -> bool {
    let Some(v) = fd.vbank().get(vn) else { return false };
    leaves.push(vn);
    if !v.is_implied() {
        return true;
    }
    let Some(op) = v.get_def().and_then(|d| fd.obank().get(d)) else { return true };
    if depth == 0 {
        return false;
    }
    (0..op.num_input()).all(|i| op.get_in(i).is_some_and(|w| read(fd, w, depth - 1, leaves)))
}
