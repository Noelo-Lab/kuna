//! (kuna `callrettype`) A call returns the type its callee declares.
//!
//! `kuna decompile-all` decompiles callees before callers
//! ([`crate::p4_calls::kuna_protoorder`]).  That channel carries a callee's
//! recovered PARAMETER types to its call sites; this one carries the RETURN.
//! Without it a call to a function the same listing declares
//! `char *sub_43ee(unsigned long *a0)` still produces an untyped value at the
//! call, and every caller that keeps the result as a `char *` prints
//! `(char *)sub_43ee(a0)` -- a conversion from a type the call does not have.
//!
//! After a function's final decompile in the callee-first order, [`record`]
//! keeps its return value -- storage, size, type -- when its own recovery
//! computed one on every live path.  At a later call, [`stated_return_type`]
//! offers that type as the CALL output's local type (upstream's
//! `TypeOpCall::getOutputLocal`, which answers only for a locked output): the
//! def-side vote in `Varnode::getLocalType`'s fold, and the type the call
//! produces when `ActionSetCasts` asks whether its result needs converting.
//!
//! Nothing is locked.  The call keeps exactly the output the caller's own
//! recovery gave it -- the vote is taken only where a CALL already HAS an
//! output in the very storage and width the callee returns in -- so no call
//! gains or loses a result and no argument moves.  A `void` callee states
//! nothing, and a declared prototype (libc, DWARF, `--assert`) is left to the
//! output lock it already carries.
//!
//! The finished caller is audited ([`contradicted`]): a statement whose type
//! reached a value it cannot describe once the merge tied the variables, or
//! that a later inference pass refused, is withdrawn for that caller and the
//! caller decompiled again without it.

use std::collections::HashMap;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;
use crate::p4_calls::fspec::FuncCallSpecs;

/// A callee's recovered return value: where it is returned, how wide, and the
/// type the callee's own decompile gave it.
#[derive(Debug, Clone)]
pub struct StatedReturn {
    /// The storage the return value is recovered in.
    pub addr: Address,
    /// Its width in bytes.
    pub size: int4,
    /// Its recovered type.
    pub ct: Rc<Datatype>,
    /// (`ptrptr`) A pointer to a pointer every returned value holds only
    /// because `ptrptr` built it ([`crate::kuna_ptrptr::introduced`]).
    pub made: bool,
}

/// The run's statements, keyed like `Architecture::kuna_protoorder_types`.
pub type StatedReturns = HashMap<(int4, uintb), Rc<StatedReturn>>;

/// The largest function (in live p-code ops) [`contradicted`] audits.  The
/// second decompile costs what the first did, and a few large functions carry
/// most of that cost (bash -O2: 12 functions over this size were 24 of the 25
/// seconds 38 audited functions cost; dpkg-divert's one function of 1,992 ops
/// was 10% of its run); a larger function keeps its first decompile.
pub const AUDIT_MAX_OPS: usize = 1000;

/// A caller and a callee whose statement that caller does not take, both keyed
/// like [`StatedReturns`].
pub type Refusal = ((int4, uintb), (int4, uintb));

fn key(entry: &Address) -> Option<(int4, uintb)> {
    Some((entry.get_space()?.get_index(), entry.get_offset()))
}

/// 1 for an integer, 2 for a pointer, 0 for anything else.
fn value_class(t: &Datatype) -> u8 {
    match t.get_metatype() {
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT => 1,
        type_metatype::TYPE_PTR => 2,
        _ => 0,
    }
}

/// Is `t` a value of the other class than `ct` at the same width: an integer
/// beside a pointer or a pointer beside an integer?
fn other_class(t: &Datatype, ct: &Datatype) -> bool {
    t.get_size() == ct.get_size() && value_class(t) != 0 && value_class(ct) != 0 && value_class(t) != value_class(ct)
}

/// Is `t` an integer or a pointer and `ct`, at the same width, anything but a
/// value of `t`'s class: [`other_class`], or a float or other type beside it?
fn differs_in_class(t: &Datatype, ct: &Datatype) -> bool {
    t.get_size() == ct.get_size() && value_class(t) != 0 && value_class(t) != value_class(ct)
}

/// Is `v` a constant that is a number and not an address: nonzero and outside
/// every data section the loader reported?  Nothing is when the loader reported
/// none.
fn is_number(data: &Funcdata, v: Option<VarnodeId>) -> bool {
    let ranges = data.kuna_callret_data();
    !ranges.is_empty()
        && v.and_then(|v| data.vbank().get(v)).filter(|n| n.is_constant()).is_some_and(|n| {
            n.get_offset() != 0 && !crate::p9_emit::kuna_globalref::in_ranges(ranges, n.get_offset())
        })
}

