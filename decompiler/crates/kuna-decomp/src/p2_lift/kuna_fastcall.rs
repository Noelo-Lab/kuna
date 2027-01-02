//! (kuna) Calls that save no context: TriCore `FCALL`, `FCALLA` and `FCALLI`.
//!
//! `CALL` saves D8-D15 and A10-A15 and `RET` restores them. `FCALL` only pushes A11,
//! and `FRET` pops it: the callee runs on the caller's registers, and what it writes
//! stays written. A compiler calls blocks it moved out of a function this way.
//!
//! - A callee that always ends in `FRET` is part of the caller and is inlined.
//! - Any other fast call takes the [`MODEL`] prototype of the compiler spec: no data
//!   register is known after it, unless the callee's own body shows it is not written.
use crate::context::OpId;
use crate::funcdata::Funcdata;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

/// The prototype of a fast call. A compiler spec without it has no fast calls.
pub(crate) const MODEL: &str = "__fcall";

/// The longest callee inlined, in raw p-code operations.
const MAX_OPS: usize = 512;

/// How deep fast calls inside inlined callees are themselves inlined.
pub(crate) const MAX_DEPTH: usize = 4;

fn holds(fd: &Funcdata, op: OpId, slot: kuna_base::types::int4, register: &VarnodeData) -> bool {
    fd.obank().get(op).and_then(|op| op.get_in(slot)).and_then(|vn| fd.vbank().get(vn)).is_some_and(|vn| {
        vn.get_offset() == register.offset
            && vn.get_size() == register.size as kuna_base::types::int4
            && register.space.as_ref().is_some_and(|space| space.get_index() == vn.get_space().get_index())
    })
}

/// The raw operations of the instruction that holds `op`, before it.
fn earlier(fd: &Funcdata, op: OpId) -> impl Iterator<Item = OpId> + '_ {
    let at = fd.obank().get(op).map(|op| op.get_addr().clone());
    std::iter::successors(fd.obank().dead_prev(op), |&op| fd.obank().dead_prev(op))
        .take_while(move |&op| fd.obank().get(op).map(|op| op.get_addr()) == at.as_ref())
}

/// Whether the call `op` of a raw flow pushes the return address register itself, as
/// `FCALL` does and `CALL` does not.
pub(crate) fn is_fast_call(fd: &Funcdata, op: OpId) -> bool {
    let arch = fd.get_arch();
    let (Some(_), Some(link)) = (arch.fast_call_fp.as_ref(), arch.default_return_addr.as_ref()) else { return false };
    earlier(fd, op).any(|op| {
        fd.obank().get(op).is_some_and(|op| op.code() == OpCode::CPUI_STORE) && holds(fd, op, 2, link)
    })
}

/// Whether the raw flow `callee` is a block its fast callers can take in: it returns,
/// and only through `FRET`, which loads the return address register.
pub(crate) fn returns_fast(callee: &Funcdata) -> bool {
    let Some(link) = callee.get_arch().default_return_addr.as_ref() else { return false };
    let mut returns = 0;
    for (count, id) in callee.obank().iter_dead().enumerate() {
        let op = callee.obank().get(id).expect("returns_fast: stale op");
        if count == MAX_OPS || op.get_halt_type() != 0 {
            return false;
        }
        match op.code() {
            // A nested fast call that could not be expanded (for example a
            // cycle) must not get another inline attempt in the outer flow.
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCHIND => return false,
            OpCode::CPUI_RETURN => {
                let pops = earlier(callee, id).any(|id| {
                    let op = callee.obank().get(id).expect("returns_fast: stale op");
                    op.code() == OpCode::CPUI_LOAD
                        && op.get_out().and_then(|out| callee.vbank().get(out)).is_some_and(|out| {
                            out.get_offset() == link.offset
                                && link.space.as_ref().is_some_and(|space| space.get_index() == out.get_space().get_index())
                        })
                });
                if !pops {
                    return false;
                }
                returns += 1;
            }
            _ => {}
        }
    }
    returns != 0
}
