//! A value computed from the result and left in the second result register does
//! not compete with the result.
//!
//! ```text
//!  L: mov  edx, eax        ; crc = crc & 1 ? crc >> 1 ^ 0xedb88320 : crc >> 1
//!     shr  eax, 1
//!     and  edx, 1
//!     neg  edx
//!     and  edx, 0xedb88320
//!     xor  eax, edx
//!     sub  ecx, 1
//!     jne  L
//!     ret
//! ```
//!
//! A RETURN reads every register a result may come back in, here EAX and EDX. The
//! use walk that scores EAX follows it through the mask into EDX and to that
//! RETURN, which upstream counts as another use, so neither register was returned
//! and dead-code removal then emptied the function.
//!
//! The use is let pass only when no register was accepted. A result found without
//! this help is the better one: in a loop that sums bytes into XMM0, the last byte
//! in EAX is what the sum was computed from.

use kuna_base::types::int4;

use crate::context::{OpId, VarnodeId};
use crate::expression::traverse_flags;
use crate::fspec::{ParamActive, ParamTrial};
use crate::funcdata::Funcdata;
use crate::funcdata_varnode::AncestorRealistic;
use crate::op::PcodeOp;
use crate::p4_calls::kuna_condexeret::CondExeRetry;

/// When no return trial is active, accept the first whose value is the result at
/// every live RETURN but for what it left in a later result register. The retry
/// pass of [`kuna_condexeret`](super::kuna_condexeret) judges its trials with
/// some inputs failing, and its verdict stands.
pub(crate) fn score(data: &mut Funcdata, active: &mut ParamActive, return_ops: &[OpId], maxancestor: int4) {
    if (0..active.get_num_trials()).any(|i| active.get_trial(i).is_active())
        || *active.cond_exe_retry() != CondExeRetry::Idle
    {
        return;
    }
    let live: Vec<OpId> = return_ops
        .iter()
        .copied()
        .filter(|&r| data.obank().get(r).is_some_and(|o| !o.is_dead() && o.get_halt_type() == 0))
        .collect();
    data.kuna_return_scratch = true;
    let found = (0..active.get_num_trials()).find(|&i| {
        !active.get_trial(i).is_definitely_not_used()
            && !live.is_empty()
            && live.iter().all(|&r| is_result(data, active.get_trial_mut(i), r, maxancestor))
    });
    data.kuna_return_scratch = false;
    if let Some(i) = found {
        active.get_trial_mut(i).mark_active();
    }
}

/// The two tests return recovery puts a trial to, at the RETURN `ret`.
fn is_result(data: &mut Funcdata, trial: &mut ParamTrial, ret: OpId, maxancestor: int4) -> bool {
    let slot = trial.get_slot();
    let Some(vn) = data.obank().get(ret).and_then(|o| o.get_in(slot)) else { return false };
    let (size, conditional, killed) = (trial.get_size(), trial.has_cond_exe_effect(), trial.is_killed_by_call());
    let (realistic, solid) = AncestorRealistic::new().execute(data, ret, slot, size, conditional, killed, false);
    (realistic || solid) && data.ancestor_op_use(maxancestor, vn, ret, trial, 0, 0)
}

/// Does the RETURN `ret`, whose `trial` is being scored, read `vn` only as another
/// value in a later result register? `flags` describe the path to `vn`; a register
/// that holds the scored value itself is still a use.
pub(crate) fn is_leftover(ret: &PcodeOp, trial: &ParamTrial, vn: VarnodeId, flags: u32) -> bool {
    flags & traverse_flags::actionalt != 0
        && (1..ret.num_input()).filter(|&slot| ret.get_in(slot) == Some(vn)).all(|slot| slot > trial.get_slot())
}
