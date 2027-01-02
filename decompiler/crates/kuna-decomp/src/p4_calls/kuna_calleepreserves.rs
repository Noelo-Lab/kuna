//! (kuna) `calleepreserves` — a decoded helper's own body narrows the ABI's
//! killed-register set at the call.
//!
//! # The symptom
//!
//! An i386 PIE built by gcc reaches every global through a get-PC thunk, and the
//! argument the caller loaded before it disappears:
//!
//! ```text
//! int sub_8049f20(char *path,void *buf)
//! {
//!   unsigned int v1;                  // edx  -- declared, read once, NEVER assigned
//!
//!   sub_8049f55();
//!   return __lxstat(3,path,v1);       // the `buf` the caller was handed
//! }
//! ```
//!
//! The disassembly settles what `v1` is:
//!
//! ```text
//! 8049f29  mov edx,[ebp+0xc]          ; the `buf` parameter
//! 8049f2c  call 8049f55               ; 8049f55: mov ebx,[esp]; ret
//! 8049f3e  mov [esp+0x8],edx          ; __lxstat's third argument
//! 8049f42  mov edx,[ebp+0x8]          ; the `path` parameter
//! ```
//!
//! and the controlled comparison is inside the one function: `path` is loaded
//! from the frame AFTER the call and is recovered, `buf` is loaded BEFORE it and
//! is lost. The only difference is that `EDX` crosses the `CALL`.
//!
//! # Why the value is lost
//!
//! `Heritage::guardCalls` (`heritage.cc:1444`) asks the call's prototype what it
//! does to each heritaged range, and `x86gcc.cspec` lists `EAX`/`ECX`/`EDX` in
//! `<killedbycall>` because cdecl says a callee may clobber them. That answer is
//! about *the convention*, not about this callee: the effect comes back
//! `killedbycall`, an INDIRECT *creation* is planted at the call, and every read
//! of `EDX` after it reads a value with no definition anywhere in the function.
//!
//! The convention is right in general and wrong here. `sub_8049f55` is two bytes
//! of body — `mov ebx,[esp]; ret` — and writes `EBX` and nothing else. gcc emits
//! it precisely because it is cheaper than a convention-abiding call, and every
//! i386 PIE contains one per register it uses for the GOT base.
//!
//! # The evidence this pass adds
//!
//! The callee's own instructions, read directly. [`probe_callee_return_writes`]
//! already decodes a direct-call target's body for the call-output seam and
//! reports the processor-space ranges it is *proven* to write; this pass consults
//! the same summary on the *input* side. When it proves the callee never writes
//! the heritaged register, the `killedbycall` effect is downgraded to
//! `unaffected` for that one call, no INDIRECT is planted, and the caller's value
//! flows across the call — which is what the machine does.
//!
//! # What it will not do
//!
//! The claim is one-sided: it is the absence of a write on a walk that covered
//! every path, and everything the walk cannot see makes it decline.
//!
//! * **A fully decoded callee only.** The probe declares itself
//!   incomplete — proving nothing — at a returning or unknown nested `CALL`,
//!   any unresolved `CALLIND`/`CALLOTHER`, an
//!   unresolved `BRANCHIND`, an undecodable instruction, or its instruction
//!   budget. A PLT stub (`jmp [got]`) is a `BRANCHIND` and so is never narrowed,
//!   which is what keeps every library call on the ABI's answer. Recursion is a
//!   `CALL` and lands in the same place.
//! * **Register storage only.** The probe records processor-space writes; a
//!   callee's writes to memory are `STORE`s whose address is a runtime value, so
//!   a stack or `ram` range keeps the ABI's answer. Only a range in the
//!   processor space is ever downgraded.
//! * **Only `killedbycall`, and only downward.** An `unaffected` or
//!   `return_address` record is left exactly as the spec wrote it, and nothing
//!   here ever promotes a range to killed. The pass can only ever *keep* a value
//!   that the machine keeps.
//! * **A well-behaved helper needs its own evidence.** The gate below asks the
//!   callee to have written a register the convention promises is *preserved*,
//!   which a helper that clobbers only scratch never does — MSVC's out-of-line
//!   stack probe writes `RSP`/`R10`/`R11` and `x86-64-win.cspec` names none of
//!   them. That body is admitted on a second, independent mark instead, by
//!   [`calleescratchbody`](crate::p4_calls::kuna_calleescratchbody).
//! * **The return register needs its own evidence.** The gate above asks the
//!   callee to have written a register the convention promises is *preserved*,
//!   which a helper that clobbers only what it is allowed to never does. The
//!   call's return storage is therefore
//!   [`calleeretpreserves`](crate::p4_calls::kuna_calleeretpreserves)'s
//!   question, on a different positive finding.
//! * **An explicitly overridden prototype wins.** A call whose `FuncProto`
//!   carries its own effect list (a decoded `<unaffected>`/`<killedbycall>`
//!   override) has had a deliberate statement made about it and is left alone.
//! * **No argument register on a walk through an ARM or MIPS mode switch.**
//!   See [`CalleeReturnWrites::proves_untouched_for`](crate::kuna_rustabi::CalleeReturnWrites::proves_untouched_for).
//!
//! A `keeps <func> <register>...` directive states the fact where no body can show
//! it ([`is_stated`]), and then none of the conditions above is asked.
//!
//! Otherwise it fires only against a decoded body that contradicts the convention, and
//! only in the direction of keeping a value the caller computed.

