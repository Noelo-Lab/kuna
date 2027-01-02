//! (kuna `calltargettype`, P5) An indirect call's target takes the type of the
//! call.
//!
//! Type recovery types the target of an indirect call `code *`, a pointer to a
//! function of unknown signature, and C has no spelling for that: kuna prints
//! it `void *`, so every call through one is a call of a `void *`, which no C
//! compiler accepts.
//!
//! ```text
//!   (**(void **)&tbl[a0 * 8UL])();
//!   void *v1;  v1 = *(void **)&tbl[(a0 & 0xffffffff) * 8];  return (*v1)(a1,7) + 1;
//! ```
//!
//! The call itself states a signature: what it returns is the type of its
//! output (`void` when it has none) and what it takes is the type of each
//! argument it passes. Once every variable has its final type, this pass builds
//! that function-pointer type for each indirect call and gives it to the value
//! the call is made through, so the call reads as a call of a function pointer
//! whose parameters are exactly the arguments passed:
//!
//! ```text
//!   (**(void (**)(void))&tbl[a0 * 8UL])();
//!   int (*v1)(unsigned int,unsigned long);  ...  return (*v1)(a1,7) + 1;
//! ```
//!
//! The type must also be one C would pass the same way. Laid out under the
//! default model (a `__thiscall` call's own model, whose `this` is ECX), every
//! parameter has to sit in the storage the call passes that argument in and the
//! result where the call leaves it: a `float` that
//! recovery holds as an `unsigned int` in `xmm0` or `s0` would otherwise be
//! passed in `edi` or `r0`, and a `double`'s bits in `rdi` would be passed in
//! `xmm0`, so a call like that is left alone. So is one after which a value it
//! overwrites is still read -- a result in `xmm0` that its recovered output
//! does not hold.
//!
//! Four kinds of target are retyped:
//!
//! * a value of another type, which today is cast to `void *` at the call: the
//!   cast is to the call's own type instead;
//! * a constant address (`(*(void (*)(int))0x1230)(5)`), cast at the call too: no
//!   variable holds it that could be declared;
//! * an expression (`*(void **)p`, `((void **)a0)[9]`): its value and, through
//!   the loads and pointer arithmetic it is computed by, the pointers it is read
//!   through, so the cast already printed on the way names the function pointer;
//! * a variable that holds the target, when nothing it exchanges values with
//!   fixes another function type: a local and, in C output, a parameter, whose
//!   prototype slot takes the type too, and a global.
//!
//! A field of a record the target is read from is not: its call is cast to the
//! call's type at the call ([`bare_call`]), and a function printed alone prints
//! the record as the factory holds it. A buffered whole-program run, which has
//! every call it prints, drops the casts and declares the field where they all
//! agree ([`FieldCall`]).
//!
//! A variable that feeds calls of different signatures has no single type, so
//! it is left alone rather than guessed. So is one whose address is taken, a
//! type-locked or returned one, and one that is also dereferenced or offset,
//! which is a data pointer too. A variable that receives a function's address
//! takes the type only when that function's declared prototype is exactly the
//! call's type, since C requires the two to match. One handed to a parameter
//! declared as a pointer to code or to a library callback slot (`qsort`'s
//! comparator, `signal`'s handler), whose header type is its own, keeps its
//! type, as does one stored through a pointer or copied into a variable that
//! already has a function-pointer type other than the call's. An argument
//! printed as an address computed from a base (`&v4`, `&a1[2]`) has the base's C
//! type rather than its own, so the call's type takes `void *` there.
//!
//! In C output a target left with a pointer C cannot call is cast to its call's
//! type at each call instead ([`uncallable_target_cast`]), and so is a target
//! whose read is still cast to one ([`callable_cast`]): a field read through a
//! pointer of another type, `((char **)p)[1]`, keeps that type at the read.
//!
//! Gated by [`ArchContext::call_target_type`](crate::context::ArchContext)
//! (option `calltargettype on|off`), which is set only together with `ctypes`:
//! without C's own spelling the target prints the upstream `code *`, and nothing
//! here runs.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::{HighVariableId, OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype, TypeFactory};
use crate::fspec::{FuncProto, ParameterPieces, ProtoParameter, PrototypePieces};
use crate::funcdata::Funcdata;

/// A call through a field of a synthesized record that C cannot call as the
/// record declares it. Every such call is listed, one whose type is not known
/// too, so that a whole-program run declares the field only from all of them.
#[derive(Debug, Clone)]
pub struct FieldCall {
    pub op: OpId,
    pub record: String,
    pub field: String,
}

/// Carries `calltargettype` to the DWARF type mapper, which runs at `load file`
/// before any option is applied; the CLI exports it ahead of the load.
pub const CALLTARGETTYPE_ENV: &str = "KUNA_CALLTARGETTYPE";

/// Does the DWARF mapper give a pointer to a `DW_TAG_subroutine_type` its
/// prototype rather than a `void` pointee.
pub fn dwarf_function_types() -> bool {
    crate::kuna_loadoptions::scoped(|o| o.calltargettype).unwrap_or_else(crate::kuna_loadoptions::env::calltargettype)
}

/// (kuna) `ActionCallTargetType` -- type each indirect call's target from the
/// call (option `calltargettype`).
pub struct ActionCallTargetType {
    base: ActionBase,
}