/// Keep what `data`, the function entered at `entry`, returns, for the callers
/// decompiled after it.  A statement from an earlier decompile of the same
/// function is replaced or, when this one states nothing, forgotten.
pub fn record(arch: &mut Architecture, entry: &Address, data: &Funcdata) {
    if !arch.call_ret_type {
        return;
    }
    let Some(k) = key(entry) else { return };
    let stated = if arch.symboltab.function_proto_pieces_across_scopes(entry).is_some() {
        None
    } else {
        recovered_return(data, false)
    };
    match stated {
        Some(s) => {
            arch.kuna_callret_types.insert(k, Rc::new(s));
        }
        None => {
            arch.kuna_callret_types.remove(&k);
        }
    }
}

/// The computed output of a recovered prototype. A scoped, full-word caller
/// read can use untyped four-byte storage without making a type assertion.
pub(crate) fn recovered_return(data: &Funcdata, allow_untyped_word: bool) -> Option<StatedReturn> {
    let proto = data.get_func_proto();
    if !proto.has_store() || !proto.has_model() || proto.is_model_unknown() {
        return None;
    }
    let out = proto.get_output();
    let ct = out.get_type()?;
    let untyped_word = allow_untyped_word && ct.get_size() == 4 && ct.get_metatype() == type_metatype::TYPE_UNKNOWN;
    if (!untyped_word && !states(ct)) || ct.get_size() != out.get_size() {
        return None;
    }
    let addr = out.get_address();
    if addr.is_invalid() || out.get_size() <= 0 {
        return None;
    }
    // `ccarm` holds every use of a call against the pointer that its callee declares, also of one
    // that returns its argument or NULL on some path.
    let declared = data.get_arch().tasking_c && ct.get_metatype() == type_metatype::TYPE_PTR;
    if !declared && !crate::kuna_returnuncomputed::every_return_computes_with(data, true) {
        return None;
    }
    let made = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter_map(|r| data.obank().get(r)?.get_in(1))
        .all(|v| crate::kuna_ptrptr::introduced(data, v, ct));
    Some(StatedReturn { addr, size: out.get_size(), ct: Rc::clone(ct), made })
}

/// Does the callee of `fc` state a pointer to a pointer for its result that
/// it holds without `ptrptr`?
pub(crate) fn stated_without_ptrptr(data: &Funcdata, fc: &FuncCallSpecs) -> bool {
    key(fc.get_entry_address())
        .and_then(|k| data.kuna_callret_type(k))
        .is_some_and(|s| !s.made && crate::kuna_ptrptr::pointer_to_pointer_type(&s.ct))
}

/// A type a return statement may carry: a pointer, an integer wider than a
/// byte or a float, never deeper than the inferred pointer cap.  A byte is not
/// stated, as a `bool` or as a character: which of the two it is is the
/// caller's own call (`boolbyte`, `charbyte`), and a callee's `bool` over a
/// byte the caller compares with `'\x01'` prints `(bool)v != 1`.
fn states(ct: &Rc<Datatype>) -> bool {
    let scalar = match ct.get_metatype() {
        type_metatype::TYPE_PTR | type_metatype::TYPE_FLOAT => true,
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT => ct.get_size() > 1,
        _ => false,
    };
    scalar
        && crate::p5_types::kuna_ptrdepth::pointer_depth(ct, 3)
            <= crate::p5_types::kuna_ptrdepth::MAX_INFERRED_PTR_DEPTH
}

/// What the function filed under `k` states it returns, for [`restore`].
pub fn statement(arch: &Architecture, k: (int4, uintb)) -> Option<Rc<StatedReturn>> {
    arch.kuna_callret_types.get(&k).cloned()
}

/// Do two statements say the same: one storage, one width, one type?
pub fn same_statement(a: Option<&StatedReturn>, b: Option<&StatedReturn>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.addr == b.addr && a.size == b.size && (Rc::ptr_eq(&a.ct, &b.ct) || a.ct.compare(&b.ct, 10).is_ok_and(|c| c == 0))
        }
        _ => false,
    }
}

/// Put back `stated`, what the function filed under `k` stated before a
/// decompile the run then discarded (a `calleevote` or convergence redo that
/// moved the arity or failed), so the statement keeps describing the body the
/// run prints.
pub fn restore(arch: &mut Architecture, k: (int4, uintb), stated: Option<Rc<StatedReturn>>) {
    match stated {
        Some(s) => {
            arch.kuna_callret_types.insert(k, s);
        }
        None => {
            arch.kuna_callret_types.remove(&k);
        }
    }
}

/// Forget every statement whose type names one of `names`, through any depth
/// of pointer: the `structsynth` convergence sweep's superseded structures.
pub fn forget_statements_naming(arch: &mut Architecture, names: &[String]) {
    if names.is_empty() {
        return;
    }
    arch.kuna_callret_types.retain(|_, s| !crate::kuna_protoorder::names_type(&s.ct, names));
}

