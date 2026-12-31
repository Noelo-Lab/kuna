//! (kuna) A push that only makes room for the frame does not join the locals in it.
//!
//! clang makes an eight-byte frame with `push rax`, and `rax` holds nothing at entry. Two
//! `int`s, or one, then live in the pushed slot, and upstream joins every store of theirs
//! to the pushed value through a `PIECE`, because the push covers the whole range. So
//! `int x = n; f(&x);` is one value over two locals, and its C names two. [`cuts`] lets
//! `Heritage::refinement` cut the range at the narrower accesses, as it does where
//! nothing covers all of it, and [`forget`] drops the push, or its half in each local
//! would print as a first value that no register gave it. A store that covers the slot and
//! is no push is cut with it and stays.

use kuna_base::address::Address;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

/// The offsets into `[addr, addr + size)` whose address the function hands on or indexes, that is,
/// uses for more than one load or store there, each with whether it indexes the address.
fn taken(fd: &Funcdata, addr: &Address, size: int4) -> Vec<(int4, bool)> {
    let Some(stack) = addr.get_space() else { return Vec::new() };
    let mut pointers = crate::varmap::AliasChecker::new();
    pointers.gather(std::rc::Rc::clone(stack), None, false, &mut fd.alias_gather_access());
    let only_accessed = |vn: VarnodeId| {
        fd.vbank().get(vn).is_some_and(|v| {
            v.descend_iter().filter_map(|id| fd.obank().get(id)).all(|op| {
                matches!(op.code(), OpCode::CPUI_LOAD | OpCode::CPUI_STORE) && op.get_in(1) == Some(vn) && op.get_in(2) != Some(vn)
            })
        })
    };
    let found = pointers.get_alias().iter().zip(pointers.get_add_base());
    found
        .filter(|(_, pointer)| pointer.index.is_some() || !only_accessed(pointer.base))
        .map(|(&at, pointer)| (at.wrapping_sub(addr.get_offset()), pointer.index.is_some()))
        .filter(|&(at, _)| at < size as u64)
        .map(|(at, indexed)| (at as int4, indexed))
        .collect()
}

/// Where to cut the stack range `[addr, addr + size)`, as offsets into it: at each end of a
/// narrower access that no other narrower access crosses. Nowhere unless what covers all of
/// it are stores of a register that holds nothing at entry, with a narrower write beside them, or
/// pushes of one with a narrower read.
pub(super) fn cuts(fd: &Funcdata, addr: &Address, size: int4, reads: &[VarnodeId], writes: &[VarnodeId]) -> Vec<int4> {
    let stack = fd.get_arch().manage().get_stack_space().map(|space| space.get_index());
    let width = |vn: VarnodeId| fd.vbank().get(vn).map_or(0, |v| v.get_size());
    let (whole, narrow): (Vec<_>, Vec<_>) = writes.iter().copied().partition(|&vn| width(vn) == size);
    if stack.is_none()
        || addr.get_space().map(|space| space.get_index()) != stack
        || whole.is_empty()
        || narrow.is_empty() && (reads.is_empty() || !whole.iter().all(|&vn| is_push(fd, vn)))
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
    if !cuts.is_empty() {
        // The last address at or below a part that goes somewhere is that of the object the part
        // belongs to: `use(&p)` reads `p.b` too, although `&p.b` goes nowhere. An object starts at
        // a multiple of the width of its members, so an `int` above a `short` at 2 is another one.
        // With a cut inside an object the slot stays whole: a piece that no store covers would be
        // cut at every access. An array that something indexes may be cut there, since its layout
        // joins the elements again.
        let taken = taken(fd, addr, size);
        // A store that is no push fills every part.
        let filled = !whole.iter().all(|&vn| is_push(fd, vn));
        let inside = |cut: int4, part: int4, width: int4| {
            let object = taken.iter().filter(|&&(at, _)| at <= part).max();
            object.is_some_and(|&(object, array)| {
                object < cut && cut <= part && object % width == 0 && (filled || !array)
            })
        };
        if cuts.iter().any(|&cut| filled && inside(cut, cut, 1) || spans.iter().any(|&(start, end)| inside(cut, start, end - start))) {
            cuts.clear();
        }
    }
    cuts
}

/// Drop the pushes [`cuts`] found from the function and from `writes`: a local in the slot
/// has no value before its own first store. One that something already reads is kept, and so is
/// every store into the slot that is no push: 32-bit x86 stores an eight-byte double, and GCC a
/// parameter it passes in a register, and a callee may be all that reads them.
pub(super) fn forget(fd: &mut Funcdata, size: int4, writes: &mut Vec<VarnodeId>) {
    let whole = |fd: &Funcdata, vn: VarnodeId| fd.vbank().get(vn).is_some_and(|v| v.get_size() == size);
    if !writes.iter().all(|&vn| !whole(fd, vn) || is_push(fd, vn)) {
        return;
    }
    writes.retain(|&vn| {
        let push = fd.vbank().get(vn).filter(|v| v.get_size() == size && v.has_no_descend()).and_then(|v| v.get_def());
        push.is_none_or(|op| {
            fd.op_destroy(op);
            false
        })
    });
}

/// Is `vn` written by an x86 `push` of a register, `50+r` behind an optional prefix `41`? It alone
/// makes room: a `mov` stores into a frame that is already there.
fn is_push(fd: &Funcdata, vn: VarnodeId) -> bool {
    let arch = fd.get_arch();
    let Some(op) = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|def| fd.obank().get(def)) else { return false };
    let mut code = [0u8; 2];
    (arch.x64_float_lane || arch.x86_32_slots)
        && arch.loader_fill(&mut code, op.get_addr()).is_ok()
        && matches!(code, [0x50..=0x57, _] | [0x41, 0x50..=0x57])
}

/// Is `vn` a copy of what a register holds at entry that neither passes an argument nor is
/// kept for the caller? A stated prototype can leave out a register the function was handed:
/// DWARF does not name i386's `regparm` and `fastcall`. So the model an unstated function
/// gets is asked too.
fn copies_nothing(fd: &Funcdata, vn: VarnodeId) -> bool {
    let register = fd.get_arch().manage().get_space_by_name("register").map(|space| space.get_index());
    let mut parts = vec![vn];
    for _ in 0..8 {
        let Some(vn) = parts.pop() else { return true };
        let Some(v) = fd.vbank().get(vn) else { return false };
        let Some(op) = v.get_def().and_then(|def| fd.obank().get(def)) else {
            let (proto, at, size) = (fd.get_func_proto(), v.get_addr(), v.get_size());
            let nothing = v.is_input()
                && proto.has_model()
                && register.is_some()
                && at.get_space().map(|space| space.get_index()) == register
                && !v.is_unaffected()
                && !proto.possible_input_param(at, size)
                && !fd.get_arch().eval_fp_current().is_some_and(|model| model.possible_input_param(at, size));
            if !nothing {
                return false;
            }
            continue;
        };
        match op.code() {
            OpCode::CPUI_COPY => parts.extend(op.get_in(0)),
            // `rax` in two parts, where a callee's `eax` is what the function returns.
            OpCode::CPUI_PIECE => parts.extend([op.get_in(0), op.get_in(1)].into_iter().flatten()),
            _ => return false,
        }
    }
    parts.is_empty()
}
