//! (kuna) `copiedconst` — a constant an undeclared import takes in two argument
//! registers is an argument in the later one too.
//!
//! GCC compiles `ext_fill4(p, 64, 0, 64)` for AArch64 to `mov x3,#64; mov w2,#0;
//! mov x1,x3; bl ext_fill4`: it sets the shared value once, in the later register,
//! and copies it down. Upstream's `checkCallDoubleUse` (funcdata_varnode.cc:1802)
//! refuses a trial whose value also feeds an argument of the same call that is
//! already active, so the x3 trial is inactive and, as the last one, dropped:
//! `ext_fill4(v1,0x40,0)`.
//!
//! The refusal is a real defense. A compiler uses a later argument register as
//! scratch, and then the callee does not take it:
//!
//! * unoptimized code stages a load (`ldr r3,…; mov r0,r3; bl f1`);
//! * a parallel move breaks a cycle (`mov r3,r0; mov r0,r1; mov r1,r3`);
//! * tail duplication splits a merge whose register it keeps
//!   (`mov x2,#64; mov x0,x2; bl ext2` on one path, a load into x2 on the other);
//! * `-fipa-ra` keeps a value across a call whose body the compiler saw.
//!
//! A constant its own instruction states (`mov x3,#64`) has no home register to
//! protect, so it is not what a cycle is broken for, and optimized code does not
//! stage it. Each remaining way still leaves evidence. A word kuna folds out of a
//! literal pool or the GOT is a load, which unoptimized Thumb-1 code stages through
//! r2 and r3; a constant can wait in a scratch register while its own register is
//! still being moved out; `-fipa-ra` never applies to an import, which a compiler
//! calls through a stub it cannot see past; and tail duplication leaves a sibling
//! call to the same callee taking the earlier slot by a copy from the same
//! register. So the later trial is kept when, at a direct call to an import whose
//! arguments are still being recovered (no declared prototype, or the variadic part
//! of one), outside unoptimized code:
//!
//! * an instruction in the call's block set its value to a constant it states
//!   itself (the flow marks such a COPY or extension `kuna_liftconst`), and
//!   nothing reads the value but the call's own slot and one copy (a COPY, or an
//!   extension of a low part the constant extends, `mov w1,w2`), in the same
//!   block, into an earlier argument of the call that is active and that nothing
//!   else reads. An op with no call in it whose register or temporary result
//!   nothing reads, such as the guard each register gets at the call or a flag
//!   `movs` sets and the next instruction overwrites, is no reader; a write to
//!   memory is one;
//! * nothing reads or writes the earlier register between the constant and the
//!   copy, since a compiler sets a constant in another register first when the
//!   one it belongs in still holds a value it moves out (`movs r3,#1; mov r0,r1;
//!   mov r1,r3`, a parallel move);
//! * it directly follows the last active general register entry, every earlier
//!   entry holds a trial the positional rules keep, the earlier register is still
//!   active, and no later trial is active, so the list grows by one slot;
//! * no other call to the same callee takes that earlier register by a copy from
//!   the candidate's register, or reads the candidate's register there once the
//!   copy is propagated.
//!
//! Unoptimized code keeps upstream's answer: GCC at -O0 builds an argument that
//! needs a conversion in a scratch register first, a constant included (glibc's
//! transparent-union `__SOCKADDR_ARG` gives `movs r3,#0; movs r2,#0; mov r1,r3`
//! for `accept(fd, NULL, NULL)` on Thumb), and nothing in the instructions tells
//! that from the constant Clang's -O0 shares between two arguments.
//!
//! The rule serves AArch64 and 32-bit ARM ([`applies_to`]). Elsewhere a constant
//! one instruction states can be an address unoptimized code stages: GCC -O0 for
//! x86-64 computes a literal's address with `lea rdx,[rip+…]` into a free argument
//! register and moves it into `rdi`, and without a frame pointer such a function
//! can escape the unoptimized-code detector.
//!
//! The value is read while the call's trials are scored ([`note`]), before the
//! rules fold the constant into both slots and drop the copy. The trial is
//! activated only once every trial is scored ([`mark`]), so it shortens no run of
//! inactive slots the positional rules count.

