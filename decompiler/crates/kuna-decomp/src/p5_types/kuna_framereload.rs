//! (kuna) A float a function reloads from its own frame and returns in a float register (P5).
//!
//! `float get3(void *s, unsigned i) { double d = *(double *)((char *)s + 0x108);
//! return ((float *)&d)[i]; }` spills the double to the frame and picks a half
//! of it with `movss -0x8(%rsp,%rax,4),%xmm0`. The value `xmm0` returns is a
//! LOAD through a frame address, and `protoorder` refuses every float vote for
//! such a value, since the type reaches the frame through the load's pointer.
//! So `kuna_floatreg`'s return vote stayed silent and the function printed
//! `unsigned int get3(..)`, which returns in `eax`.
//!
//! [`reloaded_float`] answers for that one shape in place of the refusal: the
//! value is only reloaded from the frame and handed back (copies, joins, float
//! ops and the RETURN's float register are all that touch it), and the frame
//! memory the load reads holds nothing but floats.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::varnode::Varnode;

/// May the float-register return vote stand for the value whose `family` holds
/// a load through the function's own frame, although `protoorder` refuses it?
/// Every member is made by a copy, a join or a frame load and read only by
/// copies, joins, float ops and a RETURN in a float-class register, so the
/// frame load is all that refuses; and each load's frame memory holds floats
/// ([`frame_holds_floats`]).
pub(crate) fn reloaded_float(data: &Funcdata, family: &[VarnodeId]) -> bool {
    let proto = data.get_func_proto();
    if !proto.has_model() {
        return false;
    }
    let mut loads: Vec<OpId> = Vec::new();
    for &v in family {
        let Some(node) = data.vbank().get(v) else { return false };
        if node.is_type_lock() || node.is_persist() || node.is_input() || in_the_frame(data, node) {
            return false;
        }
        let made = node.get_def().and_then(|d| data.obank().get(d).map(|o| (d, o))).is_some_and(|(d, o)| match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => true,
            OpCode::CPUI_INDIRECT => !o.is_indirect_creation(),
            OpCode::CPUI_LOAD => {
                loads.push(d);
                o.get_in(1).is_some_and(|p| crate::kuna_protoorder::addresses_a_frame_object(data, p))
            }
            _ => false,
        });
        let used = node.descend_iter().all(|r| {
            data.obank().get(r).is_some_and(|o| match o.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT => true,
                OpCode::CPUI_RETURN => {
                    o.get_in(0) != Some(v) && crate::kuna_floatreg::float_class(data, proto.model().output_list(), node)
                }
                code => crate::kuna_floatreg::reads_a_float(code),
            })
        });
        if !made || !used {
            return false;
        }
    }
    !loads.is_empty() && loads.iter().all(|&l| frame_holds_floats(data, l, family))
}

fn in_the_frame(data: &Funcdata, node: &Varnode) -> bool {
    data.get_scope_local().is_some_and(|s| s.get_space_id().get_index() == node.get_space().get_index())
}

/// Does the frame memory the LOAD `load` reads hold only floats?  The memory is
/// the frame Symbol the load's base falls in (the restructure that lays it out
/// runs before every type pass), or the load's own bytes. Every Varnode over it
/// and every other value a frame pointer moves into or out of it must be made
/// and used as a float is (`kuna_floatreg.rs (only_moved_as_a_float)`) and be
/// no narrower than the load: the float reaches the Symbol through the load's
/// pointer, an integer element splits the array into scalars the index reads
/// past, and a float element type does not take in the pieces of a wider word.
/// No call may be handed a pointer into it: `int fd[2]; pipe(fd);` holds what
/// the callee writes, and its declared `int *` would meet a `float` array.
fn frame_holds_floats(data: &Funcdata, load: OpId, family: &[VarnodeId]) -> bool {
    let Some(o) = data.obank().get(load) else { return false };
    let Some(width) = o.get_out().and_then(|x| data.vbank().get(x)).map(|n| n.get_size()) else { return false };
    let Some(scope) = data.get_scope_local() else { return false };
    let space = Rc::clone(scope.get_space_id());
    let Some((base, _)) = o.get_in(1).and_then(|p| frame_offset(data, p)) else { return false };
    let (lo, hi) = extent(data, &space, base, width);
    let start = Address::new(Rc::clone(&space), lo.wrapping_sub(16));
    let end = Address::new(Rc::clone(&space), hi);
    let holds = data.vbank().iter_loc_addr_range(&start, &end).all(|id| {
        let Some(node) = data.vbank().get(id) else { return true };
        let last = node.get_offset().wrapping_add(node.get_size() as uintb);
        if !overlaps(node.get_offset(), last, lo, hi)
            || (node.get_def().is_none() && !node.is_input() && node.descend_iter().next().is_none())
        {
            return true;
        }
        node.get_size() >= width
            && crate::kuna_floatreg::only_moved_as_a_float(data, id)
            && crate::kuna_floatreg::spells_exactly(data, id)
    });
    let reached = |p: VarnodeId| match frame_offset(data, p) {
        Some((at, _)) => at.wrapping_sub(lo) < hi.wrapping_sub(lo),
        None => true,
    };
    let handed_to_a_call = || {
        (0..data.num_calls()).any(|i| {
            data.obank().get(data.get_call_specs(i).get_op()).filter(|op| !op.is_dead()).is_some_and(|op| {
                (1..op.num_input()).filter_map(|s| op.get_in(s)).any(|p| from_the_frame(data, p) && reached(p))
            })
        })
    };
    holds
        && !handed_to_a_call()
        && data.obank().iter_code(OpCode::CPUI_LOAD).chain(data.obank().iter_code(OpCode::CPUI_STORE)).all(|a| {
            let Some(op) = data.obank().get(a).filter(|op| a != load && !op.is_dead()) else { return true };
            let Some(p) = op.get_in(1).filter(|&p| from_the_frame(data, p)) else {
                return true;
            };
            let moved = if op.code() == OpCode::CPUI_LOAD { op.get_out() } else { op.get_in(2) };
            let Some((value, size)) = moved.and_then(|m| data.vbank().get(m).map(|n| (m, n.get_size()))) else {
                return false;
            };
            let reaches = match frame_offset(data, p) {
                Some((at, false)) => overlaps(at, at.wrapping_add(size as uintb), lo, hi),
                Some((at, true)) => at.wrapping_sub(lo) < hi.wrapping_sub(lo),
                None => true,
            };
            !reaches
                || family.contains(&value)
                || (size >= width && crate::kuna_floatreg::only_moved_as_a_float(data, value))
        })
}

