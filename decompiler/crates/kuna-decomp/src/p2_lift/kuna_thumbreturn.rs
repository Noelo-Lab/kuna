//! Thumb can return through a general register holding the entry link register.
//! Prove that value on the reduced jump-table SSA before flow invents a call.

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::kuna_syscallregs::SyscallFamily;
use kuna_base::address::Address;
use kuna_base::error::KunaError;
use kuna_num::opcodes::OpCode;
use std::collections::BTreeSet;

/// Only the 16-bit ARM transfer with the interworking mask qualifies. Keep
/// explicit compiler-spec return storage and all other architectures unchanged.
pub(crate) fn saved_link(
    raw: &Funcdata,
    branch: OpId,
    partial: &Funcdata,
    input: VarnodeId,
    visited: &crate::flow::VisitedMap,
    pipeline: &mut crate::flow::JtPipelineFn<'_>,
    table: &crate::jumptable::JumpTable,
) -> Option<Address> {
    let arch = partial.get_arch();
    let jump = raw.obank().get(branch)?;
    if arch.syscall_regs_family != Some(SyscallFamily::Arm)
        || visited.get(jump.get_addr())?.size != 2
        || arch.default_return_addr.is_some()
        || table.is_override()
        || table.kuna_target_encoding() != Some((4, 0xffff_fffe))
    {
        return None;
    }
    let lr = arch.manage().register_lookup()?.probe_register("lr")?;
    let link = Address::new(lr.space.clone()?, lr.offset);
    if lr.size != 4 {
        return None;
    }
    let dest = partial.obank().get(partial.vbank().get(input)?.get_def()?)?;
    let bits = partial.vbank().get(dest.get_in(1)?)?;
    if dest.code() != OpCode::CPUI_INT_AND || !bits.is_constant() || bits.get_offset() != 0xffff_fffe {
        return None;
    }
    prove(partial, dest.get_in(0)?, &link)?;
    // The partial SSA accounts for explicit stores. Calls may additionally
    // mutate escaped slots through arguments that disappeared in the partial.
    if raw.obank().iter_dead().any(|id| raw.obank().get(id).is_some_and(|o|
        matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))) {
        private_stack(raw)?;
    }
    // Preserve which register carried the link before RETURN loses its
    // destination in prototype setup. The mask belongs to this transfer.
    let mask = raw.obank().get(raw.obank().dead_prev(branch)?)?;
    let source = raw.vbank().get(mask.get_in(0)?)?;
    if mask.get_addr() != jump.get_addr()
        || mask.code() != OpCode::CPUI_INT_AND
        || raw.vbank().get(mask.get_out()?)?.get_addr() != raw.vbank().get(jump.get_in(0)?)?.get_addr()
        || source.get_size() != 4
        || source.get_space().get_index() != lr.space.as_ref()?.get_index()
    {
        return None;
    }
    // The alignment mask can hide a changed instruction-set bit. Verify
    // the full register on a private clone, leaving the shared SSA intact.
    let seq = jump.get_seq_num();
    let check = raw.jumptable_partial(visited, &mut |copy, map| {
        let id = copy.obank().find_op(seq)
            .ok_or_else(|| KunaError::lowlevel("missing Thumb transfer in partial"))?;
        let full = copy.new_varnode(4, source.get_addr(), None);
        copy.op_set_input(id, full, 0)?;
        pipeline(copy, map)
    })?;
    let op = check.obank().get(check.obank().find_op(seq)?)?;
    if op.is_dead() || op.code() != OpCode::CPUI_BRANCHIND {
        return None;
    }
    prove(&check, op.get_in(0)?, &link)?;
    Some(source.get_addr().clone())
}

