//! (kuna) A call through a register loaded from an import slot takes the
//! import's declaration when `ActionDeindirect` resolves it.
//!
//! `ActionDefaultParams` gives a call the parameters a library table parks on
//! an import (`win32sigs`, the libc tables) when it sees the import before
//! heritage: a direct call, or x86's `call [slot]`
//! ([`crate::p4_calls::kuna_slotargs`]). A compiler that calls one import more
//! than once loads its slot into a register and calls through that
//! (`mov rbx,[__imp_X]; call rbx`, `mov esi,[__imp_X]; call esi`, gcc -O0's
//! `mov eax,[__imp_X]; call eax`), and such a call resolves only in
//! `ActionDeindirect`, which merged the symbol's unlocked prototype. The
//! declaration reached the call only when some other change restarted the
//! function and the re-flow built the call direct.
//!
//! The resolution now hands `deindirect` what `call [slot]` takes: the
//! declared parameters, locked, with the result left to recovery, only where
//! the slot is the import's own FunctionSymbol (a data declaration at the slot
//! shadows it, as for the early query), and only when every declared stack
//! parameter is a slot the caller wrote for this call. That walk reads raw
//! p-code, so [`note_backing`] records its answer for every call through a
//! register before heritage.
//!
//! The declared pop becomes the call's where the caller pushed the arguments,
//! since the solver reads an unresolved call's pop off the push run and
//! credits a `__cdecl` callee with popping them (msvcrt's `free` called twice
//! through ESI before one `add esp,8` read the second call's argument from the
//! wrong slot), and where the declaration's model states the pop itself. A
//! `__stdcall` pop computed from the parameter list of a call whose caller
//! writes its arguments into a fixed frame with `mov [esp+k]` is not taken:
//! the solver reads it off the `sub esp,n` after the call, and a stated pop
//! there changed its reading of the next undeclared call and moved every later
//! frame offset by 16 bytes. A declaration under another model whose storage
//! and effects match the call's own (x86-32's `__cdecl` against the default
//! `__stdcall`) is laid out under the call's model, so resolving it does not
//! restart the function. `late_restriction` moves the call's arguments onto
//! the declaration in place; where it cannot, the function restarts with the
//! call direct, as for any locked callee.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::int4;

use crate::fspec::{FuncProto, ProtoModel, PrototypePieces};
use crate::funcdata::Funcdata;

/// The locked prototype `pieces` declare for call spec `i`, laid out under the
/// model a declaration of that callee takes, with its stated pop resolved.
pub(crate) fn seed(
    data: &Funcdata,
    i: int4,
    pieces: &PrototypePieces,
    callee_model: Option<Rc<ProtoModel>>,
) -> Option<FuncProto> {
    let arch = data.get_arch();
    let types = arch.types()?;
    let void_ty = types.get_type_void().ok()?;
    let dfp = arch.default_fp()?.clone();
    let named = callee_model.is_some();
    let evidence =
        crate::p4_calls::kuna_calleepurge::PopEvidence::of_declared_call(data.get_call_specs(i), named);
    let seed_model = callee_model
        .or_else(|| {
            crate::kuna_armfloatreturn::declared_helper_model(arch, &pieces.name)
                .or_else(|| crate::kuna_armfloatreturn::declared_helper_model(arch, data.get_call_specs(i).get_name()))
        })
        .or_else(|| crate::kuna_typedcallabi::undeclared_model(arch, pieces))
        .or_else(|| crate::kuna_armfloatreturn::helper_model(arch, &pieces.name))
        .unwrap_or(dfp);
    let mut fp = FuncProto::new();
    fp.seed_locked_from_pieces(pieces, seed_model, void_ty, types, arch.manage()).ok()?;
    crate::p4_calls::kuna_calleeprotostack::resolve_declared_extra_pop(&mut fp, evidence, named);
    Some(fp)
}

