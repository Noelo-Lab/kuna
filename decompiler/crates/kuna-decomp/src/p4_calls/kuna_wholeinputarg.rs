//! (kuna) A stated parameter the caller hands on whole to a call is passed
//! whole.
//!
//! When an 8-byte incoming `x0` also has a 4-byte reader, such as the `w0` of a
//! stated `unsigned int` return, heritage splits the register and a call's
//! trial at `x0` covers only the low piece, read as `SUBPIECE(x0(i),0)`. That
//! read is heritage's own, not an instruction, yet the call took the piece as
//! its argument, either because the SUBPIECE passes the realistic-ancestor test
//! or because `fillinMap` filled it as a hole below a later argument. The
//! callee then received the caller's pointer cut to the return width: an
//! AArch64 PLT veneer stated as `unsigned sample(struct Item *p)` printed
//! `(*dat_20000)((int)p)`. Once the trials are mapped, a used trial at a
//! non-variadic call that is such a piece of a parameter the caller's locked
//! prototype states in exactly that register is widened to the register, so
//! the call passes `p`. A parameter stated with its size alone (`undefined8`) is
//! a word in that register like any other and is passed whole too:
//! `runtime.chanrecv2(c,v1)` in a Go function returning `bool`, not
//! `runtime.chanrecv2(byte(c),v1)`. Which trials are arguments is left as it was. A
//! variadic call keeps the width its format gave, a recovered, narrower or
//! aggregate parameter keeps the piece, and so does a callee whose own
//! recovered prototype reads less of the register.
//!
//! A caller that itself reads only part of a register it never writes and hands it on
//! loses the rest too: `movzwl %si,%eax; ..; call g` passed `(unsigned short)a1` to a `g`
//! that reads `esi`. Where the callee's recovered parameter is the wider register,
//! [`widen_to_callee`] makes that the caller's incoming value. A branch on `a0 == 0` for
//! such a part says nothing about the rest, so [`callee_reads_more`] keeps the 0 out of the call.

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_class, type_metatype};
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

/// Widen each used trial of the non-variadic call `fc` whose value is the low
/// piece of a stated parameter of the caller, untouched in its register, to
/// that register, where the register is exactly the general-purpose entry the
/// trial was mapped to. Runs after `fillinMap`, before the inputs are built.
pub fn widen(fc: &mut FuncCallSpecs, data: &mut Funcdata) {
    if !fc.proto().has_model() || fc.is_dotdotdot() || !data.get_func_proto().is_input_locked() {
        return;
    }
    let op = fc.get_op();
    for i in 0..fc.active_input().get_num_trials() {
        let trial = fc.active_input().get_trial(i);
        if !trial.is_used() || trial.is_unref() {
            continue;
        }
        let slot = trial.get_slot();
        let Some((piece, whole, addr, size)) = incoming_whole(fc, data, i) else { continue };
        let others_overlap = (0..fc.active_input().get_num_trials()).any(|j| {
            let other = fc.active_input().get_trial(j);
            j != i && data.vbank().get(whole).is_some_and(|w| w.intersects_range(other.get_address(), other.get_size()))
        });
        if others_overlap {
            continue;
        }
        if data.op_set_input(op, whole, slot).is_err() {
            if data.op_set_input(op, piece, slot).is_err() {
                fc.get_active_input().get_trial_mut(i).mark_no_use();
            }
            continue;
        }
        fc.get_active_input().get_trial_mut(i).set_address(addr, size);
    }
}

