//! Address-taken locals at the free word of a descending Carmel stack.

use crate::context::{HighVariableId, VarnodeId};
use crate::funcdata::Funcdata;
use kuna_base::address::Address;
use kuna_num::opcodes::OpCode;

/// A pending store address can cross a loop header and a guard before the
/// STORE or a later word LOAD. Follow every use, including those of a join;
/// no indexing, conversion to a different width, stored pointers or escape.
fn word_stores(fd: &Funcdata, root: VarnodeId, data: u64) -> Option<()> {
    let mut pending = vec![root];
    let mut stored = false;
    let mut seen = std::collections::BTreeSet::from([root]);
    while let Some(id) = pending.pop() {
        let v = fd.vbank().get(id)?;
        if v.get_size() != 2 || v.is_persist() || v.is_stack_store() || v.has_no_descend() {
            return None;
        }
        for use_id in v.descend_iter() {
            let op = fd.obank().get(use_id)?;
            match op.code() {
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE => {
                    let space = fd.vbank().get(op.get_in(0)?)?;
                    if !space.is_constant() || space.get_offset() != data || op.get_in(1)? != id {
                        return None;
                    }
                    let value = if op.code() == OpCode::CPUI_STORE {
                        stored = true;
                        op.get_in(2)?
                    } else {
                        op.get_out()?
                    };
                    if value == id || fd.vbank().get(value)?.get_size() != 2 {
                        return None;
                    }
                }
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => {
                    let out = op.get_out()?;
                    if seen.insert(out) {
                        pending.push(out);
                    }
                }
                _ => return None,
            }
        }
    }
    stored.then_some(())
}

pub(crate) fn store_address(fd: &Funcdata, out: VarnodeId) -> bool {
    fd.get_arch().manage().get_stack_space().and_then(|stack| stack.get_contain())
        .is_some_and(|data| data.get_name() == "DATA" && word_stores(fd, out, data.get_index() as u64).is_some())
}

/// The scope can lose its entry for a word whose stores and pointer are
/// separate highs. Require one physical owner, not merely one printed home.
fn owner(fd: &Funcdata, addr: &Address) -> Option<HighVariableId> {
    if addr.get_offset() != 0 {
        return None;
    }
    let space = addr.get_space()?;
    let mut owner = None;
    let mut members = 0;
    for id in fd.vbank().iter_loc_space(space) {
        let v = fd.vbank().get(id)?;
        if v.get_offset() >= 2 {
            if v.get_size() <= 0 || space.get_highest().checked_sub(v.get_offset())? < (v.get_size() - 1) as u64 {
                return None;
            }
            continue;
        }
        if v.get_addr() != addr || v.get_size() != 2 || !v.is_addr_tied() || !v.is_written()
            || v.is_input() || v.is_persist() || v.is_implied()
        {
            return None;
        }
        let high = v.get_high()?;
        if owner.is_some_and(|old| old != high) {
            return None;
        }
        owner = Some(high);
        members += 1;
    }
    let high = owner?;
    // A merged register or a second stack home would not be a unique word.
    let h = fd.high_bank().get(high)?;
    (h.num_instances() == members && h.kuna_name().is_none() && h.kuna_link_symbol().is_none()
        && !h.kuna_global()).then_some(high)
}