/// Record, before heritage, which argument slots the caller wrote for call
/// spec `i` when it calls through a register. The walk
/// [`crate::p4_calls::kuna_slotargs::backed`] makes reads the raw p-code,
/// which heritage has rewritten by the time `ActionDeindirect` resolves the
/// register.
pub fn note_backing(data: &mut Funcdata, i: int4) {
    let fc = data.get_call_specs(i);
    let arch = data.get_arch();
    if fc.proto().is_input_locked() || (arch.callee_protos.is_empty() && arch.remote_scope.is_none()) {
        return;
    }
    let Some(stack) = arch.manage().get_stack_space() else { return };
    let Some(registers) = stack.get_spacebase(0).ok().and_then(|sp| sp.space.as_ref().map(|s| s.get_index())) else {
        return;
    };
    let op = fc.get_op();
    let through_register = crate::p4_calls::coreaction_protos::indirect_target_slot(data, op)
        .is_some_and(|(target, _, _)| target.get_space().is_some_and(|s| s.get_index() == registers));
    if through_register {
        let backing = crate::p4_calls::kuna_slotargs::backing(data, op, fc.proto());
        data.get_call_specs_mut(i).set_register_call_backing(backing);
    }
}

/// The memory slot the register a CALLIND `call_op` jumps through was last
/// loaded from in the call's own block, through register and temporary
/// copies: gcc -O0's `mov eax,[__imp_X]; call eax`. Reads raw p-code.
pub(crate) fn register_slot(data: &Funcdata, call_op: crate::context::OpId) -> Option<Address> {
    use kuna_num::opcodes::OpCode;
    let (target, size, _) = crate::p4_calls::coreaction_protos::indirect_target_slot(data, call_op)?;
    let arch = data.get_arch();
    let ram = arch.manage().get_default_data_space()?.get_index();
    let (mut at, mut size) = (target, size);
    let mut first = call_op;
    let call_addr = data.obank().get(call_op)?.get_addr().clone();
    while let Some(prev) = data.obank().get(first)?.basic_neighbours().0 {
        if data.obank().get(prev)?.get_addr() != &call_addr {
            break;
        }
        first = prev;
    }
    let mut cur = data.obank().get(first)?.basic_neighbours().0;
    for _ in 0..64 {
        let op = data.obank().get(cur?)?;
        cur = op.basic_neighbours().0;
        if matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER) {
            return None;
        }
        let Some(out) = op.get_out().and_then(|v| data.vbank().get(v)) else { continue };
        let same_space = out.get_space().get_index() == at.get_space()?.get_index();
        let (lo, hi) = (out.get_offset(), out.get_offset().wrapping_add(out.get_size() as u64));
        if !same_space || hi <= at.get_offset() || at.get_offset().wrapping_add(size as u64) <= lo {
            continue;
        }
        if out.get_addr() != &at || out.get_size() != size {
            return None;
        }
        match op.code() {
            OpCode::CPUI_COPY => {
                let src = data.vbank().get(op.get_in(0)?)?;
                if src.is_constant() {
                    return None;
                }
                if src.get_space().get_index() == ram {
                    return Some(src.get_addr().clone());
                }
                (at, size) = (src.get_addr().clone(), src.get_size());
            }
            OpCode::CPUI_LOAD => {
                let space_id = data.vbank().get(op.get_in(0)?)?;
                let pointer = data.vbank().get(op.get_in(1)?)?;
                if !space_id.is_constant() || !pointer.is_constant() {
                    return None;
                }
                let space = Rc::clone(arch.manage().get_space(space_id.get_offset() as int4)?);
                let offset = space.wrap_offset(pointer.get_offset());
                return Some(Address::new(space, offset));
            }
            _ => return None,
        }
    }
    None
}

