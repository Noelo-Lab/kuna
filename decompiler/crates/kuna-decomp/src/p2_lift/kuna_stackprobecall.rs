//! (kuna `crtnames`) Which calls to the x86 stack probe open a frame of known size.
//!
//! `_chkstk` and `_alloca_probe_16` take a size in EAX and lower ESP by it, which is
//! what their call-fixup says. A prologue calls one after `mov eax,0x2004`, and the
//! fixup then gives the frame its size. `_alloca` calls the same function with a
//! size known only at run time: ESP is then unknown for the rest of the function and
//! every argument pushed later becomes a store through it. Such a call stays a call
//! that takes the size and pops its return address, so the frame keeps its offsets.

use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use crate::context::OpId;
use crate::funcdata::Funcdata;

/// How many p-code ops before the call may set its size.
const MAX_OPS: usize = 32;

/// Does straight-line code before the dead-list CALL `call` set `size` to a constant,
/// directly or through another register?
pub fn size_is_constant(data: &Funcdata, call: OpId, size: &VarnodeData) -> bool {
    let mut holder = (size.get_addr(), size.size as i32);
    let mut cur = data.obank().dead_prev(call);
    for _ in 0..MAX_OPS {
        let Some(op) = cur.and_then(|id| data.obank().get(id)) else { return false };
        if op.is_call_or_branch() || op.code() == OpCode::CPUI_RETURN {
            return false;
        }
        if let Some(out) = op.get_out().and_then(|vn| data.vbank().get(vn)) {
            let (addr, len) = &holder;
            let whole = out.get_addr() == addr && out.get_size() == *len;
            if whole || out.get_addr().overlap(0, addr, *len) >= 0 || addr.overlap(0, out.get_addr(), out.get_size()) >= 0
            {
                let Some(source) = op.get_in(0).and_then(|vn| data.vbank().get(vn)) else { return false };
                if !whole || op.code() != OpCode::CPUI_COPY || source.is_constant() {
                    return whole && op.code() == OpCode::CPUI_COPY;
                }
                holder = (source.get_addr().clone(), source.get_size());
            }
        }
        cur = cur.and_then(|id| data.obank().dead_prev(id));
    }
    false
}

#[cfg(test)]
#[path = "kuna_stackprobecall/tests.rs"]
mod tests;