/// Copy onto `data` what every callee it calls stated it returns.  A function
/// never reads its own statement: at a call to itself that is what an earlier
/// decompile of this same function said.
pub fn seed(arch: &Architecture, data: &mut Funcdata) {
    if !arch.call_ret_type || arch.kuna_callret_types.is_empty() {
        return;
    }
    let own = key(data.get_address());
    let entries: Vec<Address> = (0..data.num_calls())
        .map(|i| data.get_call_specs(i).get_entry_address().clone())
        .filter(|e| !e.is_invalid())
        .collect();
    for e in entries {
        let Some(k) = key(&e) else { continue };
        if Some(k) == own {
            continue;
        }
        let Some(s) = arch.kuna_callret_types.get(&k) else { continue };
        if own.is_some_and(|o| arch.kuna_callret_refused.contains(&(o, k))) {
            data.kuna_set_callret_withdrawn(k, Rc::clone(s));
        } else {
            data.kuna_set_callret_type(k, Rc::clone(s));
        }
    }
    data.kuna_set_callret_data(Rc::clone(&arch.globalref_ranges));
}

/// The callees whose stated return type the finished `data` contradicts.
///
/// The vote is taken while types are inferred, on the IR of that moment, and
/// the merge ties some storage whole-function after it (the return register of
/// a function that joins its returned values there), so a result the vote saw
/// alone can share one variable with the function's own return: another call's
/// result of the other class, a number that is not an address beside a
/// pointer (`return -1`, an error code), a value loaded through the pointer
/// itself, or a sum of integers.  A statement the caller returns, directly or
/// offset, beside such a number would make the caller's own return type a
/// pointer.  Each of these is withdrawn for this caller, when the result's
/// variable (or the function's own return) carries the stated type, and the
/// caller is decompiled again without it (`kuna-console`'s decompile step,
/// [`refuse`]).  A statement the caller's fold overruled typed nothing and is
/// left alone, and a function over [`AUDIT_MAX_OPS`] is not audited.
pub fn contradicted(data: &mut Funcdata) -> Vec<(int4, uintb)> {
    let mut out: Vec<(int4, uintb)> = Vec::new();
    if !data.kuna_has_callret_types() || data.obank().iter_alive().count() > AUDIT_MAX_OPS {
        return out;
    }
    let (returned_calls, returns_number) = returned_sources(data);
    let returns_pointer = data
        .get_func_proto()
        .get_output_type()
        .is_some_and(|t| t.get_metatype() == type_metatype::TYPE_PTR);
    let mut kept: Vec<((int4, uintb), OpId, VarnodeId)> = Vec::new();
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        let op = fc.get_op();
        if fc.proto().is_output_locked() {
            continue;
        }
        let Some(k) = key(fc.get_entry_address()) else { continue };
        let Some(stated) = data.kuna_callret_type(k) else { continue };
        if returns_number
            && returns_pointer
            && stated.ct.get_metatype() == type_metatype::TYPE_PTR
            && returned_calls.contains(&op)
        {
            if !out.contains(&k) {
                out.push(k);
            }
            continue;
        }
        let Some(rv) = result_of(data, op) else { continue };
        let Some(result) = data.vbank().get(rv) else { continue };
        if result.get_addr() == &stated.addr && result.get_size() == stated.size {
            kept.push((k, op, rv));
        }
    }
    for (k, op, rv) in kept {
        if out.contains(&k) {
            continue;
        }
        let Some(ct) = data.kuna_callret_type(k).map(|s| Rc::clone(&s.ct)) else { continue };
        if !data.high_get_type(rv).is_some_and(|t| crate::kuna_calleevote::same_type(&t, &ct)) {
            continue;
        }
        let Some(high) = data.vbank().get(rv).and_then(|n| n.get_high()) else { continue };
        if high_contradicts(data, op, high, &ct) {
            out.push(k);
        }
    }
    out
}

/// The calls whose result the function hands back, directly or offset, and
/// whether it also hands back a number that is not an address (`return -1;`,
/// an error code).  A pointer statement for such a result makes the function's
/// own return type a pointer and prints every one of those numbers as one.
fn returned_sources(data: &Funcdata) -> (Vec<OpId>, bool) {
    let mut calls: Vec<OpId> = Vec::new();
    let mut numbers = false;
    let mut work: Vec<(VarnodeId, bool)> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter_map(|r| data.obank().get(r).filter(|o| !o.is_dead()).and_then(|o| o.get_in(1)))
        .map(|v| (v, true))
        .collect();
    let mut seen: Vec<VarnodeId> = Vec::new();
    while let Some((v, whole)) = work.pop() {
        if seen.contains(&v) || seen.len() > 256 {
            continue;
        }
        seen.push(v);
        if is_number(data, Some(v)) {
            numbers |= whole;
            continue;
        }
        let Some(def) = data.vbank().get(v).and_then(|n| n.get_def()) else { continue };
        let Some(o) = data.obank().get(def) else { continue };
        match o.code() {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => calls.push(def),
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => {
                work.extend((0..o.num_input()).filter_map(|i| o.get_in(i)).map(|i| (i, whole)));
            }
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
                work.extend((0..o.num_input()).filter_map(|i| o.get_in(i)).map(|i| (i, false)));
            }
            OpCode::CPUI_INDIRECT => work.extend(o.get_in(0).map(|i| (i, whole))),
            OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB => work.extend(o.get_in(0).map(|i| (i, false))),
            _ => {}
        }
    }
    (calls, numbers)
}