/// The declaration of the import at `slot` that call spec `i`, an unlocked
/// CALLIND resolved to `name` at that slot, takes on de-indirection.
pub fn declared(data: &Funcdata, i: int4, slot: &Address, name: &str) -> Option<Rc<FuncProto>> {
    let fc = data.get_call_specs(i);
    if fc.proto().is_input_locked() {
        return None;
    }
    let arch = data.get_arch();
    let usepoint = data.obank().get(fc.get_op())?.get_addr().clone();
    let size = slot.get_space()?.get_addr_size() as int4;
    if !matches!(arch.query_indirect_slot_type(slot, size, &usepoint), Some(crate::context::IndirectSlotType::FunctionCode)) {
        return None;
    }
    let declared = arch.callee_proto_pieces(slot)?;
    let pieces = crate::p4_calls::kuna_slotargs::input_only(declared.clone());
    let mut fp = seed(data, i, &pieces, arch.callee_proto_model(slot))?;
    let mut pushed = false;
    if let Some(stack) = arch.manage().get_stack_space() {
        if !crate::p4_calls::kuna_slotargs::stack_params(stack, &fp).is_empty() {
            let backing = fc.register_call_backing()?;
            if !backing.backs(stack, &fp) {
                return None;
            }
            pushed = backing.pushes(stack, &fp);
        }
    }
    let declared_pop = fp.get_extra_pop();
    let stated = pushed || fp.model().get_extra_pop() != crate::fspec::EXTRAPOP_UNKNOWN;
    let model = crate::kuna_armfloatreturn::helper_model(arch, name).or_else(|| arch.eval_fp_called().cloned())?;
    if !fp.is_model_locked() && !fp.has_matching_model(&model) {
        fp.set_model(Some(model));
    }
    if fc.proto().has_model() && !fp.model().is_compatible(fc.proto().model()) {
        if let Some(moved) = under_site_model(data, &declared, &pieces, &fp, fc.proto().model()) {
            fp = moved;
        }
    }
    let pop = if stated { declared_pop } else { fc.proto().get_extra_pop() };
    match arch.query_function_extra_pop(slot) {
        Some(expop) => arch.apply_function_extra_pop(&mut fp, expop),
        None => fp.set_extra_pop(pop),
    }
    Some(Rc::new(fp))
}

/// The declaration `pieces` laid out under `site`, the model the call already
/// has, when that moves nothing but the pop: the models have the same effects,
/// and every parameter of `fp` and the return `declared` states keep their
/// storage. x86-32's `__cdecl` and `__stdcall` differ only in who pops.
fn under_site_model(
    data: &Funcdata,
    declared: &PrototypePieces,
    pieces: &PrototypePieces,
    fp: &FuncProto,
    site: &Rc<ProtoModel>,
) -> Option<FuncProto> {
    let (ours, theirs) = (fp.model().effect_list(), site.effect_list());
    let same_effects = ours.len() == theirs.len()
        && ours.iter().zip(theirs).all(|(a, b)| {
            a.get_type() == b.get_type() && a.get_address() == b.get_address() && a.get_size() == b.get_size()
        });
    if !same_effects {
        return None;
    }
    let arch = data.get_arch();
    let types = arch.types()?;
    let void = types.get_type_void().ok()?;
    let laid = |model: &Rc<ProtoModel>, pieces: &PrototypePieces| {
        let mut proto = FuncProto::new();
        proto.seed_locked_from_pieces(pieces, Rc::clone(model), void.clone(), types, arch.manage()).ok().map(|()| proto)
    };
    let same = |a: &FuncProto, b: &FuncProto| {
        a.num_params() == b.num_params()
            && (0..a.num_params()).all(|j| match (a.get_param(j), b.get_param(j)) {
                (Some(x), Some(y)) => x.get_address() == y.get_address() && x.get_size() == y.get_size(),
                _ => false,
            })
    };
    let (with_ours, with_theirs) = (laid(fp.model(), declared)?, laid(site, declared)?);
    let (o, t) = (with_ours.get_output(), with_theirs.get_output());
    if o.get_address() != t.get_address() || o.get_size() != t.get_size() {
        return None;
    }
    let moved = laid(site, pieces)?;
    same(&moved, fp).then_some(moved)
}

