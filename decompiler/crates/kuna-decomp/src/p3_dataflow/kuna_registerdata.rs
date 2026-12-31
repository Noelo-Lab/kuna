//! (kuna) A register the user declared as data of the whole program.
//!
//! A calling convention says what a call does to the CALLER's value in a register:
//! preserved, or destroyed. That is an assumption about callees in general, and says
//! nothing about the callee reading the register. For shared storage both matter:
//!
//! - The declaration overrides the assumption: the call may set the register, an unknown
//!   effect as on any other global. Evidence about this one callee, a stated effect or
//!   its decoded body, still holds, and so does the handling of a possible call result.
//! - Where the value is then not read by an unknown effect, [`observe`] reads it: in
//!   `state = 0; f(); state = 1;` the first assignment is what `f` sees, also when `f`
//!   leaves `state` alone or returns a value in it.

use crate::context::OpId;
use crate::fspec::{effect_type, FuncCallSpecs};
use crate::funcdata::Funcdata;
use crate::varnode::varnode_flags;
use kuna_base::address::Address;
use kuna_base::types::{int4, uint4};
use kuna_num::opcodes::OpCode;
use std::rc::Rc;

/// Does a register the user declared as data hold the whole range `addr:size`, with
/// properties `flags`? What the engine or the compiler spec makes global, such as a
/// small-data base or a language runtime's register, keeps what its convention says. A
/// wider range also holds bytes the declaration says nothing about and is left alone, and
/// so is a volatile register, whose every access is already an operation of its own.
pub(super) fn is_declared(fd: &Funcdata, addr: &Address, size: int4, flags: uint4) -> bool {
    let arch = fd.get_arch();
    flags & (varnode_flags::persist | varnode_flags::volatil) == varnode_flags::persist
        && addr.get_space().is_some_and(|space| {
            arch.manage().get_space_by_name("register").is_some_and(|register| Rc::ptr_eq(register, space))
        })
        && arch.is_declared_register(addr, size)
}

/// The effect on `addr:size` stated for the callee of `call` itself, by its own effect
/// list, where `listed` is what the list holds, or by the recovered body of the caller.
pub(super) fn stated_effect(fd: &Funcdata, call: &FuncCallSpecs, addr: &Address, size: int4, listed: uint4) -> Option<uint4> {
    if call.proto().has_effect_override() && listed != effect_type::UNKNOWN_EFFECT {
        return Some(listed);
    }
    crate::kuna_body::call_effect(fd, addr, size)
}

/// Read the range `addr:size` just before `call`, as the return guard reads a global
/// before a `RETURN`: an address-forced `COPY` onto itself, which keeps the assignments
/// that reach the call and changes no value.
pub(super) fn observe(fd: &mut Funcdata, call: OpId, addr: &Address, size: int4, reads: &mut Vec<(OpId, uint4)>) {
    let Some(at) = fd.obank().get(call).map(|op| op.get_addr().clone()) else { return };
    let copy = fd.new_op(1, at);
    let Ok(out) = fd.new_varnode_out(size, addr, copy) else { return };
    if let Some(v) = fd.vbank_mut().get_mut(out) {
        v.set_addr_force();
        v.set_active_heritage();
    }
    fd.op_set_opcode_code(copy, OpCode::CPUI_COPY);
    super::kuna_renamereads::mark(fd, copy, 1, reads);
    fd.op_insert_before(copy, call);
}

#[cfg(test)]
#[path = "kuna_registerdata/tests.rs"]
mod tests;