impl ActionCallTargetType {
    /// Construct the action in the given group.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionCallTargetType { base: ActionBase::new(0, "calltargettype", g) })
    }
}

impl Action for ActionCallTargetType {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionCallTargetType { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        data.kuna_clear_call_target_types();
        if data.get_arch().call_target_type {
            retype_call_targets(data);
        }
        0
    }
}

/// Is `ty` a pointer C cannot call and kuna does not cast at a call: a pointer
/// to the prototype-less `code` or to `void`.
fn uncallable_pointer(ty: &Datatype) -> bool {
    if ty.get_metatype() != type_metatype::TYPE_PTR {
        return false;
    }
    ty.get_ptr_to().is_some_and(|to| match to.get_metatype() {
        type_metatype::TYPE_VOID => true,
        type_metatype::TYPE_CODE => to.get_code_prototype().is_none(),
        _ => false,
    })
}

/// The cast an indirect call `op` needs on its target `cur` when that is still a
/// pointer C cannot call: the call's own type, recorded for a target whose uses
/// disagree about it.
pub fn uncallable_target_cast(data: &Funcdata, op: OpId, slot: int4, cur: &Datatype) -> Option<Rc<Datatype>> {
    if slot != 0 || !data.get_arch().call_target_c || !uncallable_pointer(cur) {
        return None;
    }
    data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_CALLIND)?;
    data.kuna_call_target_type(op)
}

/// The cast an indirect call `op` takes on its target in `slot` in place of
/// `cast`, when `cast` is to a pointer C cannot call: the call's own type. A
/// target read through a pointer of another type (`((char **)p)[1]`) keeps that
/// pointer's element type at the read whatever its variable is retyped to.
pub fn callable_cast(data: &mut Funcdata, op: OpId, slot: int4, cast: Option<Rc<Datatype>>) -> Option<Rc<Datatype>> {
    let cast = cast?;
    let callind = data.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_CALLIND);
    if slot != 0 || !callind || !data.get_arch().call_target_c || !uncallable_pointer(&cast) {
        return Some(cast);
    }
    let Some(tlst) = data.get_arch().types_rc() else { return Some(cast) };
    let built = data.kuna_call_target_type(op).or_else(|| call_type(data, &*tlst, op));
    Some(built.unwrap_or(cast))
}

fn matches_stated_call(pieces: &PrototypePieces, nargs: usize) -> bool {
    let fixed = pieces.intypes.len();
    let arity = if pieces.has_open_input_tail() { fixed <= nargs } else { fixed == nargs };
    let returned = pieces.outtype.iter().filter(|t| t.get_metatype() != type_metatype::TYPE_VOID);
    arity && returned.chain(&pieces.intypes).all(|t| spellable(t, t.get_size()))
}

/// A site declaration describes the conversion at the call, not the type
/// of the slot. A slot can already be a function pointer, but with another
/// signature. Unlike inference, this needs no guess from live clobbers.
pub(crate) fn stated_target_cast(data: &Funcdata, op: OpId, cur: &Datatype, casting: bool) -> Option<Rc<Datatype>> {
    if !data.get_arch().call_target_c {
        return None;
    }
    let pieces = stated_pieces(data, op)?;
    let o = data.obank().get(op)?;
    let fixed = pieces.intypes.len();
    let args = (o.num_input() - 1) as usize;
    if !matches_stated_call(&pieces, args) {
        return None;
    }
    let tlst = data.get_arch().types_rc()?;
    let code = tlst.get_type_code_proto(&pieces).ok()?;
    let built = code.get_code_prototype()?;
    if !casting && cur.get_ptr_to().is_some_and(|to| to.get_code_prototype().is_some_and(|p| same_prototype(p, built))) {
        return None;
    }
    if !passes_like_the_call(data, op, built, fixed, o.get_out()) {
        return None;
    }
    let size = data.vbank().get(o.get_in(0)?)?.get_size();
    tlst.get_type_pointer(size, code, o.get_addr().get_space()?.get_word_size()).ok()
}

/// Is `ty` a pointer to a function with a prototype.
fn function_pointer(ty: &Datatype) -> bool {
    ty.get_metatype() == type_metatype::TYPE_PTR
        && ty
            .get_ptr_to()
            .is_some_and(|to| to.get_metatype() == type_metatype::TYPE_CODE && to.get_code_prototype().is_some())
}

/// Is `ty` a pointer to code, with or without a prototype.
fn code_pointer(ty: &Datatype) -> bool {
    ty.get_metatype() == type_metatype::TYPE_PTR
        && ty.get_ptr_to().is_some_and(|to| to.get_metatype() == type_metatype::TYPE_CODE)
}

/// Do `a` and `b` spell the same C type. A named type is its name: the factory
/// can hold a declaration and the completed definition of one record side by
/// side, and both are the same type to C.
fn same_type(a: &Rc<Datatype>, b: &Rc<Datatype>) -> bool {
    if Rc::ptr_eq(a, b) || a.compare(b, 10).is_ok_and(|c| c == 0) {
        return true;
    }
    if a.get_metatype() != b.get_metatype() || a.get_size() != b.get_size() && a.get_name().is_empty() {
        return false;
    }
    if !a.get_name().is_empty() {
        return a.get_name() == b.get_name() && a.get_id() == b.get_id();
    }
    match a.get_metatype() {
        type_metatype::TYPE_PTR => a.get_ptr_to().zip(b.get_ptr_to()).is_some_and(|(x, y)| same_type(&x, &y)),
        type_metatype::TYPE_CODE => {
            a.get_code_prototype().zip(b.get_code_prototype()).is_some_and(|(x, y)| same_prototype(x, y))
        }
        _ => false,
    }
}

