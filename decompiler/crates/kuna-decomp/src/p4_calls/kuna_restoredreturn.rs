//! (kuna) A register that a context restore gives back is not a value the
//! function computed for its caller.
//!
//! TriCore's `rslcx` reloads sixteen registers at once, the return registers D2,
//! D3 and A2 among them. The lift loads each one from the area the instruction
//! releases, and return recovery then took those loads for results:
//!
//! ```text
//!   isr:  bisr 5 ; ... ; rslcx ; rfe     ->  returned CONCAT44 of two loads
//!   f:    svlcx ; ... ; rslcx ; mov d2,d4 ; ret   ->  returned D3 beside D2
//! ```
//!
//! A restored register holds what it held when the context was saved. Where no write
//! of the function's own can reach a save, that is what the caller left in it.
//! [`drop_unwritten`] removes such a trial in the first scoring pass, while the
//! function's own writes are still there.
//!
//! A result the function set before it saved the context is still its result:
//! `mul %e2,%d4,%d5 ; svlcx ; ... ; rslcx ; ret` returns eight bytes. The high half
//! of a pair may also be a scratch register, though. It stays only where a write
//! that reaches the save covers the low half too, or left a value nothing reads.
//!
//! At an exception return the value belongs to the interrupted code, and
//! [`drop_restored`] makes every restored register inactive.
//!
//! The same reload is no argument setup for a call that follows ([`restored_argument`]).
//! `_sync_on_halt` ends in `ldlcx ; dsync ; isync ; j _sync_on_halt_end` and passed all
//! eight argument registers to a function that reads none.
//!
//! A register that the function writes after the restore is never one of these,
//! nor is a handler's own D2, which answers a system call.

use std::collections::HashSet;

use kuna_base::address::Address;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::fspec::ParamActive;
use crate::funcdata::Funcdata;

/// User ops of the instructions that reload a whole context.
pub const RESTORE_USEROP_NAMES: &[&[u8]] = &[b"restoreLowerContext", b"load_lower_context", b"load_upper_context"];

/// User ops of the instructions that save a whole context.
pub const SAVE_USEROP_NAMES: &[&[u8]] = &[b"saveLowerContext", b"store_lower_context", b"store_upper_context"];

/// User ops that mark a return to interrupted code.
pub const EXCEPTION_USEROP_NAMES: &[&[u8]] = &[b"returnFromException"];

/// Runs after the first pass of `ActionReturnRecovery` is scored. A trial that is
/// inactive then may still become active in a later pass, so it goes as well.
pub fn drop_unwritten(data: &Funcdata, active: &mut ParamActive, return_ops: &[OpId]) {
    if active.get_num_passes() != 0 || data.get_arch().context_restore_userops.is_empty() {
        return;
    }
    let rets = live(data, return_ops);
    for i in 0..active.get_num_trials() {
        let t = active.get_trial(i);
        let high = beside_another(active, i);
        if restored_at_all(data, &rets, t.get_slot()) && !written_before_save(data, t.get_address(), t.get_size(), high) {
            active.get_trial_mut(i).mark_no_use();
        }
    }
}

/// Can a write of the range reach an instruction that saves a context? The
/// restoring instructions' own writes do not count, nor do the ops that carry a
/// register past a call or a join. For the high half of a pair, only a write that
/// also covers the low half counts, or one whose value nothing reads.
fn written_before_save(data: &Funcdata, addr: &Address, size: i32, high: bool) -> bool {
    let at = |op: OpId| data.obank().get(op).and_then(|o| Some((o.get_parent()?, o.get_seq_num().get_order())));
    let saves: Vec<_> = data
        .obank()
        .iter_code(OpCode::CPUI_CALLOTHER)
        .filter(|&op| is_userop(data, op, &data.get_arch().context_save_userops))
        .filter_map(at)
        .collect();
    let writes = |op: OpId| {
        data.obank()
            .get(op)
            .filter(|o| o.code() != OpCode::CPUI_MULTIEQUAL && (o.code() != OpCode::CPUI_INDIRECT || o.is_indirect_creation()))
            .and_then(|o| data.vbank().get(o.get_out()?))
            .is_some_and(|v| {
                crate::kuna_x64syscall::overlaps(v.get_addr(), v.get_size(), addr, size)
                    && (!high || v.get_addr().get_offset() < addr.get_offset() || unread(data, v))
            })
            && !beside(data, op, &data.get_arch().context_restore_userops)
    };
    let graph = data.bblocks_ref();
    let mut seen = HashSet::new();
    let mut todo = Vec::new();
    for (block, order) in data.obank().iter_alive().filter(|&op| writes(op)).filter_map(at) {
        if saves.iter().any(|&(b, o)| b == block && o > order) {
            return true;
        }
        todo.push(block);
    }
    while let Some(block) = todo.pop() {
        let b = graph.block(block);
        for next in (0..b.size_out()).map(|i| b.get_out(i)) {
            if seen.insert(next) {
                if saves.iter().any(|&(b, _)| b == next) {
                    return true;
                }
                todo.push(next);
            }
        }
    }
    false
}

