//! (kuna) `vcallthis` — an indirect call through the table of the object in the
//! first argument register passes that object.
//!
//! A virtual call loads its target from a slot of a table the object's own
//! first word points to, and passes the object as the first argument:
//! `mov rax,[rdi]; call [rax+0x10]` on x86-64, `ldr x8,[x0]; ldr x8,[x8,#16];
//! blr x8` on AArch64. The register is read by the load as well as by the call,
//! so `only_op_use` rejects its trial, and a register the function only hands on
//! is rejected anyway: `obj->vfn(obj)` printed as `(**(code **)(*a0 + 0x10))()`.
//! An indirect call whose target is two loads rooted at the value the model's
//! first general-purpose argument register holds at the call takes that
//! register as its first argument, as `calleereginputs` gives an MSVC x86-32
//! virtual call `__thiscall` and `swiftcall` gives a Swift method its `self`.
//! Option `vcallthis`, on by default.

use kuna_base::address::Address;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::funcdata::Funcdata;

/// Is the trial `[addr, addr+size)` of call `idx`, at input `slot`, the object
/// an indirect call dispatches on through its own table?
pub fn receiver(data: &Funcdata, idx: int4, slot: int4, addr: &Address, size: int4) -> bool {
    if !data.get_arch().vcall_this {
        return false;
    }
    let call = data.get_call_specs(idx);
    let op = call.get_op();
    if !data.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_CALLIND) {
        return false;
    }
    let Some(model) = crate::kuna_rustabi::call_model(call.proto()).or_else(|| data.get_arch().eval_fp_current().map(|m| m.as_ref())) else {
        return false;
    };
    let Some((first, first_size)) = crate::p4_calls::kuna_passthrough::general_arg_registers(model).into_iter().next() else {
        return false;
    };
    if addr != &first || size != first_size {
        return false;
    }
    data.obank()
        .get(op)
        .and_then(|o| o.get_in(slot))
        .is_some_and(|vn| crate::p4_calls::kuna_swiftcall::dispatches_on(data, op, vn))
}