/// Are `a` and `b` one record: its declaration and its completed definition,
/// which the factory holds side by side (a member pointing back at its own
/// record names the declaration) and C spells alike.
pub fn same_record(a: &Datatype, b: &Datatype) -> bool {
    matches!(a.get_metatype(), type_metatype::TYPE_STRUCT | type_metatype::TYPE_UNION)
        && a.get_metatype() == b.get_metatype()
        && !a.get_name().is_empty()
        && a.get_name() == b.get_name()
        && a.get_id() == b.get_id()
}

/// Do two prototypes take and return the same C types.
fn same_prototype(a: &FuncProto, b: &FuncProto) -> bool {
    let same = |x: Option<&Rc<Datatype>>, y: Option<&Rc<Datatype>>| match (x, y) {
        (Some(x), Some(y)) => same_type(x, y),
        (x, y) => x.is_none() && y.is_none(),
    };
    a.num_params() == b.num_params()
        && a.is_dotdotdot() == b.is_dotdotdot()
        && same(a.get_output_type(), b.get_output_type())
        && (0..a.num_params()).all(|i| same(a.get_param(i).and_then(|p| p.get_type()), b.get_param(i).and_then(|p| p.get_type())))
}

/// Can `ty` be a parameter or return type of a `size`-byte value as printed.
fn spellable(ty: &Datatype, size: i32) -> bool {
    let union_pointer = ty.get_metatype() == type_metatype::TYPE_PTR;
    if ty.get_size() != size || (ty.needs_resolution() && !union_pointer) || ty.is_variable_length() {
        return false;
    }
    let scalar = match ty.get_metatype() {
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN => Some(&[1, 2, 4, 8][..]),
        type_metatype::TYPE_FLOAT => Some(&[4, 8, 10, 16][..]),
        _ => None,
    };
    if scalar.is_some_and(|sizes| !sizes.contains(&size)) {
        return false;
    }
    !matches!(
        ty.get_metatype(),
        type_metatype::TYPE_VOID
            | type_metatype::TYPE_CODE
            | type_metatype::TYPE_SPACEBASE
            | type_metatype::TYPE_ARRAY
            | type_metatype::TYPE_PARTIALSTRUCT
            | type_metatype::TYPE_PARTIALUNION
            | type_metatype::TYPE_PARTIALENUM
    )
}

/// Is `vn` printed inline as an address computed from a base -- `&v4`,
/// `&a1[2]` -- whose C type is the base's, not necessarily `vn`'s own.
fn prints_as_address(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).filter(|v| v.is_implied() && v.is_written()).and_then(|v| v.get_def()).is_some_and(
        |def| {
            data.obank()
                .get(def)
                .is_some_and(|o| matches!(o.code(), OpCode::CPUI_PTRSUB | OpCode::CPUI_PTRADD))
        },
    )
}

/// The pointer to a function returning the type of `op`'s output (`void` when it
/// has none) and taking the types of its arguments, or `None` when one of them
/// has no C spelling.  A prototype stated at the call gives the types instead.
fn call_type(data: &mut Funcdata, tlst: &dyn TypeFactory, op: OpId) -> Option<Rc<Datatype>> {
    let (out, args, target) = {
        let o = data.obank().get(op)?;
        let args: Vec<VarnodeId> = (1..o.num_input()).filter_map(|i| o.get_in(i)).collect();
        (o.get_out(), args, o.get_in(0)?)
    };
    let wordsize = data.obank().get(op)?.get_addr().get_space().map(|s| s.get_word_size()).unwrap_or(1);
    let mut pieces = PrototypePieces { first_var_arg_slot: -1, ..Default::default() };
    let mut gains = data.vbank().get(target)?.is_constant();
    pieces.outtype = Some(match out {
        Some(out) => {
            let size = data.vbank().get(out)?.get_size();
            let ty = data.vn_high_type_def_facing(out);
            // C returns a number elsewhere than the DATA pointer in this register.
            let pointer = data
                .get_call_specs_index(op)
                .filter(|_| ty.get_metatype() != type_metatype::TYPE_PTR)
                .and_then(|i| crate::p4_calls::kuna_pointerslots::call_result(data, op, data.get_call_specs(i)));
            let ty = pointer.unwrap_or(ty);
            // `void *` is what the register alone says, here or in type recovery. A use
            // that names a pointee made the result a pointer without it.
            gains |= ty.get_ptr_to().is_some_and(|to| to.get_metatype() == type_metatype::TYPE_VOID)
                && data
                    .get_call_specs_index(op)
                    .is_some_and(|i| crate::p4_calls::kuna_pointerslots::returns_pointer(data, op, data.get_call_specs(i)));
            if !spellable(&ty, size) {
                return None;
            }
            ty
        }
        None => tlst.get_type_void().ok()?,
    });
    for (slot, vn) in (1..).zip(args) {
        let size = data.vbank().get(vn)?.get_size();
        let ty = if prints_as_address(data, vn) {
            let void = tlst.get_type_void().ok()?;
            tlst.get_type_pointer(size, void, wordsize).ok()?
        } else {
            data.vn_high_type_read_facing(vn, op)
        };
        let ty = crate::p4_calls::kuna_pointerslots::argument_type(data, op, slot, &ty).unwrap_or(ty);
        let resolved = ty.needs_resolution() && data.get_union_field(&ty, op, slot).is_some_and(|r| r.get_field_num() >= 0);
        if !spellable(&ty, size) || resolved {
            return None;
        }
        pieces.intypes.push(ty);
        pieces.innames.push(String::new());
    }
    let nargs = pieces.intypes.len();
    if let Some(stated) = stated_pieces(data, op) {
        let fixed = stated.intypes.len();
        if !matches_stated_call(&stated, nargs) {
            return None;
        }
        pieces.outtype = stated.outtype.or(pieces.outtype);
        pieces.intypes = stated.intypes;
        pieces.innames.truncate(fixed);
        pieces.first_var_arg_slot = stated.first_var_arg_slot;
    }
    // A call of a constant, or one whose result only its register makes a pointer, was
    // no C before it had this type. A compiler that accepts it hides a missing argument.
    if gains
        && stated_pieces(data, op).is_none()
        && crate::p4_calls::kuna_forwardedargs::may_be_missing(data, op)
    {
        return None;
    }
    if clobber_is_read(data, op) {
        return None;
    }
    let thiscall = data
        .get_call_specs_index(op)
        .map(|i| data.get_call_specs(i).proto())
        .filter(|p| p.has_model() && p.model().has_this_pointer())
        .map(|p| p.model().get_name().to_string());
    let code = match thiscall {
        Some(model) => tlst.get_type_code_proto_named(&pieces, &model),
        None => tlst.get_type_code_proto(&pieces),
    }
    .ok()?;
    if !passes_like_the_call(data, op, code.get_code_prototype()?, pieces.intypes.len(), out) {
        return None;
    }
    let size = data.vbank().get(target)?.get_size();
    tlst.get_type_pointer(size, code, wordsize).ok()
}

