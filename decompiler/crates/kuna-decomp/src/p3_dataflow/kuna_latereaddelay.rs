//! A register argument or a local found after dead-code removal began takes its
//! real reaching write: the function is decompiled again with dead code in that
//! space held back until the pass that found the read.
//!
//! Upstream's `bumpDeadcodeDelay` handles a read heritaged after removal ran
//! by installing `delay + 1` for the space and restarting, once: every later
//! bump is suppressed. `ActionActiveParam` can fill an argument hole two passes
//! after the move that fed it died. One example is `xmm0` below an unknown
//! callee's `xmm1`, after copy propagation left `movapd %xmm5,%xmm0` or a
//! call's widened result unread. The one bump does not reach that far, so the
//! read is linked past the removed write to whatever wrote the register
//! before it: the caller's own `xmm0`, or an earlier call's result.
//!
//! Here a late read that is an input of a call, in a register space, raises
//! the installed delay to the pass that found it and restarts. So does a late
//! read of a slot in the function's own stack frame, if removal took a write of it
//! ([`written_frame_bytes`]): where it did not, a restart would only change the order
//! in which the rules run. A slot of the caller holds
//! a value nothing in the function had to write, and is left alone. The delay only
//! grows and is capped at [`MAX_DELAY`], so the restarts end.
//!
//! A load through a pointer that is itself loaded from the frame resolves one
//! pass after that pointer, so `**q` with `q = &p; p = &x` reads `x` when its
//! write would be long gone, and each further pointer costs one more pass. After
//! upstream's one bump no more restarts are needed there: in the restarted run,
//! removal in the stack waits while a load of an exact frame address is unresolved
//! ([`pending_frame_loads`]) and a write it may read could be removed. Such a load
//! resolves in the next rule pass, and one that does not is waited for only once. A function without a late read does not
//! wait: dead writes kept longer there would be printed.
//!
//! Writes that removal would have taken stay in the IR longer under a raised
//! delay. A range revisited in a later pass is sized by its live pieces
//! ([`live_width`]), so a dead write wider than them does not stop the range
//! from being refined and remove the markers an earlier pass placed there.
//!
//! The dead uses kept also stop a call's guard from being narrowed, and a
//! revisited range with no new bytes can then remove a call's guard with
//! nothing to replace it ([`guards_a_call`]). The function is restarted with
//! upstream's one bump and raises no delay again.

use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// The latest heritage pass a raise waits for.
pub(crate) const MAX_DELAY: int4 = 6;

/// The dead-code delay to install for `vn`, a read of `spc` first heritaged at
/// `pass` after dead code was removed under the installed delay `current`.
/// Returns `None` when the read is neither a call's argument in a register space
/// nor a local's stack slot of which a write was `removed`, or when the delay cannot
/// grow.
pub(crate) fn raised_delay(
    fd: &Funcdata,
    spc: &AddrSpace,
    vn: VarnodeId,
    current: int4,
    pass: int4,
    removed: &FrameBytes,
) -> Option<int4> {
    if pass <= current || pass > MAX_DELAY {
        return None;
    }
    let v = fd.vbank().get(vn)?;
    if is_frame(fd, spc) {
        return (is_local(spc, v.get_offset()) && removed.overlaps(v.get_offset(), v.get_size())).then_some(pass);
    }
    if spc.get_type() != spacetype::IPTR_PROCESSOR {
        return None;
    }
    v.descend_iter().any(|op| fd.obank().get(op).is_some_and(|o| o.is_call())).then_some(pass)
}

fn last_byte(offset: u64, size: int4) -> u64 {
    offset.saturating_add(size.max(1) as u64 - 1)
}

/// Runs of frame bytes, `[first, last]` in stack offsets, in order and apart.
#[derive(Debug, Default)]
pub(super) struct FrameBytes(Vec<(u64, u64)>);

impl FrameBytes {
    pub(super) fn add(&mut self, offset: u64, size: int4) {
        let (mut first, mut last) = (offset, last_byte(offset, size));
        let from = self.0.partition_point(|&(_, end)| end < first);
        let to = from + self.0[from..].partition_point(|&(start, _)| start <= last);
        for &(start, end) in &self.0[from..to] {
            (first, last) = (first.min(start), last.max(end));
        }
        self.0.splice(from..to, [(first, last)]);
    }

    fn overlaps(&self, offset: u64, size: int4) -> bool {
        let at = self.0.partition_point(|&(_, end)| end < offset);
        self.0.get(at).is_some_and(|&(start, _)| start <= last_byte(offset, size))
    }
}

