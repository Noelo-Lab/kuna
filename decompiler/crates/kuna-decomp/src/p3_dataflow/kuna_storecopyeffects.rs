//! Preserve memory SSA when a STORE becomes a direct COPY. A previously
//! heritaged global needs covering INDIRECT effects before its new definition
//! can be attached; otherwise it must remain an explicit memory write.

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use kuna_base::address::Address;
use crate::varnode::varnode_flags;
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

/// The C exporter uses volatile views for untyped Carmel DATA. A declaration
/// must cover the entire access: the next word can belong to another object.
pub(crate) fn untyped_data(data: &Funcdata, addr: &Address, size: i32) -> bool {
    let arch = data.get_arch();
    arch.carmel_entry_word && addr.get_space().is_some_and(|space| space.get_name() == "DATA")
        && !arch.query_container_global(addr, size, &Address::new_invalid()).is_some_and(|o| o.is_type_locked())
}

/// Does `high` hold nothing but copies of the word at `at`, and joins of them? A read that the program
/// makes is an operation of its own, so these copies come from the merge: a loop around a store cuts
/// the join of the word. Kept apart they would print reads and writes that are not there.
pub(crate) fn copies_of_word(data: &Funcdata, high: crate::context::HighVariableId, at: &Address) -> bool {
    data.high_bank().get(high).is_some_and(|high| (0..high.num_instances()).all(|i| {
        let def = data.vbank().get(high.get_instance(i)).and_then(|v| v.get_def()).and_then(|id| data.obank().get(id));
        def.is_some_and(|op| op.code() == OpCode::CPUI_MULTIEQUAL || op.code() == OpCode::CPUI_COPY
            && op.get_in(0).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.get_addr() == at))
    }))
}

/// Does the program itself store to an untyped DATA word with `op`? Another side can change the word
/// between two stores of one value, so the second is not redundant. The copy before a return is not
/// the program's.
pub(crate) fn writes_word(data: &Funcdata, op: OpId) -> bool {
    data.obank().get(op).is_some_and(|op| op.code() == OpCode::CPUI_COPY && !op.is_return_copy()
        && op.get_out().is_some_and(|out| joins_word(data, out)))
}

/// Is `op` a copy or a join that only carries on the word that `vn` stores to? It keeps the word itself
/// as its input. With the stored value there, it would look like a store of its own.
pub(crate) fn carries_word(data: &Funcdata, op: OpId, vn: VarnodeId) -> bool {
    let Some(op) = data.obank().get(op).filter(|op| op.is_marker() || op.code() == OpCode::CPUI_COPY) else { return false };
    op.get_out().is_some_and(|out| joins_word(data, out)
        && data.vbank().get(out).zip(data.vbank().get(vn)).is_some_and(|(out, v)| out.get_addr() == v.get_addr()))
}

/// Is `out`, the result of a join, a word whose writes all stay by themselves? The value that the paths
/// stored must not replace the join: it would be stored once more where the paths meet.
pub(crate) fn joins_word(data: &Funcdata, out: VarnodeId) -> bool {
    data.vbank().get(out).is_some_and(|v| untyped_data(data, v.get_addr(), v.get_size()))
}

/// An annotation only names an address. Use the actual read's output for
/// width and type; never infer a read from a write or an unrelated userop.
pub(crate) fn read_value(data: &Funcdata, vn: VarnodeId) -> Option<&crate::varnode::Varnode> {
    let v = data.vbank().get(vn)?;
    if !v.is_annotation() {
        return Some(v);
    }
    if !v.is_volatile() {
        return None;
    }
    let op = data.obank().get(data.lone_descend(vn)?)?;
    if op.code() != OpCode::CPUI_CALLOTHER || op.get_in(1) != Some(vn) {
        return None;
    }
    let id = data.vbank().get(op.get_in(0)?)?;
    if !id.is_constant() || id.get_offset() != u64::from(crate::userop::BUILTIN_VOLATILE_READ) {
        return None;
    }
    data.vbank().get(op.get_out()?)
}

/// Heritage groups a direct long read with stores to either DATA word.
/// Keep the STORE so it cannot widen to a rewrite of both words.
pub(crate) fn overlaps_long_read(data: &Funcdata, addr: &Address) -> bool {
    let Some(space) = addr.get_space() else { return false };
    let lo = Address::new(space.clone(), addr.get_offset().saturating_sub(2));
    data.vbank().iter_loc_addr_range(&lo, &(addr + 2)).any(|vn| {
        read_value(data, vn).is_some_and(|v| v.get_size() == 4 && !v.has_no_descend())
    })
}

/// A known global range needs effects covering every byte of the new write.
/// Without them its existing readers and exit values still name the old SSA
/// version, and dead-code removal can discard the new COPY.
pub(crate) fn can_materialize(data: &Funcdata, store: OpId, addr: &Address, size: i32) -> bool {
    let Some(space) = addr.get_space() else { return false };
    if space.get_type() != spacetype::IPTR_PROCESSOR || data.heritage_pass(addr) < 0 {
        return true;
    }
    let op = data.obank().get(store).expect("storecopyeffects: store");
    if data.get_arch().query_global_properties(addr, size, op.get_addr()) & varnode_flags::persist == 0 {
        return true;
    }
    let mut covered = u128::from(addr.get_offset());
    let end = covered + size as u128;
    while covered < end {
        let mut next = covered;
        let mut prev = data.op_previous_op(store);
        while let Some(effect) = prev {
            let marker = data.obank().get(effect).expect("storecopyeffects: marker");
            if marker.code() != OpCode::CPUI_INDIRECT {
                break;
            }
            prev = data.op_previous_op(effect);
            let Some(iop) = marker.get_in(1).and_then(|id| data.vbank().get(id)) else { continue };
            if iop.get_space().get_type() != spacetype::IPTR_IOP
                || crate::funcdata_varnode::op_iop_decode(iop.get_offset()) != store
            {
                continue;
            }
            let Some(out) = marker.get_out().and_then(|id| data.vbank().get(id)) else { continue };
            let lo = u128::from(out.get_offset());
            let hi = lo + out.get_size() as u128;
            if out.get_space().get_index() == space.get_index() && lo <= covered && covered < hi {
                next = next.max(hi);
            }
        }
        if next == covered {
            return false;
        }
        covered = next;
    }
    true
}