/// Is a value the call `op` overwrites read afterwards?  The call then hands
/// back something its recovered output does not hold (a `double` left in
/// `xmm0` that the caller stores), and a call through the type would not.
fn clobber_is_read(data: &Funcdata, op: OpId) -> bool {
    let mut cur = data.op_previous_op(op);
    while let Some(prev) = cur {
        let Some(o) = data.obank().get(prev).filter(|o| o.code() == OpCode::CPUI_INDIRECT) else { break };
        let ours = o
            .get_in(1)
            .and_then(|iop| data.vbank().get(iop))
            .is_some_and(|iop| crate::funcdata_varnode::op_iop_decode(iop.get_addr().get_offset()) == op);
        let read = o.get_out().and_then(|v| data.vbank().get(v)).is_some_and(|v| !v.has_no_descend());
        // (kuna) A Carmel guard byte that is only handed on is no value the C still reads.
        let read = read && !o.get_out().is_some_and(|vn| data.get_arch().carmel_entry_word
            && crate::p4_calls::kuna_callguards::only_passed_on(data, vn));
        if ours && o.is_indirect_creation() && read {
            return true;
        }
        cur = data.op_previous_op(prev);
    }
    false
}

/// Does `built`, the prototype the types lay out under the default model (the
/// call's own `__thiscall` model, for a call that has one), pass every argument
/// and return the result in the storage the call `op` uses?  A
/// value in the other register class -- a `float` held as an `unsigned int` in
/// `xmm0` or `s0`, a `double`'s bits in `rdi` -- or a record returned through
/// memory compiles to a call that passes or reads something else.  A call whose
/// prototype was stated at the call recovered no storage; the storage its
/// stated parameters were given stands in.
fn passes_like_the_call(data: &Funcdata, op: OpId, built: &FuncProto, nargs: usize, out: Option<VarnodeId>) -> bool {
    let Some(fc) = data.get_call_specs_index(op).map(|i| data.get_call_specs(i)) else {
        return false;
    };
    let locked: Vec<(Address, int4)>;
    let storage = if fc.is_input_locked() {
        let proto = fc.proto();
        locked = (0..proto.num_params())
            .filter_map(|i| proto.get_param(i))
            .map(|p| (p.get_address(), p.get_size()))
            .collect();
        &locked[..]
    } else {
        fc.final_input_storage()
    };
    if built.num_params() as usize != nargs || storage.len() != nargs {
        return false;
    }
    let plain = |p: &dyn ProtoParameter| !p.is_hidden_return() && !p.is_indirect_storage();
    let within = |p: &dyn ProtoParameter, addr: &Address, size: int4| {
        let space = |a: &Address| a.get_space().map(|s| s.get_index());
        plain(p) && space(&p.get_address()).is_some() && space(&p.get_address()) == space(addr) && {
            let (lo, hi) = (addr.get_offset(), addr.get_offset() + size as u64);
            let at = p.get_address().get_offset();
            lo <= at && at + p.get_size() as u64 <= hi
        }
    };
    let params = storage
        .iter()
        .enumerate()
        .all(|(i, (addr, size))| built.get_param(i as int4).is_some_and(|p| within(p, addr, *size)));
    let result = match out.and_then(|v| data.vbank().get(v)) {
        Some(v) => within(built.get_output(), v.get_addr(), v.get_size()),
        None => true,
    };
    params && result
}