/// The bytes of the function's own frame that `op` writes. A marker and a read of part
/// of a wider value of the slot, which heritage makes a SUBPIECE, write nothing.
pub(crate) fn written_frame_bytes(fd: &Funcdata, op: OpId) -> Option<(u64, int4)> {
    let op = fd.obank().get(op).filter(|op| !op.is_marker())?;
    let out = fd.vbank().get(op.get_out()?)?;
    let (stack, offset, size) = (out.get_space(), out.get_offset(), out.get_size());
    if !is_frame(fd, stack) || !is_local(stack, offset) {
        return None;
    }
    let whole = op.get_in(0).and_then(|vn| fd.vbank().get(vn));
    let partial_read = op.code() == OpCode::CPUI_SUBPIECE
        && whole.is_some_and(|whole| {
            Rc::ptr_eq(whole.get_space(), stack)
                && offset.wrapping_sub(whole.get_offset()).saturating_add(size as u64) <= whole.get_size() as u64
        });
    (!partial_read).then_some((offset, size))
}

/// Is `spc` the processor's stack, not some other space with a base register?
fn is_frame(fd: &Funcdata, spc: &AddrSpace) -> bool {
    fd.get_arch().manage().get_stack_space().is_some_and(|stack| stack.get_index() == spc.get_index())
}

/// Is `offset` on the side of the incoming stack pointer that the function's own
/// frame grows to? Offset 0 is where the caller's part ends: the return address
/// or the caller's last word of a stack that grows down, and of one that grows up
/// the first word the function may use.
fn is_local(stack: &AddrSpace, offset: u64) -> bool {
    (offset > stack.get_highest() / 2) == stack.stack_grows_negative()
}

/// The unresolved LOADs whose pointer is the incoming stack pointer plus
/// constants, through copies, and for which removal in the stack has to wait.
///
/// There is nothing to wait for when removal keeps every write of the slot anyway,
/// unless a STORE in the frame has yet to become a write, or the loaded value is
/// the address of one more LOAD, whose own slot is not known yet.
pub(super) fn pending_frame_loads(fd: &Funcdata) -> Vec<OpId> {
    let Some(stack) = fd.get_arch().manage().get_stack_space() else { return Vec::new() };
    let loads: Vec<(OpId, u64)> = frame_accesses(fd, stack, OpCode::CPUI_LOAD).collect();
    if loads.is_empty() || frame_accesses(fd, stack, OpCode::CPUI_STORE).next().is_some() {
        return loads.into_iter().map(|(load, _)| load).collect();
    }
    let needed = |&(load, offset): &(OpId, u64)| {
        let Some(value) = fd.obank().get(load).and_then(|op| op.get_out()) else { return false };
        let size = fd.vbank().get(value).map_or(0, |v| v.get_size());
        may_lose_write(fd, stack, offset, size) || is_load_address(fd, value)
    };
    loads.into_iter().filter(needed).map(|(load, _)| load).collect()
}

/// The unresolved `code` ops, LOAD or STORE, at an exact frame address, with its
/// stack offset.
fn frame_accesses<'a>(
    fd: &'a Funcdata,
    stack: &'a Rc<AddrSpace>,
    code: OpCode,
) -> impl Iterator<Item = (OpId, u64)> + 'a {
    let memory = stack.get_contain().map(|memory| memory.get_index() as u64);
    fd.obank().iter_code(code).filter_map(move |id| {
        let op = fd.obank().get(id).filter(|op| !op.is_dead())?;
        // The op names its space by the index in the space manager.
        let space = fd.vbank().get(op.get_in(0)?)?.get_offset();
        (Some(space) == memory).then_some(())?;
        Some((id, frame_address(fd, op.get_in(1)?, stack)?))
    })
}

/// May dead-code removal take a write of these bytes? Also when none is known and
/// the slot is the function's own; the caller wrote the others.
fn may_lose_write(fd: &Funcdata, stack: &Rc<AddrSpace>, offset: u64, size: int4) -> bool {
    let mut written = false;
    for vn in fd.vbank().iter_loc_space(stack) {
        let Some(value) = fd.vbank().get(vn) else { continue };
        let Some((first, width)) = value.get_def().and_then(|def| written_frame_bytes(fd, def)) else { continue };
        if first > last_byte(offset, size) || offset > last_byte(first, width) {
            continue;
        }
        if !value.is_auto_live() {
            return true;
        }
        written = true;
    }
    !written && is_local(stack, offset)
}

