//! (kuna) A push that only makes room for the frame does not join the locals in it.
//!
//! clang makes an eight-byte frame with `push rax`, and `rax` holds nothing at entry. Two
//! `int`s, or one, then live in the pushed slot, and upstream joins every store of theirs
//! to the pushed value through a `PIECE`, because the push covers the whole range. So
//! `int x = n; f(&x);` is one value over two locals, and its C names two. [`cuts`] lets
//! `Heritage::refinement` cut the range at the narrower accesses, as it does where
//! nothing covers all of it, and [`forget`] drops the push, or its half in each local
//! would print as a first value that no register gave it.

use kuna_base::address::Address;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

/// Where to cut the stack range `[addr, addr + size)`, as offsets into it: at each end of a
/// narrower access that no other narrower access crosses. Nowhere unless what covers all of
/// it are pushes of a register that holds nothing at entry, with a narrower write beside them.
pub(super) fn cuts(fd: &Funcdata, addr: &Address, size: int4, reads: &[VarnodeId], writes: &[VarnodeId]) -> Vec<int4> {
    let stack = fd.get_arch().manage().get_stack_space().map(|space| space.get_index());
    let width = |vn: VarnodeId| fd.vbank().get(vn).map_or(0, |v| v.get_size());
    let (whole, narrow): (Vec<_>, Vec<_>) = writes.iter().copied().partition(|&vn| width(vn) == size);
    if stack.is_none()
        || addr.get_space().map(|space| space.get_index()) != stack
        || whole.is_empty()
        || narrow.is_empty()
        || reads.iter().any(|&vn| width(vn) == size)
        || !whole.iter().all(|&vn| copies_nothing(fd, vn))
    {
        return Vec::new();
    }
    let spans: Vec<(int4, int4)> = narrow
        .into_iter()
        .chain(reads.iter().copied())
        .filter_map(|vn| {
            let v = fd.vbank().get(vn)?;
            let start = v.get_addr().get_offset().wrapping_sub(addr.get_offset()) as int4;
            Some((start, start + v.get_size()))
        })
        .collect();
    let mut cuts: Vec<int4> = spans.iter().flat_map(|&(start, end)| [start, end]).collect();
    cuts.retain(|&cut| 0 < cut && cut < size && !spans.iter().any(|&(start, end)| start < cut && cut < end));
    cuts
}

/// Drop the pushes [`cuts`] found from the function and from `writes`: a local in the slot
/// has no value before its own first store. One that something already reads is kept.
pub(super) fn forget(fd: &mut Funcdata, size: int4, writes: &mut Vec<VarnodeId>) {
    writes.retain(|&vn| {
        let push = fd.vbank().get(vn).filter(|v| v.get_size() == size && v.has_no_descend()).and_then(|v| v.get_def());
        push.is_none_or(|op| {
            fd.op_destroy(op);
            false
        })
    });
}

/// Is `vn` a copy of what a register holds at entry that neither passes an argument nor is
/// kept for the caller?
fn copies_nothing(fd: &Funcdata, mut vn: VarnodeId) -> bool {
    let register = fd.get_arch().manage().get_space_by_name("register").map(|space| space.get_index());
    for _ in 0..4 {
        let Some(v) = fd.vbank().get(vn) else { return false };
        let Some(op) = v.get_def().and_then(|def| fd.obank().get(def)) else {
            let (proto, at, size) = (fd.get_func_proto(), v.get_addr(), v.get_size());
            return v.is_input()
                && proto.has_model()
                && register.is_some()
                && at.get_space().map(|space| space.get_index()) == register
                && !v.is_unaffected()
                && !proto.possible_input_param(at, size);
        };
        match (op.code(), op.get_in(0)) {
            (OpCode::CPUI_COPY, Some(input)) => vn = input,
            _ => return false,
        }
    }
    false
}