/// Widen each argument that is the low part of an incoming register the caller never wrote
/// to the parameter the callee was recovered to read there. Runs once the argument lists
/// are final. Returns the number of arguments changed.
pub fn widen_to_callee(data: &mut Funcdata) -> int4 {
    let mut found = Vec::new();
    if data.get_func_proto().is_input_locked() {
        return 0;
    }
    for at in 0..data.num_calls() {
        let fc = data.get_call_specs(at);
        let Some(call) = data.obank().get(fc.get_op()).filter(|call| !call.is_dead()) else { continue };
        if !fc.proto().has_model() || fc.is_dotdotdot() || fc.proto().is_input_locked() || fc.get_entry_address().is_invalid() {
            continue;
        }
        let Some(stated) = data.kuna_protoorder_types(fc.get_entry_address()) else { continue };
        for slot in 1..call.num_input() {
            let Some(part) = call.get_in(slot).and_then(|vn| data.vbank().get(vn)).filter(|vn| !vn.is_type_lock()) else { continue };
            // The register itself, or the byte or two that heritage cut off it in place. Four bytes may be
            // what a forwarder means to pass.
            let cut_from = part.get_def().and_then(|def| data.obank().get(def)).filter(|def| def.code() == OpCode::CPUI_SUBPIECE && part.get_size() < 4).and_then(|def| {
                let skipped = data.vbank().get(def.get_in(1)?)?.get_offset();
                let whole = def.get_in(0)?;
                data.vbank().get(whole).is_some_and(|vn| skipped == 0 && vn.is_input() && vn.get_addr() == part.get_addr() && !vn.get_space().is_big_endian()).then_some(whole)
            });
            if !part.is_input() && cut_from.is_none() {
                continue;
            }
            // `f(p,(unsigned char)a0)` cuts `r0` for the parameter in `r1`: only the argument's own register counts.
            let place = fc.proto().get_param(slot - 1).map(|param| param.get_address())
                .or_else(|| stated.inputs.get(slot as usize - 1).map(|(at, _, _)| at.clone()));
            let wider = stated.inputs.iter().find(|(whole, width, ct)| {
                *width > part.get_size()
                    && place.as_ref() == Some(whole)
                    && (matches!(ct.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT)
                        || *width == 4 && ct.get_metatype() == type_metatype::TYPE_UNKNOWN
                        || part.get_size() < 4 && ct.get_metatype() == type_metatype::TYPE_PTR)
                    && fc.proto().model().input().get_entry().iter().any(|entry| {
                        entry.get_type() == type_class::TYPECLASS_GENERAL
                            && *width <= entry.get_size()
                            && entry.justified_contain(whole, *width) == 0
                            && entry.justified_contain(part.get_addr(), part.get_size()) == 0
                    })
            });
            let register = |whole: &Address, width: int4| {
                let entries = fc.proto().model().input().get_entry();
                entries.iter().filter(|entry| entry.justified_contain(whole, width) == 0).map(|entry| entry.get_size()).max().unwrap_or(width)
            };
            found.extend(wider.map(|(whole, width, _)| (fc.get_op(), slot, whole.clone(), *width, register(whole, *width), cut_from)));
        }
    }
    let mut changed = 0;
    for (call, slot, whole, width, register, cut_from) in found {
        let cut_from = cut_from.and_then(|vn| Some((vn, data.vbank().get(vn)?.get_size()))).filter(|&(_, size)| size >= width);
        if let Some((all, size)) = cut_from {
            let value = if size == width { Some(all) } else { low_part(data, all, width, call) };
            changed += int4::from(value.is_some_and(|value| data.op_set_input(call, value, slot).is_ok()));
            continue;
        }
        // A copy of the register that nothing reads any more is in the way.
        for wider in [4, 8].into_iter().filter(|&wider| wider > width) {
            if let Some(unread) = data.find_varnode_input(wider, &whole).filter(|&vn| data.vbank().get(vn).is_some_and(|v| v.has_no_descend())) {
                let _ = data.delete_varnode(unread);
            }
        }
        let mut input = data.find_varnode_input(width, &whole);
        if input.is_none() && data.adjust_input_varnodes(&whole, width).is_ok() {
            input = data.find_varnode_input(width, &whole);
        }
        // Another part of the register is read as well, so take all of it.
        if input.is_none() && !whole.is_big_endian() && (data.find_varnode_input(register, &whole).is_some() || data.adjust_input_varnodes(&whole, register).is_ok()) {
            input = data.find_varnode_input(register, &whole).and_then(|all| low_part(data, all, width, call));
        }
        let Some(input) = input else { continue };
        changed += int4::from(data.op_set_input(call, input, slot).is_ok());
    }
    changed
}