use kuna_base::address::Address;
use kuna_base::marshal::ElementId;
use kuna_base::space::spacetype;
use kuna_base::types::int4;

use kuna_num::opcodes::OpCode;

use crate::context::OpId;
use crate::funcdata::Funcdata;
use crate::fspec::FuncCallSpecs;

/// Marshaling element `<calleepreserves>` (kuna 4000+ range; 4146 = the previous
/// kuna element).
pub const ELEM_CALLEEPRESERVES: ElementId = ElementId::new("calleepreserves", 4147);

/// Take the callee-body write probe for every direct call in `data`, so the
/// call-guard seam can consult it.
///
/// Shares the per-image cache and the walk with
/// [`crate::kuna_rustabi::seed_callee_return_writes`], so the decode is paid for
/// once. Driven from the driver for the same reason
/// that one is — the per-function `ArchContext` the pipeline runs against carries
/// the load image but no translator, so this is the last point the callee's
/// instructions can be read at all.
pub fn seed_callee_preserves(
    arch: &mut crate::architecture::Architecture,
    data: &mut Funcdata,
) {
    crate::kuna_rustabi::seed_callee_write_probe(arch, data);
    crate::p4_calls::kuna_argkeep::seed(arch, data);
}

/// Do the registers a `keeps` directive names for the callee of `fc` cover
/// `[addr, addr+size)`?
pub fn is_stated(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let arch = data.get_arch();
    let by_entry = arch.stated_kept_registers.get(fc.get_entry_address());
    let by_site = if arch.kept_at_calls.is_empty() {
        None
    } else {
        data.obank().get(fc.get_op()).and_then(|op| arch.kept_at_calls.get(op.get_addr()))
    };
    if by_entry.is_none() && by_site.is_none() { return false; }
    let Some(space) = addr.get_space() else { return false };
    size > 0
        && (0..size as u64).all(|byte| {
            let at = addr.get_offset() + byte;
            by_entry.into_iter().chain(by_site).flatten().any(|(start, width)| {
                start.get_space().is_some_and(|s| s.get_index() == space.get_index())
                    && (start.get_offset()..start.get_offset() + *width as u64).contains(&at)
            })
        })
}

