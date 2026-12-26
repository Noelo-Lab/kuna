//! (kuna) Read a declared callee's stack contract off its prototype instead of
//! guessing it from the caller's push run.
//!
//! # The gap
//!
//! A prototype that is locked says two things about the stack, and kuna acted on
//! neither.
//!
//! **How much the callee pops.** `FuncProto::resolveExtraPop` (`fspec.cc`) turns
//! a locked parameter list into the `4 + <stack argument bytes>` a callee-cleans
//! convention takes off the stack, and it is the only thing that can answer for
//! a model whose own `<prototype extrapop="unknown">` declines to. Nothing in
//! the tree called it, so a locked prototype left the call at
//! `extrapop_unknown`, `StackSolver` fell through to a guess, and
//! [`crate::p6_variables::kuna_calleepop`]'s guess reads the push run in front of
//! the call. That run is not always the callee's: a Win32 image stages the
//! arguments of one API and calls a second, argument-less one in the middle of
//! the run, and every staged push is then credited to the wrong callee. The
//! error does not stay local — the solver latches its answer into `INT_ADD sp,
//! #c` at every later reference, so the outer call's own stack arguments land at
//! offsets nothing wrote and it renders with the three arguments pushed after the
//! inner call and none of the four pushed before it.
//!
//! **How much of the CALLER's stack it can touch.** `Heritage::guardCalls`
//! (`heritage.cc:1444`) asks the prototype what the call does to every heritaged
//! range and gets `unknown_effect` for the whole stack, so an INDIRECT is planted
//! over each of the caller's slots. That is the honest answer for an unknown
//! callee. For one with a locked, non-variadic prototype it is not: a slot above
//! the callee's own parameter area is the caller's, and the callee can reach it
//! only through a pointer. The planted INDIRECT is what stops the staged value
//! from reaching the call it was staged for, so the argument renders as a local
//! assigned on the line before instead of the constant or `&local` in the source.
//!
//! # The mechanism
//!
//! Both halves are the same claim — *the declared prototype is the truth about
//! this callee's stack* — and both are declined wherever that claim is not
//! evidence.
//!
//! * **The pop.** Only for a prototype that is input-locked, and only where the
//!   MODEL leaves its extrapop unknown. A spec that states its own extrapop
//!   (`x86gcc.cspec`'s `__cdecl extrapop="4"`, x86-64, every RISC spec) already
//!   has the exact answer and is left alone — recomputing it from the parameter
//!   list there would claim a `__cdecl` callee cleans its own arguments. A
//!   prototype the flow copied whole from the callee's symbol (a `prototype`
//!   directive, `parse line`, a demangled or host-declared signature) is
//!   resolved too, but only when its declaration NAMED the convention: one
//!   that names none is laid out under the default model, which on x86 Windows
//!   is `__stdcall`, and an MSVC `__cdecl` helper declared that way would
//!   otherwise be credited with popping its own arguments. Where the callee's
//!   own returns prove its pop ([`crate::p4_calls::kuna_calleepurge`]), that
//!   pop is taken instead of the parameter list's: GCC's DWARF names no
//!   convention, so a MinGW image's `__cdecl` function is declared under the
//!   default `__stdcall` model, and its `ret` is what says it pops nothing.
//!   For such an unnamed declaration a callee whose pop is not proven (it
//!   calls an import, so its stack pointer at `ret` is a range) takes the pop
//!   every return it reaches adds ([`PopEvidence::ReturnImmediate`]); a
//!   declaration that names its convention takes only a proven pop. A callee
//!   that takes arguments in registers its declaration lays out on the stack
//!   takes neither ([`PopEvidence::of_declared_call`]), and a pop taken over
//!   a declaration stays only where every other pop in the function is then
//!   exact ([`settle_declared_pops`]).
//! * **The reach.** Only for an input-locked, non-variadic prototype whose
//!   extrapop is known by the rule above; only for a stack range wholly at or
//!   above that extrapop in the CALLEE's frame (the return-address slot and the
//!   parameter area keep the guard); and only for a range no pointer in the
//!   caller can reach, which is [`crate::varmap::AliasChecker`] — the same test
//!   `FuncCallSpecs::checkInputTrialUse` already applies before it will call a
//!   stack slot a parameter. A slot whose address is taken is exactly the
//!   `ReadFile(h,&buf,…)` case: the callee writes it through the pointer, the
//!   guard is what models that write, and it stays.
//!
//! Inert on any target whose callees carry no declared prototype, which is both
//! parity corpora.

