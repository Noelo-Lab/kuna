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
//! The same reload is no argument setup for a call that follows ([`reloaded_argument`]).
//! `_sync_on_halt` ends in `ldlcx ; dsync ; isync ; j _sync_on_halt_end` and passed all
//! eight argument registers to a function that reads none.
//!
//! A register that the function writes after the restore is never one of these,
//! nor is a handler's own D2, which answers a system call.

use std::collections::HashSet;

use kuna_base::address::Address;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::fspec::{FuncCallSpecs, ParamActive};
use crate::funcdata::Funcdata;

/// The user op that reloads the lower context from the area last saved, and the one that
/// saves it there. The argument and return registers are all in the lower context, so the
/// instructions for the upper one do not matter here.
pub const RESTORE_USEROP_NAMES: &[&[u8]] = &[b"restoreLowerContext"];
pub const SAVE_USEROP_NAMES: &[&[u8]] = &[b"saveLowerContext"];

/// The same for an area that the instruction names.
pub const LOAD_USEROP_NAMES: &[&[u8]] = &[b"load_lower_context"];
pub const STORE_USEROP_NAMES: &[&[u8]] = &[b"store_lower_context"];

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
        let Some(saves) = restored_at_all(data, &rets, t.get_slot()) else { continue };
        if !written_before_save(data, saves, t.get_address(), t.get_size(), high) {
            active.get_trial_mut(i).mark_no_use();
        }
    }
}

/// Can a write of the range reach one of the instructions `saves`? The
/// restoring instructions' own writes do not count, nor do the ops that carry a
/// register past a call or a join. For the high half of a pair, only a write that
/// also covers the low half counts, or one whose value nothing reads.
fn written_before_save(data: &Funcdata, saves: &[u32], addr: &Address, size: i32, high: bool) -> bool {
    let at = |op: OpId| data.obank().get(op).and_then(|o| Some((o.get_parent()?, o.get_seq_num().get_order())));
    let saves: Vec<_> = data
        .obank()
        .iter_code(OpCode::CPUI_CALLOTHER)
        .filter(|&op| is_userop(data, op, saves))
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
            && !beside(data, op, &data.get_arch().context_load_userops)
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

/// The instructions that saved what every RETURN reads in `slot`, where all of them read a
/// register that a context instruction reloaded.
fn restored_at_all<'a>(data: &'a Funcdata, rets: &[OpId], slot: i32) -> Option<&'a [u32]> {
    let mut found = None;
    for &r in rets {
        let saves = restored(data, data.obank().get(r)?.get_in(slot)?)?;
        if found.is_some_and(|f: &[u32]| f != saves) {
            return None;
        }
        found = Some(saves);
    }
    found
}

/// What a call finds in a register that a context instruction reloaded.
pub enum Reloaded {
    /// Something the function set, or that the callee may well read: score it as usual.
    Value,
    /// What the function's own caller left there, and nothing says whether the callee takes
    /// it. It counts for no more than an incoming register the function never touched.
    Incoming,
    /// The callee's body, followed on every path, neither reads the register nor leaves it
    /// to other code.
    Untaken,
}

/// Score `vn`, which `call` finds in `[addr, addr+size)`.
pub fn reloaded_argument(data: &Funcdata, call: &FuncCallSpecs, vn: VarnodeId, addr: &Address, size: i32) -> Reloaded {
    let arch = data.get_arch();
    if arch.context_restore_userops.is_empty() {
        return Reloaded::Value;
    }
    let Some(saves) = restored(data, vn) else { return Reloaded::Value };
    if written_before_save(data, saves, addr, size, false) {
        return Reloaded::Value;
    }
    let entry = call.get_entry_address();
    if !entry.is_invalid() {
        if crate::p4_calls::kuna_passthrough::callee_never_reads(data, call, addr, size) {
            return Reloaded::Untaken;
        }
        if crate::kuna_entryreads::callee_takes(data, entry, addr, size, false) {
            return Reloaded::Value;
        }
    }
    Reloaded::Incoming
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
        if restored_at_all(data, &rets, active.get_trial(i).get_slot()).is_some() {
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

/// The user ops that save what `vn` holds, where every value it merges comes straight from
/// one kind of reloading instruction. A load from a named area counts only in a function
/// that also stores one: without that, the area holds data of someone else's making.
fn restored(data: &Funcdata, vn: VarnodeId) -> Option<&[u32]> {
    let arch = data.get_arch();
    let roots = crate::kuna_retcallhalf::roots(data, vn).filter(|r| !r.is_empty())?;
    let from = |ids: &[u32]| {
        roots.iter().all(|&root| {
            data.vbank().get(root).and_then(|v| v.get_def()).is_some_and(|d| {
                data.obank().get(d).is_some_and(|o| matches!(o.code(), OpCode::CPUI_LOAD | OpCode::CPUI_COPY))
                    && beside(data, d, ids)
            })
        })
    };
    if from(&arch.context_restore_userops) {
        return Some(&arch.context_save_userops);
    }
    let stores = || {
        data.obank().iter_code(OpCode::CPUI_CALLOTHER).any(|op| is_userop(data, op, &arch.context_store_userops))
    };
    (from(&arch.context_load_userops) && stores()).then_some(&arch.context_store_userops[..])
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