pub(crate) fn entry_word(fd: &Funcdata, addr: &Address) -> Option<HighVariableId> {
    let arch = fd.get_arch();
    let stack = arch.manage().get_stack_space()?;
    let proto = fd.get_func_proto();
    if addr.get_space()?.get_index() != stack.get_index() || stack.get_word_size() != 2 || !stack.stack_grows_negative()
        || !proto.has_model() || proto.is_model_unknown()
    {
        return None;
    }
    // Only the separate local [0,1], never the saved PC [2,5] or arguments.
    let local = proto.get_local_range().get_range(stack, 0)?;
    let pc = arch.default_return_addr.as_ref()?;
    if local.get_last() != 1 || pc.space.as_ref()?.get_index() != stack.get_index()
        || pc.offset != 2 || pc.size != 4 || proto.get_param_range().get_range(stack, 0).is_some()
        || proto.get_param_range().get_range(stack, 1).is_some()
    {
        return None;
    }
    let lm = fd.get_scope_local()?;
    if lm.database().find_overlap_matching(lm.scope_id(), addr, 2, |_| true).is_some() {
        return None;
    }
    if proto.has_store() {
        for i in 0..proto.num_params() {
            let param = proto.get_param(i)?;
            let at = param.get_address();
            if at.get_space()?.get_index() == stack.get_index() {
                let size = param.get_type()?.get_size();
                if at.get_offset() < 2 || size <= 0 || stack.get_highest().checked_sub(at.get_offset())? < (size - 1) as u64 {
                    return None;
                }
            }
        }
    }
    owner(fd, addr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::TypeOp;
    use crate::funcdata_spacebase::spacebase_tests::{build_fd, reg_addr};

    fn slot(fd: &Funcdata, offset: u64) -> Address {
        Address::new(fd.get_arch().manage().get_stack_space().unwrap().clone(), offset)
    }

    fn save(fd: &mut Funcdata, at: &Address) -> VarnodeId {
        let op = fd.new_op(1, reg_addr(fd, 0x800));
        fd.op_set_opcode(op, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
        let input = fd.new_constant(2, 7);
        fd.op_set_input(op, input, 0).unwrap();
        let output = fd.new_varnode_out(2, at, op).unwrap();
        fd.vbank_mut().get_mut(output).unwrap().mark_mapped_addr_tied();
        output
    }

    #[test]
    fn separate_lifetimes_do_not_name_each_other() {
        let mut fd = build_fd();
        fd.set_high_level();
        let at = slot(&fd, 0);
        let first = save(&mut fd, &at);
        let high = fd.vbank().get(first).unwrap().get_high().unwrap();
        assert_eq!(owner(&fd, &at), Some(high));
        save(&mut fd, &at);
        assert_eq!(owner(&fd, &at), None);
    }

    #[test]
    fn wrapping_storage_cannot_share_the_entry_word() {
        let mut fd = build_fd();
        fd.set_high_level();
        let at = slot(&fd, 0);
        save(&mut fd, &at);
        let end = slot(&fd, at.get_space().unwrap().get_highest());
        save(&mut fd, &end);
        assert_eq!(owner(&fd, &at), None);
    }

    #[test]
    fn caller_storage_and_inputs_are_not_save_slots() {
        for offset in [0, 2, 6] {
            let mut fd = build_fd();
            fd.set_high_level();
            let at = slot(&fd, offset);
            if offset == 0 {
                let v = fd.new_varnode(2, &at, None);
                let input = fd.set_input_varnode(v).unwrap();
                fd.vbank_mut().get_mut(input).unwrap().mark_mapped_addr_tied();
            }
            save(&mut fd, &at);
            assert_eq!(owner(&fd, &at), None);
        }
    }

    #[test]
    fn a_second_indexed_or_escaping_use_after_a_join_rejects_the_word() {
        let mut fd = build_fd();
        let a = fd.new_unique(2, None);
        let b = fd.new_unique(2, None);
        let join = fd.new_op(2, reg_addr(&fd, 0x800));
        fd.op_set_opcode(join, TypeOp::new(OpCode::CPUI_MULTIEQUAL, 0, "MULTIEQUAL"));
        fd.op_set_input(join, a, 0).unwrap();
        fd.op_set_input(join, b, 1).unwrap();
        let p = fd.new_unique_out(2, join).unwrap();
        let store = fd.new_op(3, reg_addr(&fd, 0x804));
        fd.op_set_opcode(store, TypeOp::new(OpCode::CPUI_STORE, 0, "STORE"));
        let space = fd.new_constant(8, 2);
        let word = fd.new_constant(2, 7);
        fd.op_set_input(store, space, 0).unwrap();
        fd.op_set_input(store, p, 1).unwrap();
        fd.op_set_input(store, word, 2).unwrap();
        assert_eq!(word_stores(&fd, a, 2), Some(()));
        assert_eq!(word_stores(&fd, a, 1), None);
        fd.op_set_input(store, p, 2).unwrap();
        assert_eq!(word_stores(&fd, a, 2), None);
        let wide = fd.new_constant(4, 7);
        fd.op_set_input(store, wide, 2).unwrap();
        assert_eq!(word_stores(&fd, a, 2), None);
        let word = fd.new_constant(2, 7);
        fd.op_set_input(store, word, 2).unwrap();
        let add = fd.new_op(2, reg_addr(&fd, 0x808));
        fd.op_set_opcode(add, TypeOp::new(OpCode::CPUI_INT_ADD, 0, "INT_ADD"));
        let index = fd.new_constant(2, 2);
        fd.op_set_input(add, p, 0).unwrap();
        fd.op_set_input(add, index, 1).unwrap();
        fd.new_unique_out(2, add).unwrap();
        assert_eq!(word_stores(&fd, a, 2), None);
        fd.op_set_opcode(add, TypeOp::new(OpCode::CPUI_LOAD, 0, "LOAD"));
        let space = fd.new_constant(8, 2);
        fd.op_set_input(add, space, 0).unwrap();
        fd.op_set_input(add, p, 1).unwrap();
        assert_eq!(word_stores(&fd, a, 2), Some(()));
        let other = fd.new_constant(8, 3);
        fd.op_set_input(add, other, 0).unwrap();
        assert_eq!(word_stores(&fd, a, 2), None);
    }
}