use kuna_base::address::Address;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::type_class;
use crate::fspec::{FuncCallSpecs, ParamEntry};
use crate::funcdata::Funcdata;

/// Whether `archid` names an AArch64 or 32-bit ARM language, the targets the rule
/// serves (see the module).
pub fn applies_to(archid: &str) -> bool {
    matches!(archid.split(':').next(), Some("AARCH64" | "ARM"))
}

/// While call spec `idx` is scored, note its trial `i`, holding `vn` and just
/// scored inactive, when it carries a constant the call also takes in an earlier
/// active register by a copy out of this one (see the module).
pub fn note(data: &mut Funcdata, idx: int4, i: int4, vn: VarnodeId) {
    let fc = data.get_call_specs(idx);
    if !data.get_arch().copied_const {
        return;
    }
    let Some(callee) = crate::p4_calls::kuna_slotdeindirect::elf_import_callee(data, fc) else { return };
    let op = fc.get_op();
    if crate::p3_dataflow::kuna_unoptimized::is_unoptimized(data) {
        return;
    }
    let slot = fc.active_input().get_trial(i).get_slot();
    let Some((copied, earlier)) = shared_constant(data, op, slot, vn) else { return };
    let target = fc.active_input().get_trial_for_input_varnode(earlier);
    let Some(from) = data.vbank().get(vn).map(|v| v.get_addr().clone()) else { return };
    if target.is_checked() && target.is_active() && !sibling_copies(data, fc, &callee, &copied, &from) {
        let into = target.get_address().clone();
        data.get_call_specs_mut(idx).get_active_input().get_trial_mut(i).set_copied_const(into);
    }
}

/// Before `fillinMap`, activate `call`'s noted trial when it directly follows the
/// last active general register entry (see the module).
pub fn mark(call: &mut FuncCallSpecs) {
    let active = call.active_input();
    if !call.proto().has_model() || !(0..active.get_num_trials()).any(|i| active.get_trial(i).is_copied_const()) {
        return;
    }
    let entries: Vec<ParamEntry> = call
        .proto()
        .model()
        .input()
        .get_entry()
        .iter()
        .filter(|e| {
            e.get_type() == type_class::TYPECLASS_GENERAL && e.is_exclusion() && e.get_space().get_name() == "register"
        })
        .cloned()
        .collect();
    if let Some(index) = candidate(call, &entries) {
        let trial = call.get_active_input().get_trial_mut(index);
        trial.set_ancestor_realistic();
        trial.set_ancestor_solid();
        trial.mark_active();
    }
}

/// The trial index of the entry after the last active one, when that trial was
/// noted and scored inactive, the register its constant is copied into is still
/// active, every entry before it holds a trial the positional rules keep, and no
/// trial after it is active.
fn candidate(call: &mut FuncCallSpecs, entries: &[ParamEntry]) -> Option<i32> {
    let active = call.get_active_input();
    let trials: Vec<_> = (0..active.get_num_trials()).map(|i| active.get_trial(i).clone()).collect();
    let trial_at = |e: &ParamEntry| trials.iter().position(|t| e.justified_contain(t.get_address(), t.get_size()) >= 0);
    let held: Vec<Option<usize>> = entries.iter().map(trial_at).collect();
    let is_active = |i: Option<usize>| i.is_some_and(|i| trials[i].is_active());
    let last = held.iter().rposition(|&i| is_active(i))?;
    let kept = |i: Option<usize>| i.is_some_and(|i| trials[i].is_checked() && !trials[i].is_definitely_not_used());
    if !held[..=last].iter().all(|&i| kept(i)) {
        return None;
    }
    let next = held.get(last + 1).copied().flatten()?;
    let t = &trials[next];
    let later_active = trials.iter().enumerate().any(|(i, t)| t.is_active() && !held.contains(&Some(i)));
    let into_active = t.copied_into().is_some_and(|a| trials.iter().any(|u| u.get_address() == a && u.is_active()));
    (t.is_copied_const() && t.is_checked() && !t.is_active() && !t.is_definitely_not_used() && into_active && !later_active)
        .then_some(next as i32)
}