/// Withdraw the statements `callees` made from the caller entered at `entry`.
pub fn refuse(arch: &mut Architecture, entry: &Address, callees: &[(int4, uintb)]) {
    let Some(own) = key(entry) else { return };
    for &k in callees {
        arch.kuna_callret_refused.insert((own, k));
    }
}

/// Is the address `a` a member of `high`, or a member plus an offset?
fn address_in(data: &Funcdata, a: VarnodeId, high: crate::context::HighVariableId) -> bool {
    let mut at = a;
    for _ in 0..4 {
        let Some(n) = data.vbank().get(at) else { return false };
        if n.get_high() == Some(high) {
            return true;
        }
        let Some(o) = n.get_def().and_then(|d| data.obank().get(d)) else { return false };
        if !matches!(
            o.code(),
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_COPY | OpCode::CPUI_CAST
        ) {
            return false;
        }
        if o.code() == OpCode::CPUI_INT_ADD
            && o.get_in(1).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.get_high() == Some(high))
        {
            return true;
        }
        let Some(base) = o.get_in(0) else { return false };
        at = base;
    }
    false
}

/// Where the result of the call `op` lives: its output, or the output of the
/// conversion `ActionSetCasts` put after it.
fn result_of(data: &Funcdata, op: OpId) -> Option<VarnodeId> {
    Some(converted_result(data, data.obank().get(op)?.get_out()?))
}

/// The call output `out`, or the output of the conversion `ActionSetCasts`
/// put after it: the conversion takes over the output's storage and leaves the
/// call writing a temporary only it reads.
pub fn converted_result(data: &Funcdata, out: VarnodeId) -> VarnodeId {
    let Some(node) = data.vbank().get(out) else { return out };
    let mut reads = node.descend_iter();
    let via_cast = match (reads.next(), reads.next()) {
        (Some(r), None) if node.is_implied() => data
            .obank()
            .get(r)
            .filter(|o| o.code() == OpCode::CPUI_CAST)
            .and_then(|o| o.get_out()),
        _ => None,
    };
    via_cast.unwrap_or(out)
}

/// Does a member of `high`, other than the result of `op`, hold a value the
/// statement `ct` cannot describe: another call's result of the other class,
/// and beside a pointer a number that is not an address, a value loaded
/// through the pointer itself, or a sum or product of integers?
fn high_contradicts(data: &Funcdata, op: OpId, high: crate::context::HighVariableId, ct: &Datatype) -> bool {
    let Some(h) = data.high_bank().get(high) else { return false };
    let pointer = ct.get_metatype() == type_metatype::TYPE_PTR;
    let primitive_pointee = ct.get_ptr_to().is_some_and(|p| {
        !matches!(p.get_metatype(), type_metatype::TYPE_PTR | type_metatype::TYPE_STRUCT | type_metatype::TYPE_UNION)
    });
    for i in 0..h.num_instances() {
        let Some(mut def) = data.vbank().get(h.get_instance(i)).and_then(|n| n.get_def()) else { continue };
        let Some(mut o) = data.obank().get(def) else { continue };
        if o.code() == OpCode::CPUI_CAST {
            if pointer && is_number(data, o.get_in(0)) {
                return true;
            }
            let Some(inner) = o.get_in(0).and_then(|v| data.vbank().get(v)).and_then(|n| n.get_def()) else { continue };
            let Some(io) = data.obank().get(inner) else { continue };
            (def, o) = (inner, io);
        }
        if def == op {
            continue;
        }
        let contradicts = match o.code() {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => result_type(data, def).is_some_and(|t| differs_in_class(&t, ct)),
            OpCode::CPUI_COPY => pointer && is_number(data, o.get_in(0)),
            OpCode::CPUI_LOAD => pointer && primitive_pointee && o.get_in(1).is_some_and(|a| address_in(data, a, high)),
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_MULT => {
                pointer
                    && (0..o.num_input()).all(|s| {
                        o.get_in(s).and_then(|v| data.vbank().get(v)).is_some_and(|n| {
                            n.get_high() != Some(high) && n.get_type().get_metatype() != type_metatype::TYPE_PTR
                        })
                    })
            }
            _ => false,
        };
        if contradicts {
            return true;
        }
    }
    false
}

/// The type the call `op` returns, as its callee stated it, when the call's
/// output sits in exactly the storage and width the callee returns in.
pub fn stated_return_type(data: &Funcdata, op: OpId, fc: &FuncCallSpecs) -> Option<Rc<Datatype>> {
    let o = data.obank().get(op)?;
    if !matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) || fc.proto().is_output_locked() {
        return None;
    }
    let stated = data.kuna_callret_type(key(fc.get_entry_address())?)?;
    let outvn = o.get_out()?;
    let out = data.vbank().get(outvn)?;
    if out.get_size() != stated.size || out.get_addr() != &stated.addr || stated.ct.get_size() != stated.size {
        return None;
    }
    if crate::kuna_protoorder::output_refuses(data, outvn, &stated.ct)
        || (stated.made
            && crate::kuna_ptrptr::received_record(data, &crate::kuna_protoorder::value_family(data, outvn), &stated.ct))
        || declared_contradicts(data, op, outvn, &stated.ct)
        || accesses_disagree(data, outvn, &stated.ct)
    {
        return None;
    }
    Some(Rc::clone(&stated.ct))
}

