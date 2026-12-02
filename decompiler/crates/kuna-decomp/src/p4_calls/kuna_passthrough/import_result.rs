//! Forwarding a declared scalar import result under `passthrough`.

use kuna_base::address::Address;
use kuna_num::opcodes::OpCode;

use super::{preceding_call, result_definition, touched_after};
use crate::context::{OpId, VarnodeId};
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use crate::p4_calls::coreaction_protos::indirect_target_slot;
use crate::p4_calls::kuna_bejoin::stack_offset;

/// The direct import entry or the literal external slot supplying this call.
fn exported_import_wrapper(data: &Funcdata, fc: &FuncCallSpecs) -> bool {
    let Some(loader) = data.get_arch().loader.as_ref() else {
        return false;
    };
    let image = loader.borrow();
    if !image.is_elf_exported_function(data.get_address()) {
        return false;
    }
    let entry = fc.get_entry_address();
    if !entry.is_invalid() {
        return image.is_elf_import_entry(entry) || image.is_elf_import_slot(entry);
    }
    indirect_target_slot(data, fc.get_op())
        .is_some_and(|(slot, _, _)| image.is_elf_import_slot(&slot))
}

enum StackSource {
    Incoming,
    Stored(VarnodeId),
}

/// The last full-width store before the load, or an unchanged incoming slot.
/// Unknown aliases, partial writes and joins leave the source unproved.
fn stack_source(
    data: &Funcdata,
    load: OpId,
    size: i32,
    remaining: &mut usize,
) -> Option<StackSource> {
    let op = data.obank().get(load)?;
    let space = data.vbank().get(op.get_in(0)?)?.get_offset();
    let stack = data.get_arch().manage().get_stack_space()?;
    if space != stack.get_contain()?.get_index() as u64 {
        return None;
    }
    let offset = stack_offset(data, op.get_in(1)?)?;
    let mut block = op.get_parent()?;
    let mut previous = data.op_previous_op(load);
    while *remaining > 0 {
        *remaining -= 1;
        let Some(id) = previous else {
            let b = data.bblocks_ref().block(block);
            match b.size_in() {
                0 if b.is_entry_point() => {
                    let addr = Address::new(stack.clone(), stack.wrap_offset(offset as u64));
                    return data
                        .get_func_proto()
                        .possible_input_param(&addr, size)
                        .then_some(StackSource::Incoming);
                }
                1 => {
                    block = b.get_in(0);
                    previous = data.bb_op_tail(block);
                    continue;
                }
                _ => return None,
            }
        };
        let op = data.obank().get(id)?;
        if op.is_call() || op.code() == OpCode::CPUI_CALLOTHER {
            return None;
        }
        previous = data.op_previous_op(id);
        if op.code() != OpCode::CPUI_STORE || data.vbank().get(op.get_in(0)?)?.get_offset() != space
        {
            continue;
        }
        let off = stack_offset(data, op.get_in(1)?)?;
        let stored = op.get_in(2)?;
        let width = data.vbank().get(stored)?.get_size();
        if off.saturating_add(i64::from(width)) <= offset
            || offset.saturating_add(i64::from(size)) <= off
        {
            continue;
        }
        return (off == offset && width == size).then_some(StackSource::Stored(stored));
    }
    None
}

/// Follow value copies and reaching stack stores back to a wrapper input.
fn forwards_input(data: &Funcdata, mut value: VarnodeId) -> bool {
    // Include the flag calculations in a three-argument i386 PIC prologue.
    let mut remaining = 128;
    while remaining > 0 {
        remaining -= 1;
        let Some(v) = data.vbank().get(value) else {
            return false;
        };
        if v.is_input() {
            return data
                .get_func_proto()
                .possible_input_param(v.get_addr(), v.get_size());
        }
        let Some(def) = v.get_def() else { return false };
        let Some(op) = data.obank().get(def) else {
            return false;
        };
        match op.code() {
            OpCode::CPUI_COPY => {
                let Some(input) = op.get_in(0) else {
                    return false;
                };
                value = input;
            }
            OpCode::CPUI_LOAD => match stack_source(data, def, v.get_size(), &mut remaining) {
                Some(StackSource::Incoming) => return true,
                Some(StackSource::Stored(stored)) => value = stored,
                None => return false,
            },
            _ => return false,
        }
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
            forwards_input(data, v)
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

    if !data.get_arch().pass_through
        || !data.get_arch().pass_through_imports
        || data.num_calls() != 1
        || data.get_func_proto().is_output_locked()
        || (0..active.get_num_trials()).any(|i| active.get_trial(i).is_active())
    {
        return;
    }
    let fc = data.get_call_specs(0);
    let proto = fc.proto();
    if !proto.is_input_locked()
        || !proto.is_output_locked()
        || proto.is_no_return()
        || proto.is_dotdotdot()
    {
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
    let mut exits = returns.iter().copied().filter_map(|id| {
        let op = data.obank().get(id)?;
        (!op.is_dead() && op.get_halt_type() != crate::op::pcodeop_flags::noreturn)
            .then_some((id, op))
    });
    let Some((ret, r)) = exits.next() else { return };
    if r.get_halt_type() != 0 || exits.next().is_some() {
        return;
    }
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
    let stops_forwarding = |o: &crate::op::PcodeOp| {
        matches!(
            o.code(),
            OpCode::CPUI_STORE | OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCHIND
        ) || o
            .get_out()
            .and_then(|v| data.vbank().get(v))
            .is_some_and(|v| v.is_persist() || v.is_volatile())
    };
    if preceding_call(data, ret, stops_forwarding) == Some(call)
        && !touched_after(data, call, ret, &[(addr, param.get_size())])
    {
        active.get_trial_mut(i).mark_active();
    }
}