/// The prototype declared at the call `op` itself (`override prototype`, the
/// `callproto` assertion), not read from a callee or a format string.  Its
/// target is still the untyped value the call goes through, and the
/// declaration is the type that value is called as.
fn stated_pieces(data: &Funcdata, op: OpId) -> Option<PrototypePieces> {
    let at = data.obank().get(op)?.get_addr();
    let overrides = data.get_override();
    if overrides.is_format_call(at) {
        return None;
    }
    overrides.find_proto_override(at)?.pieces().cloned()
}

/// The indirect calls a high is the target of, with the type each one states.
type Group = Vec<(OpId, Rc<Datatype>)>;

/// Type every indirect call's target from the call (see the module docs).
pub fn retype_call_targets(data: &mut Funcdata) {
    let Some(tlst) = data.get_arch().types_rc() else { return };
    let tlst: &dyn TypeFactory = &*tlst;
    note_field_calls(data);
    let mut groups: BTreeMap<HighVariableId, Group> = BTreeMap::new();
    let mut casts: Vec<(OpId, Rc<Datatype>)> = Vec::new();
    let ops: Vec<OpId> = (0..data.num_calls())
        .filter(|&i| {
            let fc = data.get_call_specs(i);
            (!fc.is_input_locked() && !fc.is_dotdotdot()) || stated_pieces(data, fc.get_op()).is_some()
        })
        .map(|i| data.get_call_specs(i).get_op())
        .collect();
    for op in ops {
        let Some(target) = data
            .obank()
            .get(op)
            .filter(|o| o.code() == OpCode::CPUI_CALLIND && !o.is_dead())
            .and_then(|o| o.get_in(0))
        else {
            continue;
        };
        let Some(v) = data.vbank().get(target) else { continue };
        // A constant has no variable to declare, so its call casts it.
        let high = v.get_high().filter(|_| !v.is_constant());
        if high.is_none() && !v.is_constant() {
            continue;
        }
        let current = data.vn_high_type_read_facing(target, op);
        if function_pointer(&current) {
            continue;
        }
        let Some(ty) = call_type(data, tlst, op) else { continue };
        match high.filter(|_| uncallable_pointer(&current)) {
            Some(high) => groups.entry(high).or_default().push((op, ty)),
            None => casts.push((op, ty)),
        }
    }
    for (op, ty) in casts {
        data.kuna_set_call_target_type(op, ty);
    }
    let mut chosen: BTreeMap<HighVariableId, Rc<Datatype>> = BTreeMap::new();
    for (high, group) in &groups {
        let ty = &group[0].1;
        if group.iter().any(|(_, t)| !same_type(t, ty)) {
            continue;
        }
        let ops: BTreeSet<OpId> = group.iter().map(|(op, _)| *op).collect();
        if retypable(data, *high, ty, &ops) {
            chosen.insert(*high, Rc::clone(ty));
        }
    }
    let linked_disagree: Vec<HighVariableId> = chosen
        .iter()
        .filter(|(high, ty)| {
            linked_highs(data, **high)
                .iter()
                .any(|other| chosen.get(other).is_some_and(|t| !same_type(t, ty)))
        })
        .map(|(high, _)| *high)
        .collect();
    for high in linked_disagree {
        chosen.remove(&high);
    }
    if data.get_arch().call_target_c {
        for (high, group) in &groups {
            for (op, ty) in group {
                if !bare_call(data, *op, chosen.contains_key(high)) {
                    data.kuna_set_call_target_type(*op, Rc::clone(ty));
                }
            }
        }
    }
    for (high, ty) in chosen {
        retype_high(data, tlst, high, &ty);
    }
}

/// List every indirect call `data` makes through a field of a synthesized
/// record ([`FieldCall`]).
fn note_field_calls(data: &mut Funcdata) {
    for i in 0..data.num_calls() {
        let op = data.get_call_specs(i).get_op();
        if !data.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_CALLIND && !o.is_dead()) {
            continue;
        }
        let Some((rec, field)) = uncallable_field(data, op) else { continue };
        if crate::kuna_structsynth::ledger::is_minted(&rec) {
            data.kuna_add_field_call(FieldCall { op, record: rec.get_name().to_string(), field });
        }
    }
}

/// Can a header declare a field of any record with `ty`: does it name only C's
/// own types and records, whose tags are declared ahead of every definition. An
/// enum or a typedef can be declared after the record.
pub fn declarable_in_record(ty: &Datatype) -> bool {
    if ty.is_enum_type() || ty.get_typedef().is_some() {
        return false;
    }
    match ty.get_metatype() {
        type_metatype::TYPE_ARRAY => false,
        type_metatype::TYPE_PTR => ty.get_ptr_to().is_none_or(|to| declarable_in_record(&to)),
        type_metatype::TYPE_CODE => ty.get_code_prototype().is_none_or(|proto| {
            proto.get_output_type().is_none_or(|out| declarable_in_record(out))
                && (0..proto.num_params())
                    .filter_map(|i| proto.get_param(i)?.get_type())
                    .all(|param| declarable_in_record(param))
        }),
        _ => true,
    }
}