/// Is the pointer `ptr` computed from the stack pointer by any arithmetic, not
/// only the additions `protoorder` follows?  AArch64's `bfi` builds an element
/// address as the frame base OR'd with the scaled index.  A walk too long to
/// finish answers yes.
fn from_the_frame(data: &Funcdata, ptr: VarnodeId) -> bool {
    let mut work = vec![ptr];
    let mut seen: Vec<VarnodeId> = Vec::new();
    while let Some(v) = work.pop() {
        if seen.contains(&v) {
            continue;
        }
        if seen.len() >= 64 {
            return true;
        }
        seen.push(v);
        let Some(node) = data.vbank().get(v) else { continue };
        if node.is_spacebase() && !node.is_constant() {
            return true;
        }
        let Some(o) = node.get_def().and_then(|d| data.obank().get(d)) else { continue };
        if !matches!(o.code(), OpCode::CPUI_LOAD | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER) {
            let n = if o.code() == OpCode::CPUI_INDIRECT { 1 } else { o.num_input() };
            work.extend((0..n).filter_map(|i| o.get_in(i)));
        }
    }
    false
}

/// Does `[off, last)` overlap `[lo, hi)` in one wrapping space?
fn overlaps(off: uintb, last: uintb, lo: uintb, hi: uintb) -> bool {
    off.wrapping_sub(lo) < hi.wrapping_sub(lo) || lo.wrapping_sub(off) < last.wrapping_sub(off)
}

/// The frame bytes a `width`-byte load at the frame offset `base` stands for:
/// those of the frame Symbol over it and the load's own.
fn extent(data: &Funcdata, space: &Rc<kuna_base::space::AddrSpace>, base: uintb, width: int4) -> (uintb, uintb) {
    let own = (base, base.wrapping_add(width as uintb));
    let Some(scope) = data.get_scope_local() else { return own };
    let db = scope.database();
    let at = Address::new(Rc::clone(space), base);
    let Some(eref) = db.find_overlap(scope.scope_id(), &at, width) else { return own };
    let entry = db.entry(scope.scope_id(), eref);
    let first = entry.get_addr().get_offset().min(base);
    let last = entry.get_addr().get_offset().wrapping_add(entry.get_size() as uintb);
    (first, if last.wrapping_sub(first) >= own.1.wrapping_sub(first) { last } else { own.1 })
}

/// The frame offset the pointer `ptr` starts from, and whether a computed index
/// moves it from there: the constants added along copies, casts and additions
/// down to the stack pointer's input. `None` where the walk meets anything else.
fn frame_offset(data: &Funcdata, ptr: VarnodeId) -> Option<(uintb, bool)> {
    let mut cur = ptr;
    let mut off: uintb = 0;
    let mut indexed = false;
    for _ in 0..16 {
        let node = data.vbank().get(cur)?;
        if node.is_spacebase() && !node.is_constant() && node.is_input() {
            return Some((off, indexed));
        }
        let o = data.obank().get(node.get_def()?)?;
        let constant = |k: int4| o.get_in(k).and_then(|i| data.vbank().get(i)).filter(|n| n.is_constant()).map(|n| n.get_offset());
        cur = match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => o.get_in(0)?,
            OpCode::CPUI_PTRSUB => {
                off = off.wrapping_add(constant(1)?);
                o.get_in(0)?
            }
            OpCode::CPUI_PTRADD => {
                match constant(1).zip(constant(2)) {
                    Some((i, e)) => off = off.wrapping_add(i.wrapping_mul(e)),
                    None => indexed = true,
                }
                o.get_in(0)?
            }
            OpCode::CPUI_INT_SUB => {
                off = off.wrapping_sub(constant(1)?);
                o.get_in(0)?
            }
            OpCode::CPUI_INT_ADD => {
                let (a, b) = (o.get_in(0)?, o.get_in(1)?);
                if let Some(k) = constant(1) {
                    off = off.wrapping_add(k);
                    a
                } else if let Some(k) = constant(0) {
                    off = off.wrapping_add(k);
                    b
                } else {
                    indexed = true;
                    match (
                        crate::kuna_protoorder::addresses_a_frame_object(data, a),
                        crate::kuna_protoorder::addresses_a_frame_object(data, b),
                    ) {
                        (true, false) => a,
                        (false, true) => b,
                        _ => return None,
                    }
                }
            }
            _ => return None,
        };
    }
    None
}