/// Does a directive say, or the decoded body of `fc`'s callee prove, that it never
/// changes `[addr, addr+size)`?
///
/// `addr` is in the CALLEE's perspective, as `guardCalls` computes it. Answers
/// `false` — leaving the ABI's effect exactly as it was — unless every condition
/// in the module header holds.
pub fn callee_preserves_range(
    data: &Funcdata,
    fc: &FuncCallSpecs,
    addr: &Address,
    size: int4,
) -> bool {
    // Only a register. The probe answers processor-space writes; a callee's
    // memory writes are STOREs through a runtime address it cannot follow.
    match addr.get_space() {
        Some(sp) if sp.get_type() == spacetype::IPTR_PROCESSOR => {}
        _ => return false,
    }
    if is_stated(data, fc, addr, size) {
        return true;
    }
    // A prototype that carries its own effect override has had a deliberate
    // statement made about it.
    if fc.proto().has_effect_override() {
        return false;
    }
    let entry = fc.get_entry_address();
    if entry.is_invalid() || fc.plt_stub().is_some() {
        return false;
    }
    let Some(w) = data.kuna_callee_ret_writes(entry) else { return false };
    if !w.proves_untouched_for(crate::kuna_rustabi::call_model(fc.proto()), addr, size) {
        return false;
    }
    body_departs_from_convention(data, fc, w)
        || crate::p4_calls::kuna_calleescratchbody::scratch_body_is_a_body(
            data,
            w,
            crate::kuna_rustabi::call_model(fc.proto())
                .and_then(|m| m.input_opt())
                .is_some_and(|i| i.possible_param(addr, size)),
        )
}

/// Does the register value `indop` carries across an earlier direct call reach
/// `reader` unchanged, as an argument `reader`'s callee takes?
///
/// The argument-recovery side of the same evidence. `AncestorRealistic` treats a
/// register value that reaches a call through an earlier call as clobbered;
/// gcc's interprocedural register allocation sets an argument register once and
/// leaves it across calls of a function it knows does not write it. Both bodies
/// must speak: the earlier callee proves it never writes the register (as
/// [`callee_preserves_range`] decides, or from its whole call tree,
/// [`crate::p4_calls::kuna_argkeep::leaves_alone`]), and `reader`'s callee reads
/// it on entry before writing it
/// ([`crate::p4_calls::kuna_argkeep::reader_reads`]). A stale register the next
/// callee never reads stays out.
pub fn preserved_for_reader(data: &Funcdata, indop: OpId, reader: OpId) -> bool {
    reader_evidence(data, indop, reader, true).is_some_and(|(shipped, strict)| shipped || strict)
}

/// [`preserved_for_reader`] on the argkeep evidence alone: the reader's read of
/// the register is one that consumes it, not the store a variadic callee's
/// register save makes. What decides whether two calls share one value
/// (`checkCallDoubleUse`) and whether an earlier call gives a register up
/// ([`crate::p4_calls::kuna_argkeep::release_carried`]) asks this.
pub fn preserved_for_reader_strictly(data: &Funcdata, indop: OpId, reader: OpId) -> bool {
    reader_evidence(data, indop, reader, false).is_some_and(|(_, strict)| strict)
}

/// Does only the argkeep evidence carry the value of `indop` to `reader`, where
/// the shipped evidence did not: an argument list the argkeep fix extended?
pub fn preserved_only_by_argkeep(data: &Funcdata, indop: OpId, reader: OpId) -> bool {
    reader_evidence(data, indop, reader, false).is_some_and(|(shipped, strict)| strict && !shipped)
}