/// The record and the field the target of `op` is printed as a read of
/// (`o->fn`), when that field is a pointer C cannot call ([`uncallable_pointer`]).
fn uncallable_field(data: &mut Funcdata, op: OpId) -> Option<(Rc<Datatype>, String)> {
    let (ptr, addresses) = read_from_record(data, op)?;
    let (rec, off) = uncallable_member(&ptr, addresses)?;
    let field = (0..).map_while(|i| rec.get_field(i)).find(|f| f.offset == off)?;
    let name = field.name.clone();
    Some((rec, name))
}

/// The pointer the target of `op` is loaded through, and the offset the load
/// adds to it in its space's addressable units, when the target is an implied
/// load (`*(p + off)`).
fn read_from_record(data: &mut Funcdata, op: OpId) -> Option<(Rc<Datatype>, int4)> {
    let target = data.obank().get(op)?.get_in(0)?;
    let v = data.vbank().get(target).filter(|v| v.is_implied() && v.is_written())?;
    let load = data.obank().get(v.get_def()?).filter(|o| o.code() == OpCode::CPUI_LOAD)?;
    let (addr, at) = (load.get_in(1)?, v.get_def()?);
    let ptrsub = data
        .vbank()
        .get(addr)
        .filter(|a| a.is_implied() && a.is_written())
        .and_then(|a| a.get_def())
        .filter(|d| data.obank().get(*d).is_some_and(|o| o.code() == OpCode::CPUI_PTRSUB));
    let (base, at, addresses) = match ptrsub {
        Some(d) => {
            let o = data.obank().get(d)?;
            let c = data.vbank().get(o.get_in(1)?).filter(|c| c.is_constant())?;
            (o.get_in(0)?, d, int4::try_from(c.get_offset()).ok()?)
        }
        None => (addr, at, 0),
    };
    Some((data.vn_high_type_read_facing(base, at), addresses))
}

/// The record behind `ptr`, or nested in it, that declares a pointer C cannot
/// call at `addresses`, and that field's byte offset in the record.
fn uncallable_member(ptr: &Datatype, addresses: int4) -> Option<(Rc<Datatype>, int4)> {
    let mut off = addresses.checked_mul(int4::try_from(ptr.get_word_size().unwrap_or(1)).ok()?)?;
    let mut rec = ptr.get_ptr_to()?;
    for _ in 0..8 {
        if rec.get_metatype() != type_metatype::TYPE_STRUCT {
            return None;
        }
        let field = (0..).map_while(|i| rec.get_field(i)).find(|f| {
            f.offset <= off && off < f.offset + f.field_type.get_size().max(1)
        })?;
        if field.offset == off && uncallable_pointer(&field.field_type) {
            return Some((rec, off));
        }
        off -= field.offset;
        rec = Rc::clone(&field.field_type);
    }
    None
}

/// Does the call `op` print without a cast: the calls through its target agree
/// (`agreed`), and the target is not a read of a record field whose type C
/// cannot call ([`uncallable_field`]). A field that holds a function
/// pointer is called bare.
///
/// Such a read prints as the member access (`a0->field_0x10`), and the member
/// access has the field's C type whatever type the value read is given, so the
/// call is cast to its own type there (`(*(void (*)(void))a0->field_0x10)()`)
/// and the field keeps the type its record gives it. Chapter 05 of the spec
/// says why one function's calls declare no field.
fn bare_call(data: &mut Funcdata, op: OpId, agreed: bool) -> bool {
    agreed && uncallable_field(data, op).is_none()
}

fn instances(data: &Funcdata, high: HighVariableId) -> Vec<VarnodeId> {
    data.high_bank()
        .get(high)
        .map(|h| (0..h.num_instances()).map(|i| h.get_instance(i)).collect())
        .unwrap_or_default()
}

fn high_of(data: &Funcdata, vn: VarnodeId) -> Option<HighVariableId> {
    data.vbank().get(vn).and_then(|v| v.get_high())
}

/// The highs a value of `high` is copied to or from.
fn linked_highs(data: &Funcdata, high: HighVariableId) -> BTreeSet<HighVariableId> {
    let mut out = BTreeSet::new();
    for vn in instances(data, high) {
        let Some(v) = data.vbank().get(vn) else { continue };
        let mut ops: Vec<OpId> = v.descend_iter().collect();
        ops.extend(v.get_def().filter(|_| v.is_written()));
        for op in ops {
            let Some(o) = data.obank().get(op) else { continue };
            if !matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT) {
                continue;
            }
            let ends = o.get_out().into_iter().chain((0..o.num_input()).filter_map(|i| o.get_in(i)));
            for end in ends {
                if let Some(h) = high_of(data, end).filter(|h| *h != high) {
                    out.insert(h);
                }
            }
        }
    }
    out
}

/// The prototype slot of the parameter `vn` is the input of, when the function's
/// inputs are recovered rather than declared.
fn param_slot(data: &Funcdata, vn: VarnodeId) -> Option<int4> {
    let v = data.vbank().get(vn).filter(|v| v.is_input() && !v.is_persist())?;
    let proto = data.get_func_proto();
    if proto.is_input_locked() || !proto.has_store() {
        return None;
    }
    (0..proto.num_params()).find(|&i| {
        proto.get_param(i).is_some_and(|p| {
            !p.is_type_locked()
                && !p.is_this_pointer()
                && !p.is_hidden_return()
                && !p.is_indirect_storage()
                && p.get_address() == *v.get_addr()
                && p.get_size() == v.get_size()
        })
    })
}