use kuna_base::types::{int4, uintb};

use crate::fspec::{FuncProto, EXTRAPOP_UNKNOWN};
use crate::p4_calls::kuna_calleepurge::PopEvidence;

/// Give a freshly seeded, locked callee prototype the extrapop its callee's
/// own code states, or else the one its parameter list implies
/// (`ActionDefaultParams`), and return the evidence taken.
///
/// [`PopEvidence::Proven`] is taken for every declaration;
/// [`PopEvidence::ReturnImmediate`] only for one that does not `named` its
/// calling convention, whose default-model layout is no statement about the
/// callee's cleanup. A no-op unless the prototype is input-locked and its
/// MODEL declines to state an extrapop; a model that states one already has
/// the exact answer.
pub fn resolve_declared_extra_pop(fp: &mut FuncProto, evidence: PopEvidence, named: bool) -> PopEvidence {
    if !fp.is_input_locked() || fp.get_extra_pop() != EXTRAPOP_UNKNOWN {
        return PopEvidence::Unknown;
    }
    match evidence {
        PopEvidence::Proven(ep) => fp.set_extra_pop(ep),
        PopEvidence::ReturnImmediate(ep) if !named => fp.set_extra_pop(ep),
        _ => {
            fp.resolve_extra_pop();
            return match fp.get_extra_pop() {
                EXTRAPOP_UNKNOWN => PopEvidence::Unknown,
                ep => PopEvidence::Declared(ep),
            };
        }
    }
    evidence
}

/// The extrapop a fixed parameter list implies under a model that leaves it
/// unknown: the return address and every stack parameter, each end rounded up
/// to 4, as [`FuncProto::resolve_extra_pop`] computes it.
fn declared_extra_pop(fp: &FuncProto) -> int4 {
    (0..fp.num_params())
        .filter_map(|i| fp.get_param(i))
        .filter(|p| p.get_address().get_space().map(|s| s.get_type()) == Some(kuna_base::space::spacetype::IPTR_SPACEBASE))
        .fold(4, |ep, p| ep.max(((p.get_address().get_offset() as i32).wrapping_add(p.get_size()) + 3) & 0xffffffc))
}

/// The pop call spec `i`'s declaration implies, when the call took its
/// callee's own pop over it.
fn evidence_replaced(data: &crate::funcdata::Funcdata, i: int4) -> Option<int4> {
    let fc = data.get_call_specs(i);
    let ep = fc.get_extra_pop();
    if !fc.proto().is_input_locked()
        || fc.proto().is_dotdotdot()
        || !fc.proto().has_model()
        || fc.get_model_extra_pop() != EXTRAPOP_UNKNOWN
    {
        return None;
    }
    if PopEvidence::of_declared(fc).extra_pop() != Some(ep)
        || data.get_arch().query_function_extra_pop(fc.get_entry_address()).is_some()
    {
        return None;
    }
    let declared = declared_extra_pop(fc.proto());
    (declared != ep).then_some(declared)
}

/// Is call spec `i`'s pop exact without the solver: a locked prototype that
/// does not return, or whose pop its model, an import's or a pointer's
/// declaration, an `extrapop` option (not a host front-end's pop,
/// [`crate::p4_calls::kuna_hostpop`]), or its callee's agreeing returns state?
/// An undeclared callee's arguments are read off the stack at the offsets the
/// pops give, so it is never exact.
fn pop_exact(data: &crate::funcdata::Funcdata, i: int4) -> bool {
    let fc = data.get_call_specs(i);
    let ep = fc.get_extra_pop();
    if !fc.proto().is_input_locked() {
        return false;
    }
    // A call that does not return pops nothing the caller reads afterwards.
    let halts = |o: &crate::op::PcodeOp| {
        o.code() == kuna_num::opcodes::OpCode::CPUI_RETURN && o.get_halt_type() & crate::op::pcodeop_flags::noreturn != 0
    };
    if fc.proto().is_no_return()
        || data.obank().get(fc.get_op()).is_some_and(|call| {
            data.obank().iter_at(call.get_addr()).any(|(_, id)| data.obank().get(id).is_some_and(halts))
        })
    {
        return true;
    }
    if ep == EXTRAPOP_UNKNOWN {
        return false;
    }
    let entry = fc.get_entry_address();
    data.obank().get(fc.get_op()).is_some_and(|op| op.code() != kuna_num::opcodes::OpCode::CPUI_CALL)
        || crate::p6_variables::kuna_calleepop::is_imported(data, entry)
        || (fc.proto().has_model() && fc.get_model_extra_pop() != EXTRAPOP_UNKNOWN)
        || (data.get_arch().query_function_extra_pop(entry).is_some() && !crate::p4_calls::kuna_hostpop::unconfirmed(fc))
        || PopEvidence::of_declared(fc).extra_pop() == Some(ep)
}