fn prove(fd: &Funcdata, input: VarnodeId, link: &Address) -> Option<()> {
    let mut pending = vec![input];
    let mut seen = BTreeSet::new();
    let mut found = false;
    // Loop-carried saves can refer back to the same phi. Check every incoming
    // definition once and require an actual entry value, even for a cycle.
    let mut budget = 128usize;
    while let Some(id) = pending.pop() {
        budget = budget.checked_sub(1)?;
        if !seen.insert(id) {
            continue;
        }
        let node = fd.vbank().get(id)?;
        if node.get_size() != 4 || node.is_volatile() {
            return None;
        }
        if node.is_input() {
            if node.get_addr() != link {
                return None;
            }
            found = true;
            continue;
        }
        let op = fd.obank().get(node.get_def()?)?;
        match op.code() {
            OpCode::CPUI_COPY => pending.push(op.get_in(0)?),
            OpCode::CPUI_MULTIEQUAL if op.num_input() > 0 && op.num_input() as usize <= budget => {
                for i in 0..op.num_input() {
                    pending.push(op.get_in(i)?);
                }
            }
            OpCode::CPUI_INDIRECT => {
                // A memory version at a call is not in itself a copy.
                // Only carry a private, aligned caller-frame word across an
                // ABI call. Never follow register clobbers or store effects.
                let stack = fd.get_arch().manage().get_stack_space()?;
                let offset = node.get_offset() as i32;
                let effect = fd.vbank().get(op.get_in(1)?)?;
                let call = crate::funcdata_varnode::op_iop_decode(effect.get_offset());
                if op.is_indirect_creation()
                    || node.get_space().get_index() != stack.get_index()
                    || offset >= 0 || offset % 4 != 0
                    || !matches!(fd.obank().get(call)?.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)
                {
                    return None;
                }
                fd.get_call_specs_index(call)?;
                pending.push(op.get_in(0)?);
            }
            _ => return None,
        }
    }
    found.then_some(())
}

/// The reduced pipeline may discard even a call argument pointing at the
/// saved word. Reject exposed frame addresses in the original lift, including
/// when the reduced target has already folded to the entry link. ARM uses
/// mult_addr as an instruction-local temporary for multiple transfers.
fn private_stack(raw: &Funcdata) -> Option<()> {
    let manage = raw.get_arch().manage();
    let regs = manage.register_lookup()?;
    let sp = regs.probe_register("sp")?;
    let mult = regs.probe_register("mult_addr")?;
    let registers = sp.space.as_ref()?.get_index();
    let unique = manage.get_unique_space()?.get_index();
    let stack = (registers, sp.offset);
    let mut temps = BTreeSet::new();
    let mut address = None;
    for (i, id) in raw.obank().iter_dead().enumerate() {
        if i >= 16384 {
            return None;
        }
        let op = raw.obank().get(id)?;
        if address != Some(op.get_addr()) {
            temps.clear();
            address = Some(op.get_addr());
        }
        let storage = |v| {
            let node = raw.vbank().get(v)?;
            Some((node.get_space().get_index(), node.get_offset()))
        };
        let mut derived = false;
        for slot in 0..op.num_input() {
            let key = storage(op.get_in(slot)?)?;
            if key != stack && !temps.contains(&key) {
                continue;
            }
            match op.code() {
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE if slot == 1 => (),
                OpCode::CPUI_COPY | OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => derived = true,
                _ => return None,
            }
        }
        if let Some(out) = op.get_out() {
            let key = storage(out)?;
            temps.remove(&key);
            if key == stack {
                derived.then_some(())?;
            } else if derived {
                if key.0 != unique && key != (registers, mult.offset) {
                    return None;
                }
                temps.insert(key);
            }
        }
    }
    Some(())
}

/// Do not offer the actual destination of every proven Thumb return as
/// a function result. Leave mixed exits and stated outputs alone.
pub(crate) fn drop_link(fd: &Funcdata, active: &mut crate::fspec::ParamActive, returns: &[OpId]) {
    if fd.kuna_thumb_links.is_empty() || fd.get_func_proto().is_output_locked() {
        return;
    }
    let mut carrier = None;
    for &id in returns {
        let Some(op) = fd.obank().get(id) else { return };
        if op.is_dead() || op.get_halt_type() != 0 {
            continue;
        }
        let Some((_, reg)) = fd.kuna_thumb_links.iter().find(|(site, _)| *site == id) else {
            return;
        };
        if carrier.replace(reg).is_some_and(|old| old != reg) {
            return;
        }
    }
    let Some(reg) = carrier else { return };
    for i in 0..active.get_num_trials() {
        let trial = active.get_trial(i);
        if trial.get_address() == reg && trial.get_size() == 4
            && !crate::p4_calls::kuna_voidret::forced(fd, reg, 4)
        {
            active.get_trial_mut(i).mark_inactive();
        }
    }
}