/// May `high`, the target of exactly the calls `ops`, take the call type `ty`.
/// A parameter or a global takes it too: the parameter is declared with it, and
/// the global is read at it in this function.
fn retypable(data: &mut Funcdata, high: HighVariableId, ty: &Rc<Datatype>, ops: &BTreeSet<OpId>) -> bool {
    for vn in instances(data, high) {
        let Some(v) = data.vbank().get(vn) else { return false };
        if v.is_constant() || (v.is_type_lock() && !declares_call_type(data, vn, ty)) {
            return false;
        }
        let global = v.is_persist();
        if (global || v.is_input()) && !data.get_arch().call_target_c {
            return false;
        }
        if !global && (v.is_addr_tied() || (v.is_input() && param_slot(data, vn).is_none())) {
            return false;
        }
        let def = v.get_def().filter(|_| v.is_written());
        let uses: Vec<OpId> = v.descend_iter().collect();
        if def.is_some_and(|def| !def_agrees(data, def, high, ty)) {
            return false;
        }
        for op in uses {
            if !use_agrees(data, op, vn, high, ty, ops) {
                return false;
            }
        }
    }
    true
}

/// Is `vn` an address formed from constants alone -- a function's or a global's
/// address, which prints as the object's name.
fn constant_address(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(def) = data.vbank().get(vn).filter(|v| v.is_written()).and_then(|v| v.get_def()) else {
        return false;
    };
    data.obank().get(def).is_some_and(|o| {
        matches!(o.code(), OpCode::CPUI_PTRSUB | OpCode::CPUI_INT_ADD | OpCode::CPUI_COPY)
            && (0..o.num_input())
                .filter_map(|i| o.get_in(i))
                .all(|i| data.vbank().get(i).is_some_and(|v| v.is_constant()))
    })
}

/// The declared prototype of the function whose entry `vn`, a value formed from
/// constants alone, names.
fn declared_function(data: &Funcdata, vn: VarnodeId) -> Option<PrototypePieces> {
    let v = data.vbank().get(vn)?;
    let offset = if v.is_constant() {
        v.get_offset()
    } else {
        let o = data.obank().get(v.get_def().filter(|_| v.is_written())?)?;
        if !matches!(o.code(), OpCode::CPUI_PTRSUB | OpCode::CPUI_INT_ADD | OpCode::CPUI_COPY) {
            return None;
        }
        let mut sum = 0u64;
        for i in 0..o.num_input() {
            sum = sum.wrapping_add(data.vbank().get(o.get_in(i)?).filter(|c| c.is_constant())?.get_offset());
        }
        sum
    };
    let space = data.get_arch().manage().get_default_code_space()?;
    data.get_arch().callee_proto_pieces(&Address::new(Rc::clone(space), offset))
}

/// Is `vn` the address of a function declared with exactly the call type `ty`,
/// which C then accepts into a variable of that type.
fn declares_call_type(data: &Funcdata, vn: VarnodeId, ty: &Datatype) -> bool {
    let Some(declared) = declared_function(data, vn) else { return false };
    let Some(built) = ty.get_ptr_to().and_then(|t| t.get_code_prototype().cloned()) else { return false };
    let out = declared.outtype.as_ref().zip(built.get_output_type()).is_some_and(|(a, b)| same_type(a, b));
    out && !declared.has_open_input_tail()
        && !built.is_dotdotdot()
        && declared.intypes.len() == built.num_params() as usize
        && declared.intypes.iter().enumerate().all(|(i, a)| {
            built.get_param(i as int4).and_then(|p| p.get_type()).is_some_and(|b| same_type(a, b))
        })
}

/// Does the op writing a member of `high` hand it a value C accepts into `ty`.
fn def_agrees(data: &mut Funcdata, def: OpId, high: HighVariableId, ty: &Rc<Datatype>) -> bool {
    let Some(o) = data.obank().get(def) else { return false };
    match o.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT => {
            let ins: Vec<VarnodeId> = (0..o.num_input()).filter_map(|i| o.get_in(i)).collect();
            let indirect = o.code() == OpCode::CPUI_INDIRECT;
            for (slot, vn) in ins.into_iter().enumerate() {
                if indirect && slot == 1 {
                    continue;
                }
                let Some(v) = data.vbank().get(vn) else { return false };
                if v.is_constant() {
                    if v.get_offset() != 0 && !declares_call_type(data, vn, ty) {
                        return false;
                    }
                    continue;
                }
                if high_of(data, vn) == Some(high) {
                    continue;
                }
                if constant_address(data, vn) {
                    if !declares_call_type(data, vn, ty) {
                        return false;
                    }
                    continue;
                }
                let other = data.vn_high_type_read_facing(vn, def);
                if function_pointer(&other) && !same_type(&other, ty) {
                    return false;
                }
            }
            true
        }
        OpCode::CPUI_PTRSUB | OpCode::CPUI_INT_ADD => {
            o.get_out().is_none_or(|out| !constant_address(data, out) || declares_call_type(data, out, ty))
        }
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
            let Some(i) = data.get_call_specs_index(def) else { return true };
            let proto = data.get_call_specs(i).proto();
            !(proto.is_output_locked()
                && proto.get_output_type().is_some_and(|t| function_pointer(t) && !same_type(t, ty)))
        }
        _ => true,
    }
}