/// The type the call `op` hands `ActionSetCasts` when the caller keeps the
/// result as the other class than its callee's statement, which the caller
/// refused ([`stated_return_type`]) or withdrew ([`contradicted`]).  The
/// listing still declares the callee's return, so the caller converts it
/// explicitly: beside `struct_56 *sub_eecc(..)`, `sub_eecc(a0,0) + 0x24` is
/// pointer arithmetic C scales by the pointee and `long v1 = sub_eecc(a0,v3)`
/// is not C, where `v1 = (long)sub_eecc(a0,v3)` is.  A float statement is the
/// token of a result held as a float or as raw bytes, so the call reads as the
/// `double` it is declared to return (`v5 = sub_70a0(a0,&v4)`, not the identity
/// `(double)sub_70a0(..)`).  A result held at the declared type, or in C
/// assigned to a variable as an object pointer where the callee returns
/// `void *` (or the reverse), is its own token: no conversion is spelled, so
/// `v2 = sub_4010(a0)` beside `char *sub_4010(..)` prints no `(char *)`.
pub fn refused_token(data: &mut Funcdata, op: OpId) -> Option<Rc<Datatype>> {
    let (outvn, ct) = {
        let o = data.obank().get(op)?;
        if !matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
            return None;
        }
        let fc = data.get_call_specs(data.get_call_specs_index(op)?);
        if fc.proto().is_output_locked() {
            return None;
        }
        let stated = data.kuna_callret_stated(key(fc.get_entry_address())?)?;
        let outvn = o.get_out()?;
        let out = data.vbank().get(outvn)?;
        if out.get_size() != stated.size || out.get_addr() != &stated.addr {
            return None;
        }
        (outvn, Rc::clone(&stated.ct))
    };
    let held = data.high_get_type(outvn)?;
    if converts_implicitly(data, op, outvn, &held, &ct) {
        return Some(held);
    }
    let float = ct.get_metatype() == type_metatype::TYPE_FLOAT
        && held.get_size() == ct.get_size()
        && matches!(held.get_metatype(), type_metatype::TYPE_FLOAT | type_metatype::TYPE_UNKNOWN);
    // `ccarm` assigns no `int *` to an `unsigned int *` without a cast.
    let pointers = data.get_arch().tasking_c && [&held, &ct].iter().all(|t| t.get_metatype() == type_metatype::TYPE_PTR);
    (other_class(&held, &ct) || float || pointers).then_some(ct)
}

/// Does the output language hand the declared return `ct` of the call `op` to
/// the caller's `held` with no conversion spelled: the same type, or, in C, a
/// `void *` to or from a pointer to an object assigned to a variable outside
/// an arm of a conditional expression (whose arms C brings to one type first)?
fn converts_implicitly(data: &Funcdata, op: OpId, outvn: VarnodeId, held: &Datatype, ct: &Datatype) -> bool {
    if crate::kuna_calleevote::same_type(held, ct) {
        return true;
    }
    data.get_arch().call_ret_void_c
        && data.vbank().get(outvn).is_some_and(|n| !n.is_implied())
        && (void_beside_object(held, ct) || void_beside_object(ct, held))
        && !crate::p8_structure::kuna_iteregion::is_arm(data, op)
}

/// Is `v` a `void *` and `o` a pointer of its width to an object (not code)?
fn void_beside_object(v: &Datatype, o: &Datatype) -> bool {
    let pointee = |t: &Datatype| (t.get_metatype() == type_metatype::TYPE_PTR).then(|| t.get_ptr_to()).flatten();
    let (Some(vp), Some(op)) = (pointee(v), pointee(o)) else { return false };
    v.get_size() == o.get_size()
        && vp.get_metatype() == type_metatype::TYPE_VOID
        && !matches!(op.get_metatype(), type_metatype::TYPE_VOID | type_metatype::TYPE_CODE)
}