pub(crate) fn collapse(data: &mut Funcdata, copy: OpId) {
    let mut effects = Vec::new();
    let mut prev = data.op_previous_op(copy);
    while let Some(op) = prev {
        let marker = data.obank().get(op).expect("storecopyeffects: marker");
        if marker.code() != OpCode::CPUI_INDIRECT {
            break;
        }
        prev = data.op_previous_op(op);
        let Some(iop) = marker.get_in(1).and_then(|id| data.vbank().get(id)) else {
            continue;
        };
        if iop.get_space().get_type() == spacetype::IPTR_IOP
            && crate::funcdata_varnode::op_iop_decode(iop.get_offset()) == copy
        {
            effects.push(op);
        }
    }
    for effect in effects {
        resolve(data, copy, effect);
    }
}

fn resolve(data: &mut Funcdata, copy: OpId, effect: OpId) {
    let written = data
        .obank()
        .get(copy)
        .expect("storecopyeffects: copy")
        .get_out()
        .unwrap();
    let marker = data.obank().get(effect).expect("storecopyeffects: effect");
    let out = marker.get_out().unwrap();
    let old = marker.get_in(0).unwrap();
    let w = data.vbank().get(written).unwrap();
    let v = data.vbank().get(out).unwrap();
    let overlap = w.characterize_overlap(v);
    if overlap == 0 {
        data.total_replace(out, old)
            .expect("storecopyeffects: disjoint effect");
        data.op_destroy(effect);
        return;
    }
    if overlap == 2 {
        data.op_uninsert(effect);
        data.op_set_input(effect, written, 0)
            .expect("storecopyeffects: exact input");
        data.op_remove_input(effect, 1);
        data.op_set_opcode(effect, crate::typeop::type_op_for(OpCode::CPUI_COPY));
        data.op_insert_after(effect, copy);
        return;
    }
    let big = w.get_space().is_big_endian();
    let wlo = w.get_offset();
    let vlo = v.get_offset();
    let ws = w.get_size();
    let vs = v.get_size();
    let start = u128::from(wlo).max(u128::from(vlo));
    let end = (u128::from(wlo) + ws as u128).min(u128::from(vlo) + vs as u128);
    let before = (start - u128::from(vlo)) as i32;
    let middle = (end - start) as i32;
    let after = vs - before - middle;
    let mut anchor = copy;
    let mut parts = Vec::new();
    if before != 0 {
        parts.push(slice(data, old, 0, before, big, &mut anchor));
    }
    parts.push(slice(
        data,
        written,
        (start - u128::from(wlo)) as i32,
        middle,
        big,
        &mut anchor,
    ));
    if after != 0 {
        parts.push(slice(data, old, vs - after, after, big, &mut anchor));
    }
    data.op_uninsert(effect);
    if parts.len() == 1 {
        data.op_remove_input(effect, 1);
        data.op_set_input(effect, parts[0], 0)
            .expect("storecopyeffects: slice input");
        data.op_set_opcode(effect, crate::typeop::type_op_for(OpCode::CPUI_COPY));
    } else {
        let mut joined = parts[0];
        for (index, &part) in parts.iter().enumerate().skip(1) {
            let last = index + 1 == parts.len();
            let op = if last {
                effect
            } else {
                let addr = data.obank().get(effect).unwrap().get_addr().clone();
                let op = data.new_op(2, addr);
                let size = data.vbank().get(joined).unwrap().get_size()
                    + data.vbank().get(part).unwrap().get_size();
                data.new_unique_out(size, op)
                    .expect("storecopyeffects: joined output");
                op
            };
            data.op_set_opcode(op, crate::typeop::type_op_for(OpCode::CPUI_PIECE));
            data.op_set_input(op, if big { joined } else { part }, 0)
                .expect("storecopyeffects: high piece");
            data.op_set_input(op, if big { part } else { joined }, 1)
                .expect("storecopyeffects: low piece");
            if !last {
                data.op_insert_after(op, anchor);
                anchor = op;
                joined = data.obank().get(op).unwrap().get_out().unwrap();
            }
        }
    }
    data.op_insert_after(effect, anchor);
}

fn slice(
    data: &mut Funcdata,
    vn: VarnodeId,
    offset: i32,
    size: i32,
    big: bool,
    anchor: &mut OpId,
) -> VarnodeId {
    let whole = data.vbank().get(vn).unwrap().get_size();
    if size == whole {
        return vn;
    }
    let trunc = if big { whole - offset - size } else { offset };
    let addr = data.obank().get(*anchor).unwrap().get_addr().clone();
    let op = data.new_op(2, addr);
    data.op_set_opcode(op, crate::typeop::type_op_for(OpCode::CPUI_SUBPIECE));
    let out = data
        .new_unique_out(size, op)
        .expect("storecopyeffects: sliced output");
    data.op_set_input(op, vn, 0)
        .expect("storecopyeffects: slice source");
    let count = data.new_constant(4, trunc as u64);
    data.op_set_input(op, count, 1)
        .expect("storecopyeffects: slice offset");
    data.op_insert_after(op, *anchor);
    *anchor = op;
    out
}

#[cfg(test)]
#[path = "kuna_storecopyeffects/tests.rs"]
mod tests;
