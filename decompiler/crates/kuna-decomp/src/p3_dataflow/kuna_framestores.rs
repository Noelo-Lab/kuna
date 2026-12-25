//! (kuna) Which STOREs of a recovered body write the frame.
//!
//! Heritage follows a stack pointer through additions, copies and merges, and
//! guards the stack ranges a STORE at such an address may write. A protected
//! program also keeps a frame address XOR-ed, offset or split, and decodes it
//! just before the STORE, so [`mark`] follows it through those ops as well.

use std::collections::HashSet;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// Mark every STORE of a recovered body whose address is computed from a stack
/// pointer as one that uses a frame address, so heritage guards the stack ranges
/// it may write. Returns the STOREs marked here, which have no guard record. A
/// function without the body policy `guard_stack_stores` is left alone.
pub(super) fn mark(fd: &mut Funcdata, stack: &Rc<AddrSpace>) -> Vec<OpId> {
    if !fd.kuna_body().policy.guard_stack_stores || stack.get_type() != spacetype::IPTR_SPACEBASE {
        return Vec::new();
    }
    let mut stores = stores_through_frame_addresses(fd, stack);
    stores.retain(|&op| fd.obank().get(op).is_some_and(|op| !op.uses_spacebase_ptr()));
    for &store in &stores {
        fd.op_mark_spacebase_ptr(store);
    }
    stores
}

/// The STOREs whose address a stack pointer reaches through [`carries_address`]
/// ops, and through the stack slots this pass has not linked yet. No value loaded
/// from memory is followed.
fn stores_through_frame_addresses(fd: &Funcdata, stack: &Rc<AddrSpace>) -> Vec<OpId> {
    let mut stores = Vec::new();
    let mut seen: HashSet<VarnodeId> = HashSet::new();
    let mut slots: HashSet<(u64, int4)> = HashSet::new();
    let mut reads: Option<UnlinkedReads> = None;
    let mut pending = stack_pointer_inputs(fd, stack);
    while let Some(vn) = pending.pop() {
        if !seen.insert(vn) {
            continue;
        }
        let Some(value) = fd.vbank().get(vn) else { continue };
        for id in value.descend_iter() {
            let Some(op) = fd.obank().get(id).filter(|op| !op.is_dead()) else { continue };
            if op.code() == OpCode::CPUI_STORE {
                if op.get_in(1) == Some(vn) {
                    stores.push(id);
                }
            } else if carries_address(op.code()) {
                pending.extend(op.get_out());
            }
        }
        if value.is_written() && Rc::ptr_eq(value.get_space(), stack) && slots.insert((value.get_offset(), value.get_size())) {
            reads.get_or_insert_with(|| UnlinkedReads::of(fd, stack)).over(value.get_offset(), value.get_size(), &mut pending);
        }
    }
    stores
}

/// The function's inputs that hold a base register of `stack`.
fn stack_pointer_inputs(fd: &Funcdata, stack: &Rc<AddrSpace>) -> Vec<VarnodeId> {
    (0..stack.num_spacebase())
        .filter_map(|i| stack.get_spacebase(i).ok())
        .filter_map(|sp| {
            let address = Address::new(sp.space.clone()?, sp.offset);
            fd.find_varnode_input(sp.size as int4, &address)
        })
        .collect()
}

/// The reads of a space's storage this pass has not linked to a write, in
/// address order.
struct UnlinkedReads {
    reads: Vec<(u64, u64, VarnodeId)>,
    widest: u64,
}

impl UnlinkedReads {
    fn of(fd: &Funcdata, stack: &Rc<AddrSpace>) -> Self {
        let mut reads: Vec<(u64, u64, VarnodeId)> = fd
            .vbank()
            .loc_space_ids(stack)
            .into_iter()
            .filter_map(|id| fd.vbank().get(id).filter(|v| v.is_free() && !v.has_no_descend()).map(|v| (v.get_offset(), v.get_size() as u64, id)))
            .collect();
        reads.sort_by_key(|&(offset, ..)| offset);
        let widest = reads.iter().map(|&(_, size, _)| size).max().unwrap_or(0);
        UnlinkedReads { reads, widest }
    }

    /// Add the reads that share a byte with `size` bytes at `offset` to `found`.
    fn over(&self, offset: u64, size: int4, found: &mut Vec<VarnodeId>) {
        let last = offset.saturating_add((size as u64).saturating_sub(1));
        let from = self.reads.partition_point(|&(at, ..)| at < offset.saturating_sub(self.widest));
        found.extend(
            self.reads[from..].iter().take_while(|&&(at, ..)| at <= last).filter(|&&(at, wide, _)| offset - at.min(offset) < wide).map(|&(.., id)| id),
        );
    }
}

/// The ops whose output may still hold, encoded or in part, an address read from
/// one of their inputs.
fn carries_address(code: OpCode) -> bool {
    matches!(
        code,
        OpCode::CPUI_COPY
            | OpCode::CPUI_INDIRECT
            | OpCode::CPUI_MULTIEQUAL
            | OpCode::CPUI_INT_ADD
            | OpCode::CPUI_INT_SUB
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_OR
            | OpCode::CPUI_INT_NEGATE
            | OpCode::CPUI_INT_2COMP
            | OpCode::CPUI_INT_ZEXT
            | OpCode::CPUI_INT_SEXT
            | OpCode::CPUI_PIECE
            | OpCode::CPUI_SUBPIECE
    )
}

#[cfg(test)]
mod tests;