/// When `vn`, at `call`'s input `slot`, is a constant its own instruction in the
/// call's block states (`kuna_liftconst`), read only there and by one copy in that
/// block that keeps its value and whose output only the call reads, at another
/// slot, with that slot's register untouched in between: that output's storage and
/// its slot.
fn shared_constant(data: &Funcdata, call: OpId, slot: int4, vn: VarnodeId) -> Option<(Address, int4)> {
    let c = data.obank().get(call)?;
    let block = c.get_parent()?;
    let v = data.vbank().get(vn)?;
    let def = data.obank().get(v.get_def()?)?;
    let constant = def.get_addlflags() & crate::op::pcodeop_addlflags::kuna_liftconst != 0;
    if !constant || def.get_parent() != Some(block) {
        return None;
    }
    let readers = real_readers(data, vn)?;
    let [a, b] = readers[..] else { return None };
    let first = if a == call { b } else if b == call { a } else { return None };
    let out = copy_output(data, first, block)?;
    if real_readers(data, out)? != [call] {
        return None;
    }
    let earlier = (1..c.num_input()).find(|&s| s != slot && c.get_in(s) == Some(out))?;
    let o = data.vbank().get(out)?;
    let writer = o.get_def()?;
    if !keeps_value(data, def, writer) || !free_between(data, v.get_def()?, writer, o.get_addr(), o.get_size()) {
        return None;
    }
    Some((o.get_addr().clone(), earlier))
}

/// Does the part of the lift-time constant `def` states that the copy `writer`
/// takes still hold that constant? GCC copies a low part (`mov w3,w4`) only when
/// the wider register holds the same integer, so the constant extends that part:
/// -3 is -3 at both widths, while the low half of 1 << 32 is another value, 0.
fn keeps_value(data: &Funcdata, def: &crate::op::PcodeOp, writer: OpId) -> bool {
    let mask = |v: u64, size: int4| if size >= 8 { v } else { v & ((1u64 << (8 * size)) - 1) };
    let sext = |v: u64, from: int4| if from >= 8 { v } else { ((v << (64 - 8 * from)) as i64 >> (64 - 8 * from)) as u64 };
    let (Some(k), Some(w), Some(d)) = (
        def.get_in(0).and_then(|k| data.vbank().get(k)),
        data.obank().get(writer),
        def.get_out().and_then(|d| data.vbank().get(d)),
    ) else {
        return false;
    };
    let value = match def.code() {
        OpCode::CPUI_INT_SEXT => mask(sext(k.get_offset(), k.get_size()), d.get_size()),
        _ => k.get_offset(),
    };
    let Some(part) = w.get_in(0).and_then(|p| data.vbank().get(p)) else { return false };
    let low = mask(value, part.get_size());
    value == low || value == mask(sext(low, part.get_size()), d.get_size())
}

/// Is the register at `addr` neither read nor written by the ops strictly between
/// `from` and `to` in their block? A compiler sets a constant in another register
/// first when the one it copies it into still holds a value it moves out
/// (`movs r3,#1; mov r0,r1; mov r1,r3`).
fn free_between(data: &Funcdata, from: OpId, to: OpId, addr: &Address, size: int4) -> bool {
    let overlaps = |vn: VarnodeId| {
        data.vbank().get(vn).is_some_and(|v| {
            v.get_space().get_index() == addr.get_space().map_or(-1, |s| s.get_index())
                && v.get_space().ranges_overlap(
                    v.get_offset(),
                    v.get_size().max(0) as u64,
                    addr.get_offset(),
                    size.max(0) as u64,
                )
        })
    };
    let mut cur = data.obank().get(from).and_then(|o| o.basic_neighbours().1);
    while let Some(op) = cur {
        if op == to {
            return true;
        }
        let Some(o) = data.obank().get(op) else { return false };
        if o.get_out().is_some_and(overlaps) || (0..o.num_input()).filter_map(|i| o.get_in(i)).any(overlaps) {
            return false;
        }
        cur = o.basic_neighbours().1;
    }
    false
}

/// The ops reading `vn`, leaving out [`dead`] ones: the guard each register gets
/// at the call, and a flag an instruction such as `movs` sets and the next one
/// overwrites.
fn real_readers(data: &Funcdata, vn: VarnodeId) -> Option<Vec<OpId>> {
    Some(data.vbank().get(vn)?.descend_iter().filter(|&r| !dead(data, r, 3)).collect())
}