/// The float the call `op` returns when the caller holds the result as an
/// integer or raw bytes of its width: a float its callee stated it returns, or,
/// with no statement, a float its last decompile returned, in exactly the
/// storage and width the call's output sits in, which must be a floating
/// register of the call's model (a float recovered in `x0` moves no bits
/// between register classes) or the pair of accumulators that returns a `double`.  The listing declares the callee `double
/// getd(int)`, so `unsigned long v2 = getd(a0)` would convert the value where
/// the binary moves its bits (`fmov x0,d0`); the cast pass writes the call into
/// a float and reinterprets it instead.  Raw bytes kept in memory are left as
/// they were ([`kept_in_memory`]).
pub fn float_held_as_bits(data: &mut Funcdata, op: OpId) -> Option<Rc<Datatype>> {
    let (outvn, ct) = {
        let o = data.obank().get(op)?;
        if !matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
            return None;
        }
        let fc = data.get_call_specs(data.get_call_specs_index(op)?);
        if fc.proto().is_output_locked() {
            return None;
        }
        let k = key(fc.get_entry_address())?;
        let outvn = o.get_out()?;
        let out = data.vbank().get(outvn)?;
        let in_float_register = || {
            let model = if fc.proto().has_model() { Some(fc.proto().model()) } else { data.get_arch().defaultfp.as_ref() };
            let list = model.and_then(|m| m.output_list())?;
            let entry = list.find_entry(out.get_addr(), out.get_size(), true)?;
            Some(list.get_entry()[entry].get_type() == crate::dtype::type_class::TYPECLASS_FLOAT)
        };
        if !crate::p4_calls::kuna_pairslots::is_result_pair(fc.proto(), out.get_addr()) && in_float_register() != Some(true) {
            return None;
        }
        let at = |addr: &Address, size: int4| out.get_addr() == addr && out.get_size() == size;
        let ct = match data.kuna_callret_stated(k) {
            Some(s) => (s.ct.get_metatype() == type_metatype::TYPE_FLOAT
                && s.ct.get_size() == s.size
                && at(&s.addr, s.size))
            .then(|| Rc::clone(&s.ct))?,
            None => {
                if data.kuna_callee_returns(k) != Some(crate::kuna_voidret::Returns::Float) {
                    return None;
                }
                let (addr, size) = data.kuna_callee_return_storage(k)?;
                if !at(addr, *size) {
                    return None;
                }
                data.get_arch().types()?.get_base(*size, type_metatype::TYPE_FLOAT).ok()?
            }
        };
        (outvn, ct)
    };
    let held = data.high_get_type(outvn)?;
    let bits = match held.get_metatype() {
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT => true,
        type_metatype::TYPE_UNKNOWN => !kept_in_memory(data, outvn),
        _ => false,
    };
    (bits && held.get_size() == ct.get_size()).then_some(ct)
}

/// Is `vn` a global, or only written to memory: stored through an address that
/// is no pointer to an integer, nor a variable pointing to raw bytes, which
/// takes a float token as the type it stores ([`refused_token`]), or copied to
/// a global? Raw bytes in memory are printed with no declaration that would
/// convert them; a store through a variable declared `unsigned long *` is
/// (`*a2 = getd(..)`), where an address computed in place is cast to `float *`.
fn kept_in_memory(data: &mut Funcdata, vn: VarnodeId) -> bool {
    let Some(node) = data.vbank().get(vn) else { return false };
    if node.is_persist() {
        return true;
    }
    let mut pointers: Vec<VarnodeId> = Vec::new();
    for r in node.descend_iter() {
        let Some(o) = data.obank().get(r) else { return false };
        let kept = match o.code() {
            OpCode::CPUI_STORE => {
                let ptr = o.get_in(1).filter(|&p| p != vn && o.get_in(2) == Some(vn));
                pointers.extend(ptr);
                ptr.is_some()
            }
            OpCode::CPUI_COPY => o.get_out().and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_persist()),
            _ => false,
        };
        if !kept {
            return false;
        }
    }
    pointers.into_iter().all(|p| {
        let named = data.vbank().get(p).is_some_and(|v| !v.is_implied());
        !data.high_get_type(p).and_then(|t| t.get_ptr_to()).is_some_and(|to| match to.get_metatype() {
            type_metatype::TYPE_INT | type_metatype::TYPE_UINT => true,
            type_metatype::TYPE_UNKNOWN => named,
            _ => false,
        })
    })
}