/// Does `value`, plus constants and through copies and merges, address a LOAD?
fn is_load_address(fd: &Funcdata, value: VarnodeId) -> bool {
    // The values followed. Past them the answer is yes, which only waits.
    const MAX_VALUES: usize = 64;
    let mut seen = vec![value];
    let mut next = 0;
    while let Some(&vn) = seen.get(next) {
        next += 1;
        let Some(value) = fd.vbank().get(vn) else { continue };
        for id in value.descend_iter() {
            let Some(op) = fd.obank().get(id) else { continue };
            match op.code() {
                OpCode::CPUI_LOAD => return true,
                OpCode::CPUI_COPY
                | OpCode::CPUI_INT_ADD
                | OpCode::CPUI_PTRADD
                | OpCode::CPUI_PTRSUB
                | OpCode::CPUI_MULTIEQUAL
                | OpCode::CPUI_INDIRECT
                | OpCode::CPUI_STORE => {}
                _ => continue,
            }
            // A value stored may be loaded again as an address.
            if op.code() == OpCode::CPUI_STORE && op.get_in(2) == Some(vn) || seen.len() > MAX_VALUES {
                return true;
            }
            if let Some(out) = op.get_out().filter(|out| !seen.contains(out)) {
                seen.push(out);
            }
        }
    }
    false
}

/// The stack offset of a pointer that is the incoming stack pointer plus constants.
fn frame_address(fd: &Funcdata, mut vn: VarnodeId, stack: &Rc<AddrSpace>) -> Option<u64> {
    let mut offset = 0u64;
    // The longest chain of copies and steps followed.
    for _ in 0..32 {
        let value = fd.vbank().get(vn)?;
        if value.is_input() {
            let space = fd.get_arch().manage().get_space_by_spacebase(value.get_addr(), value.get_size())?;
            let bytes = AddrSpace::address_to_byte(offset, stack.get_word_size());
            return (value.is_spacebase() && Rc::ptr_eq(&space, stack)).then(|| stack.wrap_offset(bytes));
        }
        let op = fd.obank().get(value.get_def()?)?;
        if op.code() != OpCode::CPUI_COPY {
            let step = fd.vbank().get(op.get_in(1)?).filter(|step| step.is_constant())?;
            if !matches!(op.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB) {
                return None;
            }
            offset = offset.wrapping_add(step.get_offset());
        }
        vn = op.get_in(0)?;
    }
    None
}

/// Did [`raised_delay`] install `delay` for `spc`? Upstream's one bump installs
/// the space's default plus one, and a raise only follows that bump.
pub(crate) fn raised(spc: &AddrSpace, delay: int4) -> bool {
    delay > spc.get_deadcode_delay() + 1
}

/// Is one of `markers` an INDIRECT guarding a live call?
pub(crate) fn guards_a_call(fd: &Funcdata, markers: &[VarnodeId]) -> bool {
    markers.iter().any(|&vn| {
        let Some(op) = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
            return false;
        };
        let Some(iop) = op.get_in(1).and_then(|i| fd.vbank().get(i)) else { return false };
        if op.code() != OpCode::CPUI_INDIRECT || iop.get_space().get_type() != spacetype::IPTR_IOP {
            return false;
        }
        let target = crate::funcdata_varnode::op_iop_decode(iop.get_addr().get_offset());
        fd.obank().get(target).is_some_and(|t| !t.is_dead() && t.is_call())
    })
}

/// The widest of `read`, `input` and the `write`s something still reads.
///
/// Under a raised delay the writes dead-code removal would already have taken
/// are still present. One wider than the range's live pieces would keep the
/// range from being refined, and the markers a previous pass placed at its
/// pieces, an earlier call's result among them, would be removed with no guard
/// to replace them.
pub(crate) fn live_width(fd: &Funcdata, read: &[VarnodeId], write: &[VarnodeId], input: &[VarnodeId]) -> int4 {
    let dead = |vn: VarnodeId| {
        fd.vbank().get(vn).is_none_or(|v| {
            v.is_written() && v.has_no_descend() && !v.is_addr_force() && !v.is_persist() && !v.is_auto_live()
        })
    };
    read.iter()
        .chain(input)
        .chain(write.iter().filter(|&&vn| !dead(vn)))
        .filter_map(|&vn| fd.vbank().get(vn).map(|v| v.get_size()))
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "kuna_latereaddelay/tests.rs"]
mod tests;