/// What the call of call spec `i` pops, its return address included, when its
/// callee's returns, its prototype, or the import it reaches through a register
/// ([`declared_import_pop`]) state it. A declared pop that the callee's code
/// does not confirm states nothing, and for an undeclared callee the constant
/// of its returns alone counts only under `option retpop`.
pub(crate) fn known_pop(data: &crate::funcdata::Funcdata, i: int4) -> Option<int4> {
    let fc = data.get_call_specs(i);
    let stated = || {
        let ep = fc.get_extra_pop();
        let exact = pop_exact(data, i) || !(fc.proto().is_input_locked() || crate::p4_calls::kuna_hostpop::unconfirmed(fc));
        (exact && ep != EXTRAPOP_UNKNOWN).then_some(ep)
    };
    let own = if fc.proto().is_input_locked() { PopEvidence::of_declared(fc) } else { PopEvidence::of_call(fc) };
    own.extra_pop().or_else(stated).or_else(|| declared_import_pop(data, i))
}

/// Is every call's pop in the function exact ([`pop_exact`]), so the stack
/// pointer is known after each of them?
pub fn every_pop_exact(data: &crate::funcdata::Funcdata) -> bool {
    (0..data.num_calls()).all(|i| pop_exact(data, i))
}

/// Give back the declared pops of the calls that took their callee's own pop
/// over it ([`resolve_declared_extra_pop`]) unless every other call's pop in
/// the function is exact too ([`pop_exact`]), or the caller's balance proves
/// the pops the solver would guess
/// ([`crate::p4_calls::kuna_callerbalance::state_every_pop`]). Where the solver
/// still guesses one, or a declared pop the callee's code does not confirm
/// stays, its answer was made against the declared pops: a GCC frame writes
/// outgoing arguments at fixed offsets, so one corrected pop among them moves
/// where a guessed call's arguments are read, and an undeclared callee loses
/// the one its neighbour's slot now shares. A function without such a call can
/// still hold a guess its balance proves wrong
/// ([`crate::p4_calls::kuna_callerbalance::correct_guesses`]).
///
/// Wherever a declared pop its callee's code contradicts stays
/// ([`keeps_contradicted_pop`]), a C runtime import that takes its pop only
/// from the `__cdecl` the analysis tier bound it to goes back to the guess too
/// ([`bound_runtime_pop`]): the guess at such an import is what absorbed the
/// declared pop's error before that binding. A MinGW `mbrtowc` declared
/// under `__stdcall` is credited with popping its arguments, and with
/// `localeconv`'s pop exact on the same path, every slot after the join
/// moves. A call through a register loaded from the import's slot is
/// resolved later, and `ActionDeindirect` leaves its pop to the guess in such
/// a function as well ([`crate::p4_calls::kuna_slotdeindirect::bound_pop`]).
pub fn settle_declared_pops(data: &mut crate::funcdata::Funcdata) {
    let taken: Vec<(int4, int4)> =
        (0..data.num_calls()).filter_map(|i| evidence_replaced(data, i).map(|declared| (i, declared))).collect();
    if taken.is_empty() {
        crate::p4_calls::kuna_callerbalance::correct_guesses(data);
    } else {
        let exact = (0..data.num_calls())
            .all(|i| taken.iter().any(|&(t, _)| t == i) || pop_exact(data, i) || declared_import_pop(data, i).is_some());
        if !exact && !crate::p4_calls::kuna_callerbalance::state_every_pop(data) {
            for (i, declared) in taken {
                data.get_call_specs_mut(i).proto_mut().set_extra_pop(declared);
            }
        }
    }
    if keeps_contradicted_pop(data) {
        for i in 0..data.num_calls() {
            if bound_runtime_pop(data, i) {
                data.get_call_specs_mut(i).proto_mut().set_extra_pop(EXTRAPOP_UNKNOWN);
            }
        }
    }
}