/// Is `v` read by nothing but joins and calls it is carried past?
fn unread(data: &Funcdata, v: &crate::varnode::Varnode) -> bool {
    let mut todo: Vec<OpId> = v.descend_iter().collect();
    let mut seen = HashSet::new();
    while let Some(op) = todo.pop() {
        let Some(o) = data.obank().get(op) else { continue };
        if !matches!(o.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT) {
            return false;
        }
        if seen.insert(op) {
            todo.extend(o.get_out().and_then(|out| data.vbank().get(out)).into_iter().flat_map(|v| v.descend_iter()));
        }
    }
    true
}

fn live(data: &Funcdata, return_ops: &[OpId]) -> Vec<OpId> {
    return_ops
        .iter()
        .copied()
        .filter(|&r| data.obank().get(r).is_some_and(|o| !o.is_dead() && o.get_halt_type() == 0))
        .collect()
}

fn restored_at_all(data: &Funcdata, rets: &[OpId], slot: i32) -> bool {
    !rets.is_empty()
        && rets
            .iter()
            .all(|&r| data.obank().get(r).and_then(|o| o.get_in(slot)).is_some_and(|vn| is_restored(data, vn)))
}

/// Is `vn`, which the call to `entry` finds in `[addr, addr+size)`, there only because an
/// instruction reloaded the whole context? It is an argument all the same where the
/// callee's body reads it, or where the function set it before the save.
pub fn restored_argument(data: &Funcdata, entry: &Address, vn: VarnodeId, addr: &Address, size: i32) -> bool {
    !data.get_arch().context_restore_userops.is_empty()
        && is_restored(data, vn)
        && !crate::kuna_entryreads::body_reads(data, entry, addr, size, false)
        && !written_before_save(data, addr, size, false)
}

/// Runs once `ActionReturnRecovery` has scored every trial for the last time.
pub fn drop_restored(data: &Funcdata, active: &mut ParamActive, return_ops: &[OpId]) {
    let arch = data.get_arch();
    if arch.context_restore_userops.is_empty() {
        return;
    }
    let rets = live(data, return_ops);
    if !rets.iter().all(|&r| beside(data, r, &arch.exception_return_userops)) {
        return;
    }
    for i in 0..active.get_num_trials() {
        if !active.get_trial(i).is_active() {
            continue;
        }
        if restored_at_all(data, &rets, active.get_trial(i).get_slot()) {
            active.get_trial_mut(i).mark_inactive();
        }
    }
}

/// Is there another trial in the storage just below trial `i`'s?
fn beside_another(active: &ParamActive, i: i32) -> bool {
    let own = active.get_trial(i).get_address();
    (0..active.get_num_trials()).filter(|&j| j != i).map(|j| active.get_trial(j)).any(|t| {
        t.get_address().get_space().map(|s| s.get_index()) == own.get_space().map(|s| s.get_index())
            && t.get_address().get_offset() + t.get_size() as u64 == own.get_offset()
    })
}

/// Does every value `vn` merges come straight from a restoring instruction?
fn is_restored(data: &Funcdata, vn: VarnodeId) -> bool {
    crate::kuna_retcallhalf::roots(data, vn).is_some_and(|roots| {
        !roots.is_empty()
            && roots.into_iter().all(|root| {
                let def = data.vbank().get(root).and_then(|v| v.get_def());
                def.is_some_and(|d| {
                    data.obank().get(d).is_some_and(|o| matches!(o.code(), OpCode::CPUI_LOAD | OpCode::CPUI_COPY))
                        && beside(data, d, &data.get_arch().context_restore_userops)
                })
            })
    })
}

/// Does the instruction of `op` also hold a user op of `ids`?
fn beside(data: &Funcdata, op: OpId, ids: &[u32]) -> bool {
    let Some(at) = data.obank().get(op).map(|o| o.get_addr().clone()) else { return false };
    data.obank().iter_at(&at).any(|(_, id)| is_userop(data, id, ids))
}

fn is_userop(data: &Funcdata, op: OpId, ids: &[u32]) -> bool {
    data.obank().get(op).is_some_and(|o| {
        o.code() == OpCode::CPUI_CALLOTHER
            && o.get_in(0)
                .and_then(|v| data.vbank().get(v))
                .is_some_and(|v| u32::try_from(v.get_offset()).is_ok_and(|n| ids.contains(&n)))
    })
}
