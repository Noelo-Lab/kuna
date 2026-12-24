use std::collections::HashSet;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

pub(super) fn mark(fd: &mut Funcdata, stack: &Rc<AddrSpace>) {
    if !fd.kuna_body().policy.guard_stack_stores || stack.get_type() != spacetype::IPTR_SPACEBASE {
        return;
    }
    for store in stores_through_frame_addresses(fd, stack) {
        fd.op_mark_spacebase_ptr(store);
    }
}

fn stores_through_frame_addresses(fd: &Funcdata, stack: &Rc<AddrSpace>) -> Vec<OpId> {
    let mut stores = Vec::new();
    let mut seen: HashSet<VarnodeId> = HashSet::new();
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
        if value.is_written() && Rc::ptr_eq(value.get_space(), stack) {
            pending.extend(unlinked_reads(fd, stack, value.get_addr(), value.get_size()));
        }
    }
    stores
}

fn stack_pointer_inputs(fd: &Funcdata, stack: &Rc<AddrSpace>) -> Vec<VarnodeId> {
    (0..stack.num_spacebase())
        .filter_map(|i| stack.get_spacebase(i).ok())
        .filter_map(|sp| {
            let address = Address::new(sp.space.clone()?, sp.offset);
            fd.find_varnode_input(sp.size as int4, &address)
        })
        .collect()
}

fn unlinked_reads(fd: &Funcdata, stack: &Rc<AddrSpace>, at: &Address, size: int4) -> Vec<VarnodeId> {
    fd.vbank()
        .loc_space_ids(stack)
        .into_iter()
        .filter(|&id| fd.vbank().get(id).is_some_and(|v| v.is_free() && !v.has_no_descend() && v.intersects_range(at, size)))
        .collect()
}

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