/// Does any call in the function keep the pop its declaration implies while
/// its callee's own code states another: a pop [`settle_declared_pops`] gave
/// back, or one the declaration kept ([`resolve_declared_extra_pop`])?
pub fn keeps_contradicted_pop(data: &crate::funcdata::Funcdata) -> bool {
    (0..data.num_calls()).any(|i| {
        let fc = data.get_call_specs(i);
        let ep = fc.get_extra_pop();
        fc.proto().is_input_locked()
            && !fc.proto().is_dotdotdot()
            && fc.proto().has_model()
            && fc.get_model_extra_pop() == EXTRAPOP_UNKNOWN
            && ep == declared_extra_pop(fc.proto())
            && PopEvidence::of_declared(fc).extra_pop().is_some_and(|evidence| evidence != ep)
            && data.get_arch().query_function_extra_pop(fc.get_entry_address()).is_none()
    })
}

/// Does call spec `i` take its pop only from the `__cdecl` the analysis tier
/// bound an undeclared C runtime import to
/// ([`crate::Architecture::loader_proto_models`])?
fn bound_runtime_pop(data: &crate::funcdata::Funcdata, i: int4) -> bool {
    let fc = data.get_call_specs(i);
    !fc.proto().is_input_locked()
        && fc.get_extra_pop() != EXTRAPOP_UNKNOWN
        && data.get_arch().bound_proto_model(fc.get_entry_address()).is_some_and(|m| m.get_name() == "__cdecl")
}

/// The pop call spec `i`, through a register its own block loads from an
/// import's slot (gcc -O0's `mov eax,[__imp_X]; call eax`), takes with that
/// import's declaration once `ActionDeindirect` resolves it
/// ([`crate::p4_calls::kuna_slotdeindirect::declared`]), if one is stated.
fn declared_import_pop(data: &crate::funcdata::Funcdata, i: int4) -> Option<int4> {
    let fc = data.get_call_specs(i);
    if fc.proto().is_input_locked() {
        return None;
    }
    let slot = crate::p4_calls::kuna_slotdeindirect::register_slot(data, fc.get_op())?;
    if !crate::p6_variables::kuna_calleepop::is_imported(data, &slot) {
        return None;
    }
    let (name, entry, proto) = data.get_arch().query_function(&slot)?;
    let fp = if proto.is_input_locked() {
        Some(proto)
    } else {
        crate::p4_calls::kuna_slotdeindirect::declared(data, i, &entry, &name)
    };
    fp.map(|fp| fp.get_extra_pop()).filter(|&ep| ep != EXTRAPOP_UNKNOWN)
}

/// The callee-frame offset at and above which a declared callee's stack contract
/// leaves the caller's slots alone, or `None` when the prototype is not evidence.
///
/// This is the prototype's extrapop: the return-address slot plus the stack
/// argument bytes the callee owns.
pub fn declared_caller_frame_floor(fp: &FuncProto) -> Option<int4> {
    if !fp.is_input_locked() || fp.is_dotdotdot() {
        return None;
    }
    let ep = fp.get_extra_pop();
    if ep == EXTRAPOP_UNKNOWN || ep < 4 {
        return None;
    }
    Some(ep)
}

/// Whether a register captures the stack base more than once. Nested frame
/// setup can save and restore a frame pointer through memory, breaking the
/// additive alias walk. Inspect storage rather than SSA links: call guards are
/// installed before this heritage pass has linked all register reads.
pub(crate) fn rebound_frame_base(fd: &crate::funcdata::Funcdata) -> bool {
    use kuna_num::opcodes::OpCode;
    let Some(stack) = fd.get_arch().manage().get_stack_space() else {
        return false;
    };
    let Ok(base) = stack.get_spacebase(0) else {
        return false;
    };
    let Some(space) = base.space.as_ref() else {
        return false;
    };
    let mut captures = std::collections::BTreeSet::new();
    for id in fd.obank().iter_alive() {
        let Some(op) = fd.obank().get(id) else {
            continue;
        };
        if op.code() != OpCode::CPUI_COPY {
            continue;
        }
        let Some(input) = op.get_in(0).and_then(|id| fd.vbank().get(id)) else {
            continue;
        };
        let Some(output) = op.get_out().and_then(|id| fd.vbank().get(id)) else {
            continue;
        };
        if input.get_space().get_index() != space.get_index()
            || input.get_offset() != base.offset
            || input.get_size() != base.size as i32
            || output.get_space().get_index() != space.get_index()
            || output.get_size() != input.get_size()
            || output.get_offset() == input.get_offset()
        {
            continue;
        }
        if !captures.insert((output.get_offset(), output.get_size())) {
            return true;
        }
    }
    false
}

