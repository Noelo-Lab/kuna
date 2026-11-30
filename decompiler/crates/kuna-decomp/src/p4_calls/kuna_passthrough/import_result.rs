//! Forwarding a declared scalar import result under `passthrough`.

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use super::{preceding_call, result_definition};
use crate::context::{OpId, VarnodeId};
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use crate::p4_calls::coreaction_protos::indirect_target_slot;
use crate::p4_calls::kuna_bejoin::{stack_load, stack_offset};

/// The direct import entry or the literal external slot supplying this call.
fn exported_import_wrapper(data: &Funcdata, fc: &FuncCallSpecs) -> bool {
    let Some(loader) = data.get_arch().loader.as_ref() else { return false };
    let image = loader.borrow();
    if !image.is_elf_exported_function(data.get_address()) {
        return false;
    }
    let entry = fc.get_entry_address();
    if !entry.is_invalid() {
        return image.is_elf_import_entry(entry)
            || crate::p6_variables::kuna_calleepop::is_imported(data, entry);
    }
    indirect_target_slot(data, fc.get_op())
        .is_some_and(|(slot, _, _)| crate::p6_variables::kuna_calleepop::is_imported(data, &slot))
}

/// Does the call take one of the wrapper's own arguments, possibly through a move?
fn forwards_input(data: &Funcdata, mut vn: VarnodeId) -> bool {
    for _ in 0..8 {
        let Some(v) = data.vbank().get(vn) else {
            return false;
        };
        if v.is_input() {
            return data
                .get_func_proto()
                .possible_input_param(v.get_addr(), v.get_size());
        }
        let Some(o) = v.get_def().and_then(|id| data.obank().get(id)) else {
            return false;
        };
        if o.code() != OpCode::CPUI_COPY {
            return false;
        }
        let Some(input) = o.get_in(0) else {
            return false;
        };
        vn = input;
    }
    false
}

/// Before stack heritage a stack argument reads the outgoing slot, even
/// when the wrapper just copied its incoming parameter there.
fn forwards_stack_input(data: &Funcdata, call: OpId, value: VarnodeId) -> bool {
    let Some((space, dest)) = stack_load(data, value) else {
        return false;
    };
    let Some(stack) = data.get_arch().manage().get_stack_space() else {
        return false;
    };
    let Some(size) = data.vbank().get(value).map(|v| v.get_size()) else {
        return false;
    };
    let incoming = |off: i64| {
        data.get_func_proto().possible_input_param(
            &Address::new(stack.clone(), stack.wrap_offset(off as u64)),
            size,
        )
    };
    let Some(mut block) = data.obank().get(call).and_then(|o| o.get_parent()) else {
        return false;
    };
    let mut previous = data.op_previous_op(call);
    let mut source = None;
    // Include the flag calculations in a three-argument i386 PIC prologue.
    for _ in 0..128 {
        let Some(id) = previous else {
            let b = data.bblocks_ref().block(block);
            match b.size_in() {
                0 => return source.is_some(),
                1 => {
                    block = b.get_in(0);
                    previous = data.bb_op_tail(block);
                    continue;
                }
                _ => return false,
            }
        };
        let Some(o) = data.obank().get(id) else {
            return false;
        };
        if o.is_call() || o.code() == OpCode::CPUI_CALLOTHER {
            return false;
        }
        previous = data.op_previous_op(id);
        if o.code() != OpCode::CPUI_STORE {
            continue;
        }
        if o.get_in(0)
            .and_then(|v| data.vbank().get(v))
            .is_none_or(|v| v.get_offset() != space)
        {
            continue;
        }
        let Some(off) = o.get_in(1).and_then(|v| stack_offset(data, v)) else {
            return false;
        };
        let Some(value) = o.get_in(2) else {
            return false;
        };
        let Some(stored) = data.vbank().get(value) else {
            return false;
        };
        // After locating the outgoing copy, prove that its source still held
        // the incoming bytes. A wrapper can overwrite its own parameter slot.
        let watched = source.unwrap_or(dest);
        if off.saturating_add(i64::from(stored.get_size())) <= watched
            || watched.saturating_add(i64::from(size)) <= off
        {
            continue;
        }
        if source.is_some() || off != dest || stored.get_size() != size {
            return false;
        }
        let Some((src_space, src)) = stack_load(data, value) else { return false };
        if src_space != space || !incoming(src) {
            return false;
        }
        source = Some(src);
    }
    false
}

fn forwards_arguments(data: &Funcdata, fc: &FuncCallSpecs) -> bool {
    let proto = fc.proto();
    let Some(op) = data.obank().get(fc.get_op()) else {
        return false;
    };
    if data.get_override().is_format_call(op.get_addr()) {
        return false;
    }
    proto.num_params() == 0
        || (0..proto.num_params()).any(|i| {
            let Some(v) = op.get_in(i + 1) else {
                return false;
            };
            if forwards_input(data, v) {
                return true;
            }
            let on_stack = proto
                .get_param(i)
                .and_then(|p| p.get_address().get_space().cloned())
                .is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE);
            on_stack && forwards_stack_input(data, fc.get_op(), v)
        })
}

/// A one-call wrapper can hand back a declared scalar result without ever
/// naming the return register. Prefer any return its own code established.
pub(crate) fn recover_declared_result(
    data: &Funcdata,
    active: &mut crate::fspec::ParamActive,
    returns: &[OpId],
) {
    use crate::dtype::type_metatype::*;

    let [ret] = returns else { return };
    if !data.get_arch().pass_through
        || data.num_calls() != 1
        || data.get_func_proto().is_output_locked()
        || (0..active.get_num_trials()).any(|i| active.get_trial(i).is_active())
    {
        return;
    }
    let fc = data.get_call_specs(0);
    let proto = fc.proto();
    if !proto.is_output_locked() || proto.is_no_return() || proto.is_dotdotdot() {
        return;
    }
    let param = proto.get_output();
    if param.is_indirect_storage()
        || !param.get_type().is_some_and(|t| {
            matches!(
                t.get_metatype(),
                TYPE_INT | TYPE_UINT | TYPE_BOOL | TYPE_PTR | TYPE_FLOAT
            )
        })
    {
        return;
    }
    let addr = param.get_address();
    let call = fc.get_op();
    let Some(r) = data
        .obank()
        .get(*ret)
        .filter(|o| !o.is_dead() && o.get_halt_type() == 0)
    else {
        return;
    };
    if addr.get_space().is_none_or(|s| s.get_name() != "register") {
        return;
    }
    let Some(i) = (0..active.get_num_trials()).find(|&i| {
        let t = active.get_trial(i);
        !t.is_unref()
            && !t.is_definitely_not_used()
            && t.get_address() == &addr
            && t.get_size() == param.get_size()
            && r.get_in(t.get_slot())
                .and_then(|vn| result_definition(data, vn, false))
                == Some(call)
    }) else {
        return;
    };
    if !exported_import_wrapper(data, fc) || !forwards_arguments(data, fc) {
        return;
    }
    let writes_memory = |o: &crate::op::PcodeOp| {
        o.code() == OpCode::CPUI_STORE
            || o.get_out()
                .and_then(|v| data.vbank().get(v))
                .is_some_and(|v| v.is_persist() || v.is_volatile())
    };
    if preceding_call(data, *ret, writes_memory) == Some(call) {
        active.get_trial_mut(i).mark_active();
    }
}