/// Does reading member `vn` of `high` at `op` accept a value of type `ty`.
fn use_agrees(
    data: &mut Funcdata,
    op: OpId,
    vn: VarnodeId,
    high: HighVariableId,
    ty: &Rc<Datatype>,
    ops: &BTreeSet<OpId>,
) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    let code = o.code();
    let slot = o.get_slot(vn);
    let out = o.get_out();
    match code {
        OpCode::CPUI_RETURN => false,
        OpCode::CPUI_LOAD | OpCode::CPUI_STORE if slot == 1 => false,
        OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => false,
        OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL => {
            let Some(other) = o.get_in(1 - slot) else { return false };
            let constant = data.vbank().get(other).is_some_and(|v| v.is_constant() && v.get_offset() != 0);
            !(constant || constant_address(data, other)) || declares_call_type(data, other, ty)
        }
        OpCode::CPUI_CALLIND if slot == 0 => ops.contains(&op),
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
            let declared = crate::coreaction_infertypes::declared_input_type_local(data, op, slot);
            if code_pointer(&declared) && !same_type(&declared, ty) {
                return false;
            }
            let callee = data.get_call_specs_index(op).map(|i| data.get_call_specs(i).get_name().to_string());
            let param = usize::try_from(slot - 1).ok();
            !callee.zip(param).is_some_and(|(name, i)| crate::kuna_callbacktype::is_callback_slot(&name, i))
        }
        OpCode::CPUI_STORE if slot == 2 => {
            let Some(ptr) = o.get_in(1) else { return false };
            let ptr_ty = data.vn_high_type_read_facing(ptr, op);
            !ptr_ty.get_ptr_to().is_some_and(|to| function_pointer(&to) && !same_type(&to, ty))
        }
        OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT => {
            let Some(out) = out else { return true };
            if high_of(data, out) == Some(high) {
                return true;
            }
            let other = data.vn_high_type_def_facing(out);
            !(function_pointer(&other) && !same_type(&other, ty))
        }
        _ => true,
    }
}

/// Give every member of `high` the type `ty`, and carry it back through the
/// loads and pointer arithmetic that compute a member inline. A parameter's
/// prototype slot takes it as well, so the declaration names it.
fn retype_high(data: &mut Funcdata, tlst: &dyn TypeFactory, high: HighVariableId, ty: &Rc<Datatype>) {
    for vn in instances(data, high) {
        let (old, locked) = data.vbank().get(vn).map(|v| (Rc::clone(v.get_type()), v.is_type_lock())).expect("member");
        if locked {
            data.vn_update_type_locked(vn, Rc::clone(ty), true, true);
        } else {
            data.vn_update_type(vn, Rc::clone(ty));
        }
        carry_back(data, tlst, vn, old, Rc::clone(ty));
        if let Some(i) = param_slot(data, vn) {
            let Some(p) = data.get_func_proto().get_param(i) else { continue };
            let (name, addr) = (p.get_name().to_string(), p.get_address());
            let pieces = ParameterPieces { addr, type_: Some(Rc::clone(ty)), flags: 0 };
            data.get_func_proto_mut().set_param(i, &name, &pieces);
        }
    }
    if let Some(&first) = instances(data, high).first() {
        let _ = data.high_get_type(first);
    }
}

/// `vn`'s type went from `old` to `new`; retype the implied pointer expression
/// it is loaded through, level by level, while that expression has the type
/// that pointed at `old`.
fn carry_back(data: &mut Funcdata, tlst: &dyn TypeFactory, vn: VarnodeId, old: Rc<Datatype>, new: Rc<Datatype>) {
    let (mut vn, mut old, mut new) = (vn, old, new);
    let mut loaded = false;
    for _ in 0..16 {
        let Some(def) = data.vbank().get(vn).filter(|v| v.is_written()).and_then(|v| v.get_def()) else { return };
        let Some(o) = data.obank().get(def) else { return };
        let next = match o.code() {
            OpCode::CPUI_LOAD => o.get_in(1),
            OpCode::CPUI_COPY | OpCode::CPUI_PTRADD if loaded => o.get_in(0),
            OpCode::CPUI_PTRSUB if loaded => o
                .get_in(1)
                .and_then(|c| data.vbank().get(c))
                .filter(|c| c.is_constant() && c.get_offset() == 0)
                .and(o.get_in(0)),
            _ => None,
        };
        let is_load = o.code() == OpCode::CPUI_LOAD;
        let Some(next) = next else { return };
        let Some(nv) = data.vbank().get(next) else { return };
        if !nv.is_implied() || nv.is_type_lock() || data.lone_descend(next) != Some(def) {
            return;
        }
        let next_ty = Rc::clone(nv.get_type());
        let (want_old, next_new) = if is_load {
            let Some(to) = next_ty.get_ptr_to().filter(|_| next_ty.get_metatype() == type_metatype::TYPE_PTR) else {
                return;
            };
            if !same_type(&to, &old) {
                return;
            }
            let ws = next_ty.get_word_size().unwrap_or(1);
            let Ok(p) = tlst.get_type_pointer(nv.get_size(), Rc::clone(&new), ws) else { return };
            (next_ty, p)
        } else {
            if !same_type(&next_ty, &old) {
                return;
            }
            (next_ty, Rc::clone(&new))
        };
        data.vn_update_type(next, Rc::clone(&next_new));
        vn = next;
        old = want_old;
        new = next_new;
        loaded = true;
    }
}


#[cfg(test)]
mod tests;