/// A declared pointer input must be proved disjoint before suppressing a stack
/// write guard. The global additive walk can lose a frame pointer saved to and
/// restored from memory while a nested frame is active.
pub(crate) fn pointer_input_may_alias(
    fd: &crate::funcdata::Funcdata,
    call: &crate::fspec::FuncCallSpecs,
    offset: uintb,
    size: int4,
) -> bool {
    for slot in 0..call.proto().num_params() {
        let Some(parameter) = call.proto().get_param(slot) else {
            return true;
        };
        if !parameter
            .get_type()
            .is_some_and(|ty| ty.get_metatype() == crate::dtype::type_metatype::TYPE_PTR)
        {
            continue;
        }
        let Some(input) = fd
            .obank()
            .get(call.get_op())
            .and_then(|op| op.get_in(slot + 1))
        else {
            return true;
        };
        if crate::kuna_stackranges::may_alias(fd, input, offset, size) {
            return true;
        }
    }
    false
}

/// Positive frame-alias evidence from a declared pointer, checked after pointer
/// normalization. A cached `nolocalalias` mark cannot refute this concrete range.
/// In a function that rebinds its frame base, an unresolved frame-derived
/// expression must keep its guard until the frame merge resolves; a concrete
/// disjoint range can still collapse later. Elsewhere an unresolved pointer
/// (a cursor into a local buffer) defers to the alias mark.
pub(crate) fn declared_pointer_reaches(
    fd: &crate::funcdata::Funcdata,
    call: &crate::fspec::FuncCallSpecs,
    address: &kuna_base::address::Address,
    size: int4,
) -> bool {
    let Some(stack) = fd.get_arch().manage().get_stack_space() else { return false; };
    if size <= 0 || !address.get_space().is_some_and(|space| space.get_index() == stack.get_index())
        || !call.proto().has_store() || !call.proto().is_input_locked()
    { return false; }
    for slot in 0..call.proto().num_params() {
        let Some(ty) = call.proto().get_param(slot).and_then(|p| p.get_type()) else { continue; };
        let Some(pointee) = ty.get_ptr_to() else { continue; };
        let Some(input) = fd.obank().get(call.get_op()).and_then(|op| op.get_in(slot + 1)) else { continue; };
        let Some(pointer) = crate::kuna_stackranges::frame_address(fd, input) else {
            if fd.rebound_frame_base_seen() && depends_on_frame(fd, input) { return true; }
            continue;
        };
        let Some((first, width)) = pointer.extent(pointee.get_size().max(1)) else { continue; };
        let start = address.get_offset();
        if stack.wrap_offset(first.wrapping_sub(start)) < size as uintb
            || stack.wrap_offset(start.wrapping_sub(first)) < width as uintb
        { return true; }
    }
    false
}

/// Follow pointer arithmetic and frame merges without treating an unrelated
/// global or incoming pointer as positive evidence of a local frame address.
fn depends_on_frame(fd: &crate::funcdata::Funcdata, input: crate::context::VarnodeId) -> bool {
    use kuna_num::opcodes::OpCode;
    let mut pending = vec![input];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id) { continue; }
        if seen.len() > 128 { return true; }
        let Some(value) = fd.vbank().get(id) else { continue; };
        if value.is_spacebase() && value.is_input() { return true; }
        let Some(op) = value.get_def().and_then(|id| fd.obank().get(id)) else { continue; };
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => {
                if let Some(input) = op.get_in(0) { pending.push(input); }
            }
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_PTRADD
            | OpCode::CPUI_PTRSUB | OpCode::CPUI_MULTIEQUAL => {
                pending.extend((0..op.num_input()).filter_map(|slot| op.get_in(slot)));
            }
            _ => (),
        }
    }
    false
}

/// True when `[offset, offset+size)` — a CALLEE-relative stack range — lies
/// wholly above the callee's own frame and parameter area.
///
/// `offset` is the raw (wrapped) space offset; it is read as a signed value in
/// the space's own width so a caller slot below the entry stack pointer does not
/// look like a huge positive one.
pub fn above_callee_frame(offset: uintb, size: int4, addr_size: int4, floor: int4) -> bool {
    let bits = (addr_size * 8) as u32;
    if bits == 0 || bits > 64 {
        return false;
    }
    let signed = if bits == 64 {
        offset as i64
    } else {
        ((offset << (64 - bits)) as i64) >> (64 - bits)
    };
    signed >= floor as i64 && signed.checked_add(size as i64).is_some()
}

#[cfg(test)]
mod tests;
