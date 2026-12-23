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
//! declared parameters, locked, with the result left to recovery (the whole
//! declaration at an ELF code import's GOT slot, as at its PLT stub), only
//! where the slot is the import's own FunctionSymbol (a data declaration at
//! the slot shadows it, as for the early query), and only when every declared
//! stack parameter is a slot the caller wrote for this call. That walk reads
//! raw p-code, so [`note_backing`] records its answer before heritage for
//! every call through a register or through a word loaded at a register's
//! address (i386 PIC code's `call *f@GOT(%ebx)`).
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
/// spec `i` when it calls through a register, or through a word its own
/// instruction loads at an address a register holds (i386 PIC code's `call
/// *f@GOT(%ebx)`). The walk [`crate::p4_calls::kuna_slotargs::backed`] makes
/// reads the raw p-code, which heritage has rewritten by the time
/// `ActionDeindirect` resolves the register.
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
    if through_register || loads_through_pointer(data, op) {
        let backing = crate::p4_calls::kuna_slotargs::backing(data, op, fc.proto());
        data.get_call_specs_mut(i).set_register_call_backing(backing);
    }
}

/// Is the target of the CALLIND `call_op` a word its own instruction loads
/// through a pointer that is not a constant? Reads raw p-code, where the
/// temporary the call reads may not yet be linked to the `LOAD` that fills it.
fn loads_through_pointer(data: &Funcdata, call_op: crate::context::OpId) -> bool {
    use kuna_num::opcodes::OpCode;
    let loaded = |op: &crate::op::PcodeOp| {
        op.code() == OpCode::CPUI_LOAD
            && op.get_in(1).and_then(|p| data.vbank().get(p)).is_some_and(|p| !p.is_constant())
    };
    let Some(call) = data.obank().get(call_op) else { return false };
    if call.code() != OpCode::CPUI_CALLIND {
        return false;
    }
    let Some(target) = call.get_in(0).and_then(|v| data.vbank().get(v)) else { return false };
    if let Some(def) = target.get_def() {
        return data.obank().get(def).is_some_and(loaded);
    }
    if target.is_constant() || target.get_space().get_type() != kuna_base::space::spacetype::IPTR_INTERNAL {
        return false;
    }
    let (mut addr, mut size, insn) = (target.get_addr().clone(), target.get_size(), call.get_addr().clone());
    let mut cur = call_op;
    loop {
        if data.obank().get(cur).is_none_or(|o| o.is_instruction_start()) {
            return false;
        }
        let Some(prev) = data.obank().dead_prev(cur).or_else(|| data.obank().op_before(cur)) else { return false };
        cur = prev;
        let Some(op) = data.obank().get(cur) else { return false };
        if op.get_addr() != &insn {
            return false;
        }
        if !op.get_out().and_then(|v| data.vbank().get(v)).is_some_and(|v| v.get_addr() == &addr && v.get_size() == size) {
            continue;
        }
        // Through a chain of temporary copies, as `loaded_slot` follows one.
        match op.get_in(0).and_then(|v| data.vbank().get(v)) {
            Some(src)
                if op.code() == OpCode::CPUI_COPY
                    && src.get_space().get_type() == kuna_base::space::spacetype::IPTR_INTERNAL =>
            {
                (addr, size) = (src.get_addr().clone(), src.get_size());
            }
            _ => return loaded(op),
        }
    }
}