/// Is `op` a call-free op whose output is a register or temporary nothing reads
/// but other such ops, within `depth`? A call or user op acts by itself, and a
/// write to memory is seen by later code, whatever reads them in SSA.
fn dead(data: &Funcdata, op: OpId, depth: u32) -> bool {
    let Some(o) = data.obank().get(op).filter(|o| !o.is_call()) else { return false };
    let Some(out) = o.get_out().and_then(|w| data.vbank().get(w)) else { return false };
    let space = out.get_space();
    let scratch = space.get_type() == kuna_base::space::spacetype::IPTR_INTERNAL || space.get_name() == "register";
    if !scratch || out.is_addr_tied() || out.is_persist() || out.is_addr_force() {
        return false;
    }
    out.descend_iter().all(|r| depth > 0 && dead(data, r, depth - 1))
}

/// The output of the copy that starts at `op` in `block`, one [`copy_source`] reads
/// back to `op`'s input.
fn copy_output(data: &Funcdata, op: OpId, block: crate::context::BlockId) -> Option<VarnodeId> {
    let o = data.obank().get(op).filter(|o| o.get_parent() == Some(block))?;
    let out = match o.code() {
        OpCode::CPUI_COPY => o.get_out()?,
        OpCode::CPUI_SUBPIECE => {
            let readers: Vec<OpId> = data.vbank().get(o.get_out()?)?.descend_iter().collect();
            let [ext] = readers[..] else { return None };
            data.obank().get(ext).filter(|e| e.get_parent() == Some(block))?.get_out()?
        }
        _ => return None,
    };
    (copy_source(data, out) == o.get_in(0)).then_some(out)
}

/// The register a copy into `vn` reads: a COPY, or an extension of a low
/// SUBPIECE that only the extension reads (`mov w1,w2`).
fn copy_source(data: &Funcdata, vn: VarnodeId) -> Option<VarnodeId> {
    let d = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
    if !matches!(d.code(), OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT) {
        return None;
    }
    let src = d.get_in(0)?;
    let part = data.vbank().get(src)?;
    match part.get_def().filter(|&p| is_low_part(data, p) && part.descend_iter().count() == 1) {
        Some(p) => data.obank().get(p)?.get_in(0),
        None => (d.code() == OpCode::CPUI_COPY).then_some(src),
    }
}

/// Is `op` a SUBPIECE that takes the low part of its input?
fn is_low_part(data: &Funcdata, op: OpId) -> bool {
    data.obank().get(op).is_some_and(|o| {
        o.code() == OpCode::CPUI_SUBPIECE
            && o.get_in(1).and_then(|k| data.vbank().get(k)).is_some_and(|k| k.is_constant() && k.get_offset() == 0)
    })
}

/// Does another call to `call`'s callee take the register at `copied` by a copy out
/// of the register at `from`, as the calls tail duplication leaves behind do? The
/// copy may already be propagated into that call, which then reads `from` itself.
fn sibling_copies(data: &Funcdata, call: &FuncCallSpecs, callee: &Address, copied: &Address, from: &Address) -> bool {
    (0..data.num_calls()).map(|i| data.get_call_specs(i)).any(|f| {
        f.get_op() != call.get_op()
            && crate::p4_calls::kuna_slotdeindirect::elf_import_callee(data, f).as_ref() == Some(callee)
            && sibling_input(data, f, copied).is_some_and(|vn| {
                data.vbank().get(vn).is_some_and(|v| v.get_addr() == from)
                    || copy_source(data, vn).and_then(|src| data.vbank().get(src)).is_some_and(|src| src.get_addr() == from)
            })
    })
}

/// The input of call `f` at the slot of the register at `addr`, while its trials are
/// scored or once its inputs are built.
fn sibling_input(data: &Funcdata, f: &FuncCallSpecs, addr: &Address) -> Option<VarnodeId> {
    let slot = if f.is_input_active() {
        let a = f.active_input();
        (0..a.get_num_trials()).map(|i| a.get_trial(i)).find(|t| t.get_address() == addr)?.get_slot()
    } else {
        let p = f.proto();
        (0..p.num_params()).find(|&i| p.get_param(i).is_some_and(|q| q.get_address() == *addr))? + 1
    };
    data.obank().get(f.get_op())?.get_in(slot)
}