/// Does something the caller declares about the result outrank the statement
/// `ct`?  Another call writing the same value whose declared or stated result
/// is of the other class (an integer beside a pointer) always does.  For an
/// integer: a reader whose meaning depends on the sign (an
/// ordered comparison, a shift right, a division, an extension, a declared
/// parameter), or another call writing the same value with a declared or
/// stated result, at the other sign -- the vote would re-sign the caller's
/// variable and print a conversion at every one of them -- and a widening at
/// the other sign that C would no longer perform, of an argument or of what the
/// function returns ([`widened_at_other_sign`]).  For a pointer: a
/// declared parameter the value is passed to, or another call writing the same
/// value with a declared or stated result, typed as a pointer to something
/// else -- a declaration outranks a recovery (`getgrnam`'s `group *` over a
/// wrapper's synthesized `struct_8 *`), and two recoveries that disagree leave
/// the variable to the caller's own fold (bash `sub_7dbb0` keeps one variable
/// for `array_value`'s `struct_1 *`, `dequote_string`'s `char *` and its own
/// parameter, and a vote for one of them left a `PTRSUB` the printer cannot
/// render as C).  A `void *` or a pointer to unknown bytes, on
/// either side, says nothing about the pointee.
fn declared_contradicts(data: &Funcdata, op: OpId, outvn: VarnodeId, ct: &Datatype) -> bool {
    let want = ct.get_metatype();
    let integer = matches!(want, type_metatype::TYPE_INT | type_metatype::TYPE_UINT);
    if !integer && want != type_metatype::TYPE_PTR {
        return false;
    }
    let other = |t: &Datatype| {
        if integer {
            t.get_size() == ct.get_size()
                && matches!(t.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT)
                && t.get_metatype() != want
        } else {
            let known = |t: &Datatype| {
                t.get_ptr_to().is_some_and(|p| {
                    !matches!(p.get_metatype(), type_metatype::TYPE_VOID | type_metatype::TYPE_UNKNOWN)
                })
            };
            t.get_metatype() == type_metatype::TYPE_PTR
                && known(t)
                && known(ct)
                && !crate::kuna_calleevote::same_type(t, ct)
        }
    };
    let family = crate::kuna_protoorder::value_family(data, outvn);
    if integer && widened_at_other_sign(data, &family, ct) {
        return true;
    }
    for v in family {
        let Some(node) = data.vbank().get(v) else { continue };
        if let Some(def) = node.get_def().filter(|&d| d != op) {
            if data.obank().get(def).is_some_and(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
                && result_type(data, def).is_some_and(|t| other(&t) || differs_in_class(&t, ct))
            {
                return true;
            }
        }
        for r in node.descend_iter() {
            let Some(o) = data.obank().get(r) else { continue };
            let sensitive = integer
                && matches!(
                    o.code(),
                    OpCode::CPUI_INT_LESS
                        | OpCode::CPUI_INT_LESSEQUAL
                        | OpCode::CPUI_INT_SLESS
                        | OpCode::CPUI_INT_SLESSEQUAL
                        | OpCode::CPUI_INT_RIGHT
                        | OpCode::CPUI_INT_SRIGHT
                        | OpCode::CPUI_INT_DIV
                        | OpCode::CPUI_INT_SDIV
                        | OpCode::CPUI_INT_REM
                        | OpCode::CPUI_INT_SREM
                        | OpCode::CPUI_INT_ZEXT
                        | OpCode::CPUI_INT_SEXT
                );
            for s in 0..o.num_input() {
                if o.get_in(s) != Some(v) {
                    continue;
                }
                let t = if sensitive {
                    Some(crate::coreaction_infertypes::input_type_local(data, r, s))
                } else if s > 0 && matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
                    declared_param_type(data, r, s)
                } else {
                    None
                };
                if t.is_some_and(|t| other(&t)) {
                    return true;
                }
            }
        }
    }
    false
}

/// Does the result, or a value C computes from it at its width (a sum, a
/// product, a bit operation, a left shift, a negation), reach a reader outside
/// the function that the binary hands it to widened at the other sign than the
/// statement `ct`, where the widening is no longer in the p-code?  C widens such
/// a value by the sign of its own type, so the statement would change what the
/// reader sees.  Two readers are: a call argument whose zero-extension the
/// dead-bit trimming dropped (`mov %eax,%edi` before a callee that reads all of
/// `%rdi` becomes `f(v)`, and an `int v` there is sign-extended), and the
/// function's return when the return trimming narrowed it back through an
/// extension ([`note_returned_extension`]).  On x86-64 every 32-bit write
/// zero-extends, so `call neg32; mov %eax,%ebx; call other; mov %ebx,%eax; ret`
/// hands its callers `neg32`'s result zero-extended, as a reload or
/// `mov %eax,%eax` does; an `int` statement there would become the function's
/// own return type, whose callers sign-extend.
fn widened_at_other_sign(data: &Funcdata, family: &[VarnodeId], ct: &Datatype) -> bool {
    let signed = ct.get_metatype() == type_metatype::TYPE_INT;
    let size = ct.get_size();
    let returned = data.kuna_callret_returned().iter().any(|&(s, from)| from == size && s != signed);
    let mut work: Vec<VarnodeId> = family.to_vec();
    let mut seen: std::collections::HashSet<VarnodeId> = work.iter().copied().collect();
    while let Some(v) = work.pop() {
        let Some(node) = data.vbank().get(v) else { continue };
        for r in node.descend_iter() {
            let Some(o) = data.obank().get(r) else { continue };
            let slots = || (1..o.num_input()).filter(|&i| o.get_in(i) == Some(v));
            match o.code() {
                OpCode::CPUI_RETURN => {
                    if returned && slots().next().is_some() {
                        return true;
                    }
                }
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    if signed && slots().any(|i| zero_extended_argument(data, r, i, size, o.num_input())) {
                        return true;
                    }
                }
                OpCode::CPUI_COPY
                | OpCode::CPUI_MULTIEQUAL
                | OpCode::CPUI_INDIRECT
                | OpCode::CPUI_INT_ADD
                | OpCode::CPUI_INT_SUB
                | OpCode::CPUI_INT_MULT
                | OpCode::CPUI_INT_AND
                | OpCode::CPUI_INT_OR
                | OpCode::CPUI_INT_XOR
                | OpCode::CPUI_INT_LEFT
                | OpCode::CPUI_INT_NEGATE
                | OpCode::CPUI_INT_2COMP => {
                    let Some(out) = o.get_out() else { continue };
                    if seen.len() < 256
                        && data.vbank().get(out).is_some_and(|n| n.get_size() == size)
                        && seen.insert(out)
                    {
                        work.push(out);
                    }
                }
                _ => {}
            }
        }
    }
    false
}