/// The ELF import (`Architecture::loader_call_imports`) the call `fc` goes
/// to: a direct call's callee, or the code import whose GOT slot a call
/// through a register loads its target from. AArch64 `-fno-plt` code loads
/// the slot in instructions of its own (`adrp x4,:got:f; ldr x4,[x4,
/// :got_lo12:f]; blr x4`), and the call's trials are scored before constant
/// propagation folds that address and `ActionDeindirect` makes the call
/// direct, so the address is read off the `LOAD` here: a constant, or sums
/// and copies of constants.
pub(crate) fn elf_import_callee(data: &Funcdata, fc: &crate::fspec::FuncCallSpecs) -> Option<Address> {
    use kuna_num::opcodes::OpCode;
    let imports = &data.get_arch().loader_call_imports;
    let call = data.obank().get(fc.get_op())?;
    let slot = match call.code() {
        OpCode::CPUI_CALL => fc.get_entry_address().clone(),
        OpCode::CPUI_CALLIND => {
            let mut vn = call.get_in(0)?;
            let mut slot = None;
            for _ in 0..8 {
                let v = data.vbank().get(vn)?;
                let Some(def) = v.get_def() else {
                    if v.is_persist() {
                        slot = Some(v.get_addr().clone());
                    }
                    break;
                };
                let op = data.obank().get(def)?;
                match op.code() {
                    OpCode::CPUI_COPY => vn = op.get_in(0)?,
                    OpCode::CPUI_LOAD => {
                        let space_id = data.vbank().get(op.get_in(0)?)?;
                        if !space_id.is_constant() {
                            return None;
                        }
                        let space = Rc::clone(data.get_arch().manage().get_space(space_id.get_offset() as int4)?);
                        let offset = space.wrap_offset(constant_value(data, op.get_in(1)?, 4)?);
                        slot = Some(Address::new(space, offset));
                        break;
                    }
                    _ => return None,
                }
            }
            slot?
        }
        _ => return None,
    };
    (!slot.is_invalid() && imports.contains(&slot)).then_some(slot)
}

/// The value of `vn` when it is a constant, or copies and sums of constants
/// within `depth` ops.
fn constant_value(data: &Funcdata, vn: crate::context::VarnodeId, depth: u32) -> Option<u64> {
    use kuna_num::opcodes::OpCode;
    let v = data.vbank().get(vn)?;
    if v.is_constant() {
        return Some(v.get_offset());
    }
    let op = data.obank().get(v.get_def().filter(|_| depth > 0)?)?;
    match op.code() {
        OpCode::CPUI_COPY => constant_value(data, op.get_in(0)?, depth - 1),
        OpCode::CPUI_INT_ADD => Some(
            constant_value(data, op.get_in(0)?, depth - 1)?.wrapping_add(constant_value(data, op.get_in(1)?, depth - 1)?),
        ),
        _ => None,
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
    // An ELF code import's GOT slot takes the whole declaration, as a direct
    // call to its PLT stub does.
    let pieces = if arch.loader_call_imports.contains(slot) {
        declared.clone()
    } else {
        crate::p4_calls::kuna_slotargs::input_only(declared.clone())
    };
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

/// The undeclared import at `slot` with the pop of the `__cdecl` the analysis
/// tier bound it to (a Microsoft C runtime's export,
/// [`crate::Architecture::loader_proto_models`]), where its own prototype,
/// `proto`, leaves the pop unknown: a `mov ebx,[rand]; call ebx` resolved
/// after the calls took their models. Only the pop changes, so the call keeps
/// its model and resolving it does not restart the function; the stack solve
/// that follows reads the pop as exact rather than guessing it off the pushes.
/// In a function that keeps a declared pop its callee's code contradicts, the
/// pop stays a guess, as a direct call's does there
/// ([`crate::p4_calls::kuna_calleeprotostack::settle_declared_pops`]).
pub fn bound_pop(data: &Funcdata, slot: &Address, proto: &FuncProto) -> Option<Rc<FuncProto>> {
    if proto.is_input_locked()
        || proto.get_extra_pop() != crate::fspec::EXTRAPOP_UNKNOWN
        || crate::p4_calls::kuna_calleeprotostack::keeps_contradicted_pop(data)
    {
        return None;
    }
    let model = data.get_arch().bound_proto_model(slot).filter(|m| m.get_name() == "__cdecl")?;
    let mut fp = FuncProto::new();
    fp.copy(proto);
    fp.set_extra_pop(model.get_extra_pop());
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