/// Is `vn` part of an incoming register that `call` hands on in place, to a callee that was
/// recovered to read more of it?
pub fn callee_reads_more(data: &Funcdata, call: OpId, vn: VarnodeId) -> bool {
    let Some(part) = data.vbank().get(vn) else { return false };
    let cut_from_input = || {
        let def = data.obank().get(part.get_def()?).filter(|def| def.code() == OpCode::CPUI_SUBPIECE)?;
        data.vbank().get(def.get_in(0)?).map(|whole| whole.is_input() && whole.get_addr() == part.get_addr())
    };
    if !part.is_input() && cut_from_input() != Some(true) {
        return false;
    }
    let Some(fc) = (0..data.num_calls()).map(|at| data.get_call_specs(at)).find(|fc| fc.get_op() == call) else { return false };
    if fc.get_entry_address().is_invalid() || fc.proto().is_input_locked() {
        return false;
    }
    let Some(slot) = data.obank().get(call).map(|op| op.get_slot(vn)) else { return false };
    let trials = fc.active_input();
    let in_place = (0..trials.get_num_trials()).map(|i| trials.get_trial(i)).any(|trial| trial.get_slot() == slot && trial.get_address() == part.get_addr());
    in_place && data.kuna_protoorder_types(fc.get_entry_address()).is_some_and(|stated| {
        stated.inputs.iter().any(|(at, width, _)| at == part.get_addr() && *width > part.get_size())
    })
}

/// The low `width` bytes of `all`, taken in front of `call`.
fn low_part(data: &mut Funcdata, all: VarnodeId, width: int4, call: OpId) -> Option<VarnodeId> {
    let at = data.obank().get(call)?.get_addr().clone();
    let cut = data.new_op(2, at);
    data.op_set_opcode_code(cut, OpCode::CPUI_SUBPIECE);
    let skip = data.new_constant(4, 0);
    data.op_set_input(cut, all, 0).ok()?;
    data.op_set_input(cut, skip, 1).ok()?;
    let low = data.new_unique_out(width, cut).ok()?;
    data.op_insert_before(cut, call);
    Some(low)
}

/// The piece trial `i` of `fc` reads and the incoming register it is the low
/// piece of, with that register's storage, when the register holds a pointer,
/// an integer or a word of stated size alone that the caller states as its
/// parameter, is exactly the general-purpose entry of the trial, and the callee
/// states no narrower parameter there.
fn incoming_whole(fc: &FuncCallSpecs, data: &Funcdata, i: int4) -> Option<(VarnodeId, VarnodeId, Address, int4)> {
    let trial = fc.active_input().get_trial(i);
    let call = data.obank().get(fc.get_op())?;
    let piece_id = call.get_in(trial.get_slot())?;
    let piece = data.vbank().get(piece_id)?;
    if piece.get_addr() != trial.get_address() || piece.get_size() != trial.get_size() {
        return None;
    }
    let def = data.obank().get(piece.get_def()?)?;
    if def.code() != OpCode::CPUI_SUBPIECE || data.vbank().get(def.get_in(1)?)?.get_offset() != 0 {
        return None;
    }
    let whole_id = def.get_in(0)?;
    let whole = data.vbank().get(whole_id)?;
    if !whole.is_input() || whole.is_written() || whole.get_size() <= piece.get_size() {
        return None;
    }
    if whole.get_addr().get_space().map(|s| s.get_type()) != Some(spacetype::IPTR_PROCESSOR) {
        return None;
    }
    let proto = data.get_func_proto();
    let stated = (0..proto.num_params())
        .filter_map(|p| proto.get_param(p))
        .any(|p| {
            &p.get_address() == whole.get_addr()
                && p.get_size() == whole.get_size()
                && p.get_type().is_some_and(|t| {
                    matches!(t.get_metatype(), type_metatype::TYPE_PTR
                        | type_metatype::TYPE_INT
                        | type_metatype::TYPE_UINT
                        | type_metatype::TYPE_UNKNOWN)
                })
        });
    if !stated || callee_reads_narrower(fc, data, whole) {
        return None;
    }
    let entry = fc.proto().model().input().get_entry().get(trial.get_entry()?)?;
    let register_entry = entry.get_type() == type_class::TYPECLASS_GENERAL
        && entry.get_size() == whole.get_size()
        && entry.justified_contain(whole.get_addr(), whole.get_size()) == 0
        && entry.justified_contain(piece.get_addr(), piece.get_size()) == 0;
    register_entry.then(|| (piece_id, whole_id, whole.get_addr().clone(), whole.get_size()))
}

/// Does the callee's own recovered prototype (stated by `protoorder`) take a
/// parameter narrower than `whole` in `whole`'s register?
fn callee_reads_narrower(fc: &FuncCallSpecs, data: &Funcdata, whole: &crate::varnode::Varnode) -> bool {
    let entry = fc.get_entry_address();
    if entry.is_invalid() {
        return false;
    }
    data.kuna_protoorder_types(entry).is_some_and(|stated| {
        stated.inputs.iter().any(|(addr, size, _)| *size < whole.get_size() && whole.intersects_range(addr, *size))
    })
}