/// The two readings of [`preserved_for_reader`]: the shipped one (the reader's
/// entry walk reads the register, a store included, and the earlier callee's
/// one-body walk proves it untouched), and argkeep's
/// ([`crate::p4_calls::kuna_argkeep::reader_reads`] and
/// [`crate::p4_calls::kuna_argkeep::leaves_alone`]), the latter asked only
/// where the pre-pipeline scan found `reader` reading the register past the
/// earlier call ([`crate::p4_calls::kuna_argkeep::seed`]), and not at all when
/// `shipped_enough` and the shipped reading already holds.
fn reader_evidence(data: &Funcdata, indop: OpId, reader: OpId, shipped_enough: bool) -> Option<(bool, bool)> {
    let o = data.obank().get(indop)?;
    let (out, iop) = (o.get_out()?, o.get_in(1)?);
    let iop = data.vbank().get(iop).filter(|v| v.get_space().get_type() == spacetype::IPTR_IOP)?;
    let out = data.vbank().get(out)?;
    let (addr, size) = (out.get_addr(), out.get_size());
    let callop = OpId::from(slotmap::KeyData::from_ffi(iop.get_offset()));
    let direct_call = |op: OpId| {
        data.obank().get(op).filter(|c| c.code() == OpCode::CPUI_CALL)?;
        data.get_call_specs_index(op).map(|i| data.get_call_specs(i))
    };
    let (earlier, later) = (direct_call(callop)?, direct_call(reader)?);
    let preserves = callee_preserves_range(data, earlier, addr, size);
    let shipped = preserves
        && data.kuna_callee_entry_dead(later.get_entry_address()).is_some_and(|d| d.proves_input(addr, size));
    if shipped && shipped_enough {
        return Some((true, false));
    }
    let strict = crate::p4_calls::kuna_argkeep::scanned_to(data, callop, addr, size, reader)
        && crate::p4_calls::kuna_argkeep::reader_reads(data, later, addr, size)
        && (preserves || crate::p4_calls::kuna_argkeep::leaves_alone(data, earlier, addr, size));
    Some((shipped, strict))
}

/// Does the decoded body demonstrably depart from the convention the effect list
/// describes -- does it write a register the model itself promises is preserved?
///
/// This is the positive half of the evidence, and it is what keeps the rule off
/// a body that is not really a body. A summary that records no write at all is a
/// maximal claim -- *every* register survives this call -- drawn from the
/// weakest possible reading, and a one-byte `ret` is exactly what a stub, a
/// placeholder and a misidentified entry all decode to. Requiring the callee to
/// have written a callee-saved register is the signature of the hand-rolled
/// helper this rule exists for: a get-PC thunk loads the GOT base into `EBX`,
/// which `x86gcc.cspec` lists as `<unaffected>`, so the convention is already
/// not a description of it. The stack pointer and the program counter do not
/// count -- every `RET` writes them, and `ARM.cspec` lists `pc` as preserved.
///
/// A model `calleereginputs` gave the call does not promise EBX, ESI or EDI
/// where the callee takes it, so there the default model is asked as well.
///
/// A helper that clobbers only scratch registers is invisible to this reading
/// and is admitted by
/// [`calleescratchbody`](crate::p4_calls::kuna_calleescratchbody) instead.
fn body_departs_from_convention(
    data: &Funcdata,
    fc: &FuncCallSpecs,
    w: &crate::kuna_rustabi::CalleeReturnWrites,
) -> bool {
    let manage = data.get_arch().manage();
    let stack_pointer = manage
        .get_stack_space()
        .and_then(|s| s.get_spacebase(0).ok())
        .and_then(|p| p.space.clone().map(|sp| (sp.get_index(), p.offset, p.size as u64)));
    let default = fc.callee_reg_model().and_then(|_| data.get_arch().default_fp());
    for &(idx, off, sz) in w.written_ranges() {
        if let Some((sidx, soff, ssz)) = stack_pointer {
            if idx == sidx && off < soff + ssz && soff < off + sz as u64 {
                continue;
            }
        }
        if w.is_return_target(idx, off, sz) {
            continue;
        }
        let Some(space) = manage.get_space(idx) else { continue };
        let waddr = Address::new(std::rc::Rc::clone(space), off);
        if fc.proto().has_effect(&waddr, sz) == crate::fspec::effect_type::UNAFFECTED
            || default.is_some_and(|m| m.has_effect(&waddr, sz) == crate::fspec::effect_type::UNAFFECTED)
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
#[path = "kuna_calleepreserves/tests.rs"]
mod tests;