/// Did the dead-bit trimming drop a zero-extension of the `size`-byte argument
/// in `slot` of the call `call` (`kuna_truncarg`'s record)?
fn zero_extended_argument(data: &Funcdata, call: OpId, slot: int4, size: int4, ninputs: int4) -> bool {
    data.get_call_specs_index(call)
        .is_some_and(|i| data.get_call_specs(i).is_zext_trimmed_input(slot, size, ninputs))
}

/// (Called by `RuleSubvarZext` and `RuleSubvarSext`.)  An extension from
/// `from` bytes, at the sign when `signed`, was just narrowed back and, with
/// it, the function's returned value: the value the function returns reaches
/// its callers converted at that sign.
pub fn note_returned_extension(data: &mut Funcdata, signed: bool, from: int4) {
    if data.kuna_has_integer_callret_types() {
        data.kuna_note_callret_returned((signed, from));
    }
}

/// Does the caller use a stated pointer as something other than a pointer to
/// the stated pointee?  A value it loads through the pointer must not flow
/// back into the pointer's own variable (`p = p[2]` makes one variable both
/// the pointer and what it points to).  A primitive pointee of N bytes must be
/// read and written N bytes at a time, at offsets and steps that are multiples
/// of N (unknown bytes too: `undefined8 *` prints as `unsigned long *`); a
/// `void *` must not be offset at all.  Anything else prints as a cast at every
/// such use where the caller's own type prints none.  A composite pointee is
/// left to `protoorder`'s own layout check.
fn accesses_disagree(data: &Funcdata, outvn: VarnodeId, ct: &Datatype) -> bool {
    if ct.get_metatype() != type_metatype::TYPE_PTR {
        return false;
    }
    let Some(pointee) = ct.get_ptr_to() else { return false };
    let size = match pointee.get_metatype() {
        type_metatype::TYPE_VOID => 0,
        type_metatype::TYPE_INT
        | type_metatype::TYPE_UINT
        | type_metatype::TYPE_BOOL
        | type_metatype::TYPE_FLOAT
        | type_metatype::TYPE_UNKNOWN
        | type_metatype::TYPE_PTR => pointee.get_size() as i64,
        _ => return false,
    };
    let family = with_returned_values(data, crate::kuna_protoorder::value_family(data, outvn));
    let Some((accesses, places, _)) = crate::kuna_protoorder::accesses_through(data, &family) else { return true };
    if accesses.iter().any(|a| family.contains(&a.value)) {
        return true;
    }
    if size == 0 {
        return places.iter().any(|&(c, stride)| c != 0 || stride != 0);
    }
    places.iter().any(|&(c, stride)| c % size != 0 || stride % size != 0)
        || accesses.iter().any(|a| a.size as i64 != size)
}

/// `family`, and when the function returns a member of it, every other value
/// the function returns: an undeclared return type follows the value, so a
/// type the call's result takes becomes the function's own return type and
/// reaches everything else it returns.
fn with_returned_values(data: &Funcdata, mut family: Vec<VarnodeId>) -> Vec<VarnodeId> {
    let returned = family.iter().any(|&v| {
        data.vbank().get(v).is_some_and(|n| {
            n.descend_iter().any(|r| {
                data.obank().get(r).is_some_and(|o| o.code() == OpCode::CPUI_RETURN && o.get_in(1) == Some(v))
            })
        })
    });
    if !returned || data.get_func_proto().is_output_locked() {
        return family;
    }
    let rets: Vec<VarnodeId> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter_map(|r| data.obank().get(r).filter(|o| !o.is_dead()).and_then(|o| o.get_in(1)))
        .collect();
    for r in rets {
        for v in crate::kuna_protoorder::value_family(data, r) {
            if !family.contains(&v) {
                family.push(v);
            }
        }
    }
    family
}

/// The type the call `call` is declared (output-locked) or stated to return.
fn result_type(data: &Funcdata, call: OpId) -> Option<Rc<Datatype>> {
    let fc = data.get_call_specs(data.get_call_specs_index(call)?);
    if fc.proto().is_output_locked() {
        return fc.proto().get_output_type().cloned();
    }
    Some(Rc::clone(&data.kuna_callret_type(key(fc.get_entry_address())?)?.ct))
}

/// The declared type of the call `call`'s parameter `slot`, when it is locked.
fn declared_param_type(data: &Funcdata, call: OpId, slot: int4) -> Option<Rc<Datatype>> {
    let fc = data.get_call_specs(data.get_call_specs_index(call)?);
    let param = fc.proto().get_param(slot - 1)?;
    if !param.is_type_locked() {
        return None;
    }
    param.get_type().cloned()
}
