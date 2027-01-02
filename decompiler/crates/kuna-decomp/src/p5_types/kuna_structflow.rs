//! (kuna `structmerge flow`) One record for every parameter a pointer reaches
//! through a call, and for the function that returned it.
//!
//! # The gap
//!
//! `structsynth` measures one function at a time, and the ledger shares a
//! `struct_N` between two functions only by SHAPE: one reader's claims must be a
//! subset of the other's, within growth bounds. A function rarely touches more
//! than a few members of the record it is handed, so the record a program passes
//! down a call chain is declared once per function with that function's few
//! fields, and the readers of one object are given several names. `du` hands
//! its `FTS *` to `process_file`, which reads five of its members, while the
//! gnulib `fts_*` functions it calls read the rest.
//!
//! Shape is weak evidence, which is why the ledger needs its bounds. A pointer
//! passed from one function to another is not: the caller's argument and the
//! callee's parameter hold the SAME object, so their records are one record.
//!
//! # Summaries
//!
//! After each decompile of a whole-program callee-first run, [`record`] files
//! the function's summary in the architecture's [`Ledger`]:
//!
//! * the synthesized record each parameter was given, if any;
//! * every pointer value passed unchanged to a direct call (`parameter ->
//!   argument`, or any other value of the function: a call's result, a loaded
//!   field, a phi), with the synthesized record that value has, if any;
//! * every pointer kept in a member at a constant offset: loaded from it and
//!   passed on, stored or returned (back to the value it was loaded from), or
//!   stored to it;
//! * every member whose loaded pointer is indexed by a value that is not a
//!   constant;
//! * what each `RETURN` returns, in the same terms, and every result of a direct
//!   call;
//! * what `structsynth` measured and did not type ([`Measured`]): the object the
//!   function returns beside a null, and a call's result read past the record
//!   its callee stated.
//!
//! # The merge
//!
//! After the batch, [`decide`] joins, through every recorded call, the value
//! passed with the parameter it lands in -- but only where the callee ALREADY
//! types that parameter as a synthesized record. Pointer-ness and record-ness
//! are never invented here: a parameter `structsynth` left untyped joins
//! nothing, so a generic `void *` sink (`free`, a hash-table insert) does not
//! fuse every record passed to it. The caller's value need not be typed itself,
//! since one value handed to two callees is one object, but it must be a
//! pointer and not a constant.
//!
//! Two classes join only when their records agree wherever both claim:
//! the same field at every shared offset and no claim over bytes the other
//! claims at a different offset, the conflict test `structmerge siblings` uses
//! ([`crate::kuna_structmerge::shared_claims`]). An edge whose two sides
//! disagree is dropped, so a dispatcher handing one value to the handler of each
//! variant keeps the variants apart wherever their layouts differ. Edges are
//! taken in a fixed order (caller, call, argument), so the answer depends on the
//! program and not on the decompile order.
//!
//! The union of every record in a class is minted through the ledger, and a
//! record's readers take it only within a growth cap: the union claims at most
//! [`MAX_CLAIM_GROWTH`] times the fields and is at most [`MAX_SIZE_GROWTH`]
//! times the size of the record the reader had. The cap is looser than the
//! ledger's own (two and four), because the evidence is identity rather than
//! shape, but it bounds what one wrong edge can do to a reader.
//!
//! # Members
//!
//! A pointer kept in a member is evidence of the same kind: every load of one
//! member of one object yields the same pointee. Each class keeps, per member
//! offset, the values its members were seen to hold. The classes themselves
//! are the ones the calls built; a member never joins two of them, so it only
//! adds pointer members to the unions those calls decided. A member's pointees
//! must lie in one class a parameter belongs to, and the record of any other
//! pointee must agree with that class; otherwise, or where some function
//! indexes the loaded pointer (an array base, not one record), the member is
//! left alone. Unions are minted pointee first. A member whose pointee class
//! has a record -- the union every parameter of that class takes, or the one
//! record of a class with one parameter record -- is typed as a pointer to it
//! where the readers left that offset a pointer-width word typed no more
//! strongly than an opaque pointer, or left it unclaimed with no claim over its
//! bytes, or typed it as a pointer to a record of that same class, which the
//! merge renamed (the readers that wrote the old name take the union as if they
//! had written the new one). A member whose pointee is its own class is the
//! union's self pointer, unless every claim of the class is such a link: that
//! is the link block of a larger object (an intrusive list node), and a pointer
//! to a record of the block's size would retype every node put on the list. A
//! class no parameter belongs to has no record to point at: a value's record is
//! read off its variable, which may hold other values too. A member typed over
//! bytes no reader claimed is one more claim against the cap, and it is dropped
//! where it would put the union out of a reader's reach. Such a member must lie
//! within the largest record of its class: a pointer stored past every record
//! may be a member of the next element of an array of them (`t[1].parent = t`),
//! not one of this record.
//!
//! # Returns
//!
//! What a function returns is the object its callers get. A constructor returns
//! the record it allocated, or a null where it could not, so the value it
//! returns is a phi `structsynth` does not type; the family of values behind
//! the phi is measured as one base instead
//! ([`crate::kuna_structsynth::returned`]) and the measurement filed. A
//! function speaks for its result ([`speaking`]) where every value it returns is
//! a null or named above, and it returns a synthesized record, filed a
//! measurement, or only hands on what functions that speak return. An allocator
//! measures nothing of what it returns, so its callers share nothing; an error
//! code, a sentinel, the address of a member, an element or a static object is
//! not named, so a function that returns one says nothing.
//!
//! After the arguments, the results of each function that speaks join what it
//! returns, all of them or none: where two callers read two records of one
//! result, the function hands out memory with a header rather than an object,
//! and its return type is at most the header it measured itself. Two records
//! that differ only in an integer against a pointer at one offset agree, as
//! they do through an argument.
//! The claims a returned object adds are not counted against the growth cap of a
//! reader the arguments already joined ([`Spare`]): a constructor that fills
//! every field must not cost a thin reader the union it had. A function that
//! returns the object untyped takes the union as its return type where its own
//! measurement makes a record, or a parameter holds the same object, under the
//! same cap.
//!
//! # The sweep
//!
//! The convergence sweep then decompiles again the functions naming a record
//! that was merged away and the functions whose return takes a union. C reads a
//! call's result at the type its callee declares, so a return type changes only
//! together with every caller whose C rests on it ([`Uses`]), and with the same
//! of each caller that hands the result on: the sweep's line budget admits that
//! unit whole or the function keeps what it returned
//! (`kuna-cli/src/decompile_all/return_units.rs`).
//!
//! A redone parameter whose own measured
//! layout the union contains, field for field, and whose unclaimed bytes the
//! union lays out as the reader's own layout does ([`fits`]), is typed with
//! the union. A reader that hands `&p->member` on (to a call, a `RETURN` or a
//! store) keeps its own record when the union claims bytes there the reader
//! did not: those bytes are an object of their own, and a claim there would
//! retype the address handed on (gnulib `fts_stat` passes `&p->fts_stat` to
//! `fstatat`). A caller whose parameter took its type from the callee reads the
//! callee's new prototype the same way it read the old one.
//!
//! # Limits
//!
//! Only a pointer passed unchanged (offset 0) joins: `&p->member` handed to a
//! callee is a record inside a record, which is not followed. A member is typed
//! only with a record a parameter or a return holds, so a pointer only locals
//! and globals carry stays a word. Only parameters and returns are retyped: a
//! local takes the record the prototypes around it state. The sweep has the
//! batch's line budget, so a function it does not reach keeps the record it had,
//! which still exists, and one with more callers than it covers keeps what it
//! returned. Like the sweep itself the merge needs one process that decompiles the whole program
//! callee first: `kuna decompile`, `--jobs N`, `--stream` and `protoorder
//! off|lock` behave as `off`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_base::types::{int4, intb, uint4, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype, TypeFactory, TypeField};
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;
use crate::op::PcodeOp;
use crate::p5_types::kuna_structsynth::ledger::{self, FieldKey, Layout, Member};

/// How many times as many fields as a reader's record the union may claim.
pub const MAX_CLAIM_GROWTH: usize = 4;

/// How many times a reader's record's size the union may be.
pub const MAX_SIZE_GROWTH: usize = 8;

/// How many `COPY`/`CAST` links a value is followed back to what it copies.
const MAX_COPIES: usize = 64;

/// A function's key: address space index and entry offset.
pub type Key = (int4, uintb);

/// A value of one function, as its summary names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// The function's parameter in this slot.
    Param(usize),
    /// Any other value, by the creation index of the Varnode holding it. The
    /// index means something only inside one summary.
    Value(uint4),
    /// What the function returns, where it returns a synthesized record.
    Return,
}

/// A value passed unchanged to a direct call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flow {
    /// The value passed.
    pub from: Source,
    /// The callee.
    pub callee: Key,
    /// The argument slot it lands in.
    pub arg: usize,
    /// The call instruction.
    pub at: uintb,
    /// The caller holds the value as a pointer. A call's result it holds as a
    /// word is followed only where the callee says it returns a record.
    pub pointer: bool,
}

/// A pointer kept in a member of another value: loaded from it or stored to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberFlow {
    /// The value whose member holds the pointer.
    pub base: Source,
    /// The member's offset.
    pub offset: intb,
    /// The pointer loaded from or stored to the member.
    pub value: Source,
    /// Stored rather than loaded.
    pub stored: bool,
}

/// One parameter: where it is stored and the synthesized record it points at.
#[derive(Debug, Clone)]
pub struct Param {
    pub addr: Address,
    pub size: int4,
    pub record: Option<Rc<Datatype>>,
}

/// What one decompile of a function said about the pointers it handles.
#[derive(Debug, Clone, Default)]
pub struct Summary {
    /// The function's parameters, in slot order.
    pub params: Vec<Param>,
    /// Every pointer value, and every call's result, passed unchanged to a
    /// direct call.
    pub calls: Vec<Flow>,
    /// The synthesized record of each non-parameter value in [`Summary::calls`].
    pub values: BTreeMap<uint4, Rc<Datatype>>,
    /// Every pointer passed on, stored or returned that was loaded from a
    /// member, and every pointer stored to a member.
    pub members: Vec<MemberFlow>,
    /// Every member whose loaded pointer is indexed: the base of an array, not
    /// a pointer to one record.
    pub indexed: Vec<(Source, intb)>,
    /// What each `RETURN` returns.
    pub returns: Vec<Source>,
    /// What is known of the object the function returns a pointer to, when
    /// every returned value is a null or one a summary names.
    pub returned: Option<Returned>,
    /// Every result of a direct call, and the callee.
    pub results: Vec<(uint4, Key)>,
    /// What the function measured of a record it did not type: a result past
    /// the record the callee stated, and what it returns ([`Source::Return`]).
    pub measured: BTreeMap<Source, Claims>,
}

/// What a function says of the object it returns a pointer to.
#[derive(Debug, Clone, Default)]
pub struct Returned {
    /// The synthesized record the function's return type points at.
    pub record: Option<Rc<Datatype>>,
    /// Every value it returns is the result of a direct call to one of these,
    /// or a null.
    pub forwards: Vec<Key>,
    /// The variable holding the returned values holds no other value.
    pub alone: bool,
}

/// The fields one reader measured, and whether they make a record on that
/// reader's evidence alone.
#[derive(Debug, Clone)]
pub struct Claims {
    pub fields: Vec<TypeField>,
    pub size: int4,
    pub record: bool,
}

/// Whose record a [`Measured`] layout is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    /// The result of this call.
    Result(OpId),
    /// The object the function returns.
    Returned,
}

/// A layout `structsynth` measured and did not type.
#[derive(Debug, Clone)]
pub struct Measured {
    pub of: Subject,
    pub fields: Vec<TypeField>,
    pub size: int4,
    /// The function's own evidence makes it a record.
    pub record: bool,
}

/// The whole-program run's summaries and the merge decided from them.
#[derive(Debug, Default)]
pub struct Ledger {
    /// The whole-binary driver is recording the decompiles it runs.
    pub recording: bool,
    /// Function key -> its latest summary.
    pub summaries: BTreeMap<Key, Summary>,
    /// Function key -> the union each merged parameter takes, by storage.
    pub decided: BTreeMap<Key, Rc<Unions>>,
    /// The driver keeps [`Ledger::uses`], through the rounds after the merge too.
    pub watching: bool,
    /// Function key -> the return types the C of its latest decompile rests on.
    pub uses: BTreeMap<Key, Uses>,
}

impl Ledger {
    /// The type the function `k` returns, as its latest decompile prints it.
    pub fn output(&self, k: Key) -> Option<&Rc<Datatype>> {
        self.uses.get(&k).and_then(|u| u.output.as_ref())
    }

    /// Take the union back from the return of the function `k`, which then
    /// returns what it returned before the merge.
    pub fn withdraw_return(&mut self, k: Key) {
        if let Some(u) = self.decided.get_mut(&k).filter(|u| u.returned.is_some()) {
            let params = u.params.clone();
            *u = Rc::new(Unions { params, returned: None });
        }
    }
}

/// The unions one function takes.
#[derive(Debug, Default)]
pub struct Unions {
    /// Each merged parameter.
    pub params: Vec<ParamUnion>,
    /// The record the function returns.
    pub returned: Option<ReturnUnion>,
}

/// The union one parameter takes.
#[derive(Debug, Clone)]
pub struct ParamUnion {
    pub addr: Address,
    pub size: int4,
    pub union: Rc<Datatype>,
    /// The record the parameter had before the merge.
    pub had: Rc<Datatype>,
    pub spare: Spare,
}

/// The union the object a function returns takes.
#[derive(Debug)]
pub struct ReturnUnion {
    pub union: Rc<Datatype>,
    /// The record the function returned before the merge.
    pub had: Option<Rc<Datatype>>,
    /// The variable holding the returned values holds no other value.
    pub alone: bool,
}

/// The key of a function entry.
pub fn key_of(a: &Address) -> Option<Key> {
    Some((a.get_space()?.get_index(), a.get_offset()))
}

/// Is `ct` a pointer to a record `structsynth` minted?
fn synthesized_record(ct: &Datatype) -> Option<Rc<Datatype>> {
    let pt = ct.get_ptr_to()?;
    ledger::is_minted(&pt).then_some(pt)
}

/// The value `vn` copies, through any chain of `COPY` and `CAST`, and through a
/// call that leaves a register-held value as it was (an `INDIRECT` the call
/// does not create, over storage nothing else can reach).
fn copy_root(fd: &Funcdata, mut vn: VarnodeId) -> VarnodeId {
    for _ in 0..MAX_COPIES {
        let Some(v) = fd.vbank().get(vn) else { break };
        let Some(op) = v.get_def().and_then(|d| fd.obank().get(d)) else { break };
        let kept = op.code() == OpCode::CPUI_INDIRECT
            && !op.is_indirect_creation()
            && !v.is_addr_tied()
            && !v.is_persist();
        if !kept && !matches!(op.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST) {
            break;
        }
        let Some(src) = op.get_in(0) else { break };
        vn = src;
    }
    vn
}

/// The value the `LOAD` or `STORE` `op` computes its address from, and the byte
/// offset of the access.
fn peel_access(fd: &Funcdata, op: &PcodeOp) -> Option<(VarnodeId, intb)> {
    let (base, off) = peel_base(fd, op.get_in(1)?)?;
    Some((base, AddrSpace::address_to_byte_int(off, crate::kuna_structsynth::access_unit(fd, op))))
}

/// The value an address is computed from and its constant offset in addresses,
/// through `COPY`, `CAST`, a non-creating `INDIRECT` and constant pointer
/// arithmetic.
pub(crate) fn peel_base(fd: &Funcdata, mut vn: VarnodeId) -> Option<(VarnodeId, intb)> {
    let mut off: intb = 0;
    for _ in 0..MAX_COPIES {
        let v = fd.vbank().get(vn)?;
        let Some(op) = v.get_def().and_then(|d| fd.obank().get(d)) else { return Some((vn, off)) };
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => vn = op.get_in(0)?,
            OpCode::CPUI_INDIRECT if !op.is_indirect_creation() && !v.is_addr_tied() && !v.is_persist() => {
                vn = op.get_in(0)?
            }
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => {
                let c = fd.vbank().get(op.get_in(1)?)?;
                if !c.is_constant() {
                    return None;
                }
                let bits = 64 - 8 * c.get_size().clamp(1, 8) as u32;
                off = off.wrapping_add(((c.get_offset() << bits) as intb) >> bits);
                vn = op.get_in(0)?;
            }
            OpCode::CPUI_PTRADD => {
                let (i, e) = (fd.vbank().get(op.get_in(1)?)?, fd.vbank().get(op.get_in(2)?)?);
                if !i.is_constant() || !e.is_constant() {
                    return None;
                }
                let bits = 64 - 8 * i.get_size().clamp(1, 8) as u32;
                let index = ((i.get_offset() << bits) as intb) >> bits;
                off = off.wrapping_add(index.wrapping_mul(e.get_offset() as intb));
                vn = op.get_in(0)?;
            }
            _ => return Some((vn, off)),
        }
    }
    None
}

/// Does `vn` hold a pointer, as its high or its own type says?
fn is_pointer(fd: &mut Funcdata, vn: VarnodeId) -> bool {
    fd.high_get_type(vn)
        .or_else(|| fd.vbank().get(vn).map(|v| Rc::clone(v.get_type())))
        .is_some_and(|t| t.get_metatype() == type_metatype::TYPE_PTR)
}

/// Is `vn` the pointer-wide result of a call?
fn is_result(fd: &Funcdata, vn: VarnodeId) -> bool {
    let wide = fd.get_arch().types().map_or(8, |t| t.get_size_of_pointer());
    fd.vbank().get(vn).is_some_and(|v| {
        v.get_size() == wide
            && v.get_def().and_then(|d| fd.obank().get(d)).is_some_and(|op| op.code() == OpCode::CPUI_CALL)
    })
}

/// Is `vn`, or a copy of it, added to a value that is not a constant: an array
/// base indexed, rather than a pointer to one record?
fn indexed_use(fd: &Funcdata, vn: VarnodeId, depth: usize) -> bool {
    if depth > MAX_COPIES {
        return false;
    }
    let Some(v) = fd.vbank().get(vn) else { return false };
    v.descend_iter().collect::<Vec<_>>().into_iter().any(|u| {
        let Some(op) = fd.obank().get(u) else { return false };
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => op.get_out().is_some_and(|o| indexed_use(fd, o, depth + 1)),
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB => {
                let other = if op.code() == OpCode::CPUI_PTRADD || op.get_in(0) == Some(vn) {
                    op.get_in(1)
                } else {
                    op.get_in(0)
                };
                !other.and_then(|o| fd.vbank().get(o)).is_some_and(|o| o.is_constant())
            }
            _ => false,
        }
    })
}

/// The member a loaded value came from: `(base, offset)` of the `LOAD` that
/// defines `root`, when its address peels to a value a summary names.
fn loaded_from(fd: &Funcdata, params: &[Param], root: VarnodeId) -> Option<(Source, intb)> {
    let load = fd.vbank().get(root)?.get_def().and_then(|d| fd.obank().get(d))?;
    if load.code() != OpCode::CPUI_LOAD {
        return None;
    }
    let (base, offset) = peel_access(fd, load)?;
    Some((source_of(fd, params, base)?, offset))
}

/// How a summary names `root`, or `None` for a value that is not one object
/// passed unchanged: a constant, or an address computed from something else (a
/// frame slot, a member of another record, an element).
fn source_of(fd: &Funcdata, params: &[Param], root: VarnodeId) -> Option<Source> {
    let v = fd.vbank().get(root)?;
    if v.is_constant() || v.is_spacebase() {
        return None;
    }
    if v.is_input() {
        let at = params.iter().position(|p| p.size == v.get_size() && &p.addr == v.get_addr())?;
        return Some(Source::Param(at));
    }
    let op = fd.obank().get(v.get_def()?)?;
    matches!(
        op.code(),
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_LOAD | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT
    )
    .then(|| Source::Value(v.get_create_index()))
}

/// The function's parameters as its recovered prototype states them.
fn params_of(fd: &Funcdata) -> Vec<Param> {
    let proto = fd.get_func_proto();
    let mut out = Vec::new();
    for i in 0..proto.num_params() {
        let Some(p) = proto.get_param(i) else { break };
        let addr = p.get_address();
        let record = p.get_type().and_then(|t| synthesized_record(t));
        out.push(Param { addr, size: p.get_size(), record });
    }
    out
}

/// File what this decompile of the function at `entry` says about the pointers
/// it handles, replacing what an earlier decompile of it filed.
pub fn record(arch: &mut Architecture, entry: &Address, fd: &mut Funcdata) {
    let Some(me) = key_of(entry) else { return };
    let params = params_of(fd);
    let mut summary = Summary { params, ..Default::default() };
    for i in 0..fd.num_calls() {
        let (callee, op) = {
            let fc = fd.get_call_specs(i);
            (fc.get_entry_address().clone(), fc.get_op())
        };
        let Some(callee) = key_of(&callee).filter(|_| !callee.is_invalid()) else { continue };
        let Some(o) = fd.obank().get(op) else { continue };
        if o.code() != OpCode::CPUI_CALL {
            continue;
        }
        let at = o.get_addr().get_offset();
        let ins: Vec<Option<VarnodeId>> = (1..o.num_input()).map(|s| o.get_in(s)).collect();
        for (arg, vn) in ins.into_iter().enumerate() {
            let Some(vn) = vn else { continue };
            let pointer = is_pointer(fd, vn);
            let root = copy_root(fd, vn);
            if !pointer && !is_result(fd, root) {
                continue;
            }
            let Some(from) = source_of(fd, &summary.params, root) else { continue };
            note_value(fd, &mut summary, from, root);
            summary.calls.push(Flow { from, callee, arg, at, pointer });
        }
    }
    note_returned(fd, &mut summary);
    note_results(fd, &mut summary);
    let stores: Vec<_> = fd.obank().iter_code(OpCode::CPUI_STORE).collect();
    for id in stores {
        let Some(op) = fd.obank().get(id).filter(|o| !o.is_dead()) else { continue };
        let Some(val) = op.get_in(2) else { continue };
        let root = copy_root(fd, val);
        if !is_pointer(fd, val) && !is_pointer(fd, root) {
            continue;
        }
        let Some(value) = source_of(fd, &summary.params, root) else { continue };
        let Some((b, offset)) = fd.obank().get(id).and_then(|op| peel_access(fd, op)) else { continue };
        let Some(base) = source_of(fd, &summary.params, b) else { continue };
        note_value(fd, &mut summary, value, root);
        note_value(fd, &mut summary, base, b);
        summary.members.push(MemberFlow { base, offset, value, stored: true });
    }
    let loads: Vec<_> = fd.obank().iter_code(OpCode::CPUI_LOAD).collect();
    for id in loads {
        let Some(op) = fd.obank().get(id).filter(|o| !o.is_dead()) else { continue };
        let Some(out) = op.get_out() else { continue };
        if !indexed_use(fd, out, 0) {
            continue;
        }
        let Some((b, offset)) = peel_access(fd, op) else { continue };
        if let Some(base) = source_of(fd, &summary.params, b) {
            summary.indexed.push((base, offset));
        }
    }
    arch.kuna_structflow.summaries.insert(me, summary);
}

/// File what the function returns: each returned value, and behind a phi each
/// value it joins. [`Summary::returned`] is filed only where every one of them
/// is a null or named, so a function that returns a code, an interior address
/// or a static object beside the record says nothing to its callers.
fn note_returned(fd: &mut Funcdata, summary: &mut Summary) {
    let mut work = crate::kuna_structsynth::returned_values(fd);
    let mut seen: BTreeSet<VarnodeId> = BTreeSet::new();
    let (mut named, mut called) = (true, true);
    let mut forwards = Vec::new();
    while let Some(r) = work.pop() {
        let root = copy_root(fd, r);
        if !seen.insert(root) {
            continue;
        }
        let Some(v) = fd.vbank().get(root) else { continue };
        if v.is_constant() && v.get_offset() == 0 {
            continue;
        }
        let Some(src) = source_of(fd, &summary.params, root).filter(|_| seen.len() <= MAX_COPIES) else {
            named = false;
            continue;
        };
        let def = v.get_def();
        match def.and_then(|d| fd.obank().get(d)) {
            Some(op) if op.code() == OpCode::CPUI_MULTIEQUAL => {
                work.extend((0..op.num_input()).filter_map(|i| op.get_in(i)))
            }
            Some(op) if op.code() == OpCode::CPUI_CALL => match def.and_then(|d| direct_callee(fd, d)) {
                Some(k) => forwards.push(k),
                None => called = false,
            },
            _ => called = false,
        }
        note_value(fd, summary, src, root);
        summary.returns.push(src);
    }
    if !named || summary.returns.is_empty() {
        return;
    }
    let record = fd.get_func_proto().get_output_type().and_then(|t| synthesized_record(t));
    if !called {
        forwards.clear();
    }
    let alone = crate::kuna_structsynth::returned::returned_alone(fd);
    summary.returned = Some(Returned { record, forwards, alone });
}

/// The function the call `op` names.
fn direct_callee(fd: &Funcdata, op: OpId) -> Option<Key> {
    let callee = fd.get_call_specs(fd.get_call_specs_index(op)?).get_entry_address();
    key_of(callee).filter(|_| !callee.is_invalid())
}

/// File every result of a direct call with the callee, the record the caller
/// keeps it as, and what `structsynth` measured and did not type.
fn note_results(fd: &mut Funcdata, summary: &mut Summary) {
    let mut ids: BTreeMap<OpId, uint4> = BTreeMap::new();
    for i in 0..fd.num_calls() {
        let op = fd.get_call_specs(i).get_op();
        let Some(out) = fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_CALL).and_then(|o| o.get_out()) else {
            continue;
        };
        let Some(callee) = direct_callee(fd, op) else { continue };
        let Some(Source::Value(id)) = source_of(fd, &summary.params, out) else { continue };
        note_value(fd, summary, Source::Value(id), out);
        summary.results.push((id, callee));
        ids.insert(op, id);
    }
    for m in fd.kuna_structflow_measured() {
        let src = match m.of {
            Subject::Returned => Source::Return,
            Subject::Result(op) => match ids.get(&op) {
                Some(&id) => Source::Value(id),
                None => continue,
            },
        };
        summary.measured.insert(src, Claims { fields: m.fields.clone(), size: m.size, record: m.record });
    }
}

/// File what the summary needs about a value it names: the synthesized record
/// a non-parameter value has, and the member it was loaded from, transitively.
fn note_value(fd: &mut Funcdata, summary: &mut Summary, src: Source, root: VarnodeId) {
    let mut at = (src, root);
    for _ in 0..MAX_COPIES {
        let (src, root) = at;
        let Source::Value(id) = src else { return };
        // A call result the caller keeps as another type is converted first.
        let held = crate::kuna_callrettype::converted_result(fd, root);
        if let Some(rec) = fd.high_get_type(held).and_then(|t| synthesized_record(&t)) {
            summary.values.entry(id).or_insert(rec);
        }
        if summary.members.iter().any(|m| !m.stored && m.value == src) {
            return;
        }
        let Some((base, offset)) = loaded_from(fd, &summary.params, root) else { return };
        summary.members.push(MemberFlow { base, offset, value: src, stored: false });
        let Some(load) = fd.vbank().get(root).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else { return };
        let Some((b, _)) = load.get_in(1).and_then(|a| peel_base(fd, a)) else { return };
        at = (base, b);
    }
}

/// A node of the merge: one value of one function.
type Node = (Key, Source);

/// How much a claim states about the bytes it covers, for two claims over the
/// same bytes; `None` for a type only an identical claim agrees with (a float,
/// an enumeration, a record).
fn strength(k: &FieldKey) -> Option<u8> {
    if k.pointer {
        return Some(3);
    }
    if k.opaque {
        return Some(2);
    }
    match k.ty.split(':').next().unwrap_or("") {
        "TYPE_PTR" => Some(3), // a vftable pointer, which is no evidence of one record
        "TYPE_INT" | "TYPE_UINT" | "TYPE_BOOL" => Some(1),
        "TYPE_UNKNOWN" => Some(0),
        _ => None,
    }
}

/// Which of two claims at one offset the union keeps: `Some(true)` for `a`,
/// `Some(false)` for `b`, `None` where they disagree.
///
/// Two readers of one object may each type a member only as far as their own
/// use shows: one dereferences it as `char *`, another only adds to it as a
/// `long`. Claims of one width agree when one states more than the other -- a
/// typed pointer over an opaque one over an integer over undefined bytes -- since
/// C converts between them without changing a bit; between two integers or two
/// opaque pointers of one width the smaller spelling is kept, so the answer does
/// not depend on the order. Two different typed pointers, a float, or another
/// width at the same offset are different members.
fn stronger(a: &FieldKey, b: &FieldKey) -> Option<bool> {
    if a == b {
        return Some(true);
    }
    if a.offset != b.offset || a.width != b.width {
        return None;
    }
    let (sa, sb) = (strength(a)?, strength(b)?);
    match sa.cmp(&sb) {
        std::cmp::Ordering::Greater => Some(true),
        std::cmp::Ordering::Less => Some(false),
        std::cmp::Ordering::Equal if sa == 1 || sa == 2 => Some(a.ty <= b.ty),
        std::cmp::Ordering::Equal => None,
    }
}

/// Do two claims at different offsets cover a common byte?
fn overlaps(a: &FieldKey, b: &FieldKey) -> bool {
    a.offset < b.offset.saturating_add(b.width) && b.offset < a.offset.saturating_add(a.width)
}

/// Does `union` hold every claim of `own`, the same or stated more strongly?
fn covers(union: &Layout, own: &Layout) -> bool {
    union.size >= own.size
        && own.fields.iter().all(|w| union.fields.iter().any(|u| u.offset == w.offset && stronger(u, w) == Some(true)))
}

/// Does the reader of `own` take a union laid out as `union`: does the union
/// cover its claims within the growth cap? A claim `renames` holds is read as
/// the union spells that offset.
fn takes(union: &Layout, size: int4, own: &Datatype, renames: &BTreeMap<int4, FieldKey>, spare: Spare) -> bool {
    let Some(mut own) = ledger::layout_of(own) else { return false };
    for k in own.fields.iter_mut() {
        if renames.get(&k.offset) == Some(k) {
            if let Some(now) = union.fields.iter().find(|u| u.offset == k.offset) {
                *k = now.clone();
            }
        }
    }
    covers(union, &own) && capped(union, size, &own, spare)
}

/// One class of the merge: the records its members carry, and their union.
#[derive(Clone, Default)]
struct Class {
    /// The records a parameter of the class carries, by name: the readers a
    /// union retypes.
    params: BTreeMap<String, Rc<Datatype>>,
    /// Every record in the class, a parameter's or another value's.
    records: BTreeMap<String, Rc<Datatype>>,
    /// The union's claims, by offset, as the ledger spells them and as typed.
    claims: BTreeMap<int4, (FieldKey, Rc<Datatype>)>,
    /// Offsets of claims that point at their own record.
    selfs: BTreeSet<int4>,
    /// The largest member's size.
    size: int4,
    /// The values a pointer member at each offset holds: the nodes of its
    /// pointees.
    members: BTreeMap<int4, Vec<Node>>,
    /// Offsets whose loaded pointer is indexed; such a member is never typed.
    indexed: BTreeSet<int4>,
    /// What each function that returns the object untyped measured of it.
    measured: BTreeMap<Node, Claims>,
    /// For each parameter record, the claims and the size its readers' arguments
    /// alone agree on: what the growth cap counts.
    argued: BTreeMap<String, (usize, int4)>,
}

impl Class {
    /// The class of one value carrying `rec`, or `None` for a record the ledger
    /// did not mint.
    fn of(rec: Option<&Rc<Datatype>>, param: bool) -> Option<Class> {
        let mut c = Class::default();
        let Some(rec) = rec else { return Some(c) };
        let layout = ledger::layout_of(rec)?;
        let (typed, selfs, size) = crate::kuna_structmerge::claims_of(rec)?;
        for k in layout.fields {
            let ty = typed.get(&k.offset)?;
            c.claims.insert(k.offset, (k, Rc::clone(ty)));
        }
        c.selfs = selfs.into_iter().collect();
        c.size = size;
        c.records.insert(rec.get_name().to_string(), Rc::clone(rec));
        if param {
            c.params.insert(rec.get_name().to_string(), Rc::clone(rec));
        }
        Some(c)
    }

    /// The class of what `n` measured and did not type. What a function returns
    /// takes the union; a result takes it from its callee.
    fn measured(n: Node, c: &Claims) -> Class {
        let mut out = Class { size: c.size, ..Default::default() };
        for f in &c.fields {
            if f.field_type.get_metatype() == type_metatype::TYPE_ARRAY {
                continue;
            }
            if let Some(k) = ledger::claim_key(f.offset, &f.field_type) {
                out.claims.insert(f.offset, (k, Rc::clone(&f.field_type)));
            }
        }
        if n.1 == Source::Return {
            out.measured.insert(n, c.clone());
        }
        out
    }

    /// Is some value of the class a record on its reader's own evidence?
    fn is_record(&self) -> bool {
        !self.params.is_empty() || self.measured.values().any(|m| m.record)
    }

    /// The two classes as one, or `None` where their records disagree.
    fn join(&self, other: &Class) -> Option<Class> {
        let mut out = self.clone();
        for (off, (k, ty)) in &other.claims {
            match out.claims.get(off) {
                Some((mine, _)) => {
                    if !stronger(mine, k)? {
                        out.claims.insert(*off, (k.clone(), Rc::clone(ty)));
                    }
                }
                None => {
                    if out.claims.values().any(|(m, _)| overlaps(m, k)) {
                        return None;
                    }
                    out.claims.insert(*off, (k.clone(), Rc::clone(ty)));
                }
            }
        }
        out.selfs.extend(other.selfs.iter().copied());
        out.indexed.extend(other.indexed.iter().copied());
        for (off, kids) in &other.members {
            out.members.entry(*off).or_default().extend(kids.iter().copied());
        }
        out.size = self.size.max(other.size);
        out.measured.extend(other.measured.iter().map(|(n, c)| (*n, c.clone())));
        for (name, &(claims, size)) in &other.argued {
            let had = out.argued.entry(name.clone()).or_insert((claims, size));
            *had = (had.0.max(claims), had.1.max(size));
        }
        for (name, rec) in &other.records {
            out.records.entry(name.clone()).or_insert_with(|| Rc::clone(rec));
        }
        for (name, rec) in &other.params {
            out.params.entry(name.clone()).or_insert_with(|| Rc::clone(rec));
        }
        Some(out)
    }

    /// What the returned values brought past the arguments of the readers of
    /// the parameter record `name`.
    fn spare(&self, name: &str) -> Spare {
        self.argued.get(name).map_or(Spare::default(), |&(claims, size)| Spare {
            claims: self.claims.len().saturating_sub(claims),
            size: self.size.saturating_sub(size),
        })
    }

    /// The union's claims as the ledger spells them.
    fn layout(&self) -> Layout {
        Layout { size: self.size, fields: self.claims.values().map(|(k, _)| k.clone()).collect() }
    }
}

/// A union-find over the merge's nodes.
#[derive(Default)]
struct Classes {
    parent: BTreeMap<Node, Node>,
    class: BTreeMap<Node, Class>,
}

impl Classes {
    fn find(&mut self, n: Node) -> Node {
        let mut root = n;
        while let Some(&p) = self.parent.get(&root) {
            if p == root {
                break;
            }
            root = p;
        }
        let mut at = n;
        while at != root {
            at = self.parent.insert(at, root).unwrap_or(root);
        }
        root
    }

    /// Add `n` carrying `rec`, unless it is there already; `false` for a record
    /// the ledger did not mint.
    fn add(&mut self, n: Node, rec: Option<&Rc<Datatype>>) -> bool {
        if self.parent.contains_key(&n) {
            return true;
        }
        let Some(c) = Class::of(rec, matches!(n.1, Source::Param(_) | Source::Return)) else { return false };
        self.parent.insert(n, n);
        self.class.insert(n, c);
        true
    }

    /// [`Classes::add`] with what the value's reader measured past its record,
    /// where the two agree.
    fn add_measured(&mut self, n: Node, rec: Option<&Rc<Datatype>>, claims: Option<&Claims>) -> bool {
        let fresh = !self.parent.contains_key(&n);
        if !self.add(n, rec) {
            return false;
        }
        if let Some(c) = claims.filter(|_| fresh) {
            let mut own = Class::measured(n, c);
            if rec.is_some() {
                own.measured.clear();
            }
            if let Some(both) = self.class[&n].join(&own) {
                self.class.insert(n, both);
            }
        }
        true
    }

    /// Join the classes of `a` and `b` unless their records disagree.
    fn union(&mut self, a: Node, b: Node) -> bool {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return true;
        }
        let (Some(ca), Some(cb)) = (self.class.get(&ra), self.class.get(&rb)) else { return false };
        let Some(joined) = ca.join(cb) else { return false };
        let (keep, gone) = if ra < rb { (ra, rb) } else { (rb, ra) };
        self.parent.insert(gone, keep);
        self.class.remove(&gone);
        self.class.insert(keep, joined);
        true
    }

    /// Note what the arguments alone brought to each parameter record's class,
    /// before any returned object joins ([`Class::spare`]).
    fn count_arguments(&mut self) {
        for c in self.class.values_mut() {
            let argued = (c.claims.len(), c.size);
            c.argued = c.params.keys().map(|n| (n.clone(), argued)).collect();
        }
    }

    /// Do the classes of `a` and of every one of `others` agree with each other?
    fn agree(&mut self, a: Node, others: &[Node]) -> bool {
        let root = self.find(a);
        let Some(mut all) = self.class.get(&root).cloned() else { return false };
        let roots: BTreeSet<Node> = others.iter().map(|&n| self.find(n)).filter(|&r| r != root).collect();
        roots.into_iter().all(|r| match self.class.get(&r).and_then(|c| all.join(c)) {
            Some(both) => {
                all = both;
                true
            }
            None => false,
        })
    }

    /// Mark the member at `off` of `n`'s class as holding an array.
    fn mark_indexed(&mut self, n: Node, off: int4) {
        let r = self.find(n);
        if let Some(c) = self.class.get_mut(&r) {
            c.indexed.insert(off);
        }
    }

    /// Note that the member at `off` of `parent`'s class holds `child`.
    fn link(&mut self, parent: Node, off: int4, child: Node) {
        let r = self.find(parent);
        if let Some(c) = self.class.get_mut(&r) {
            c.members.entry(off).or_default().push(child);
        }
    }

    /// The class the member at `off` of the class rooted at `root` points
    /// into: the one class a parameter belongs to among its pointees, when the
    /// records of every other pointee agree with it. `Err` where two pointees
    /// disagree, `Ok(None)` where no pointee is a parameter's.
    fn pointee(&mut self, root: Node, off: int4) -> Result<Option<Node>, ()> {
        let kids = self.class.get(&root).and_then(|c| c.members.get(&off)).cloned().unwrap_or_default();
        let roots: BTreeSet<Node> = kids.into_iter().map(|k| self.find(k)).collect();
        let mut held: Option<Node> = None;
        for &r in &roots {
            if self.class.get(&r).is_some_and(|c| c.is_record()) {
                if held.is_some_and(|h| h != r) {
                    return Err(());
                }
                held = Some(r);
            }
        }
        let Some(p) = held else { return Ok(None) };
        let pc = &self.class[&p];
        for r in &roots {
            if let Some(c) = self.class.get(r).filter(|c| !c.records.is_empty() && *r != p) {
                if pc.join(c).is_none() {
                    return Err(());
                }
            }
        }
        Ok(Some(p))
    }
}

/// The record a summary says `src` carries.
fn record_of(summary: &Summary, src: Source) -> Option<&Rc<Datatype>> {
    match src {
        Source::Param(j) => summary.params.get(j).and_then(|p| p.record.as_ref()),
        Source::Value(id) => summary.values.get(&id),
        Source::Return => summary.returned.as_ref().and_then(|r| r.record.as_ref()),
    }
}

/// A class's union and what takes it: the records, by name, and the functions
/// that return the object untyped.
struct Taken {
    union: Rc<Datatype>,
    records: BTreeSet<String>,
    returns: BTreeSet<Node>,
}

/// Mints each class's union, pointees first, and decides which parameter records
/// take it.
struct Minter<'a> {
    classes: &'a mut Classes,
    types: &'a dyn TypeFactory,
    ptr_size: int4,
    /// Bytes per address of the data space.
    unit: u32,
    trace: bool,
    /// Class root -> the record every parameter of the class holds, if any.
    done: BTreeMap<Node, Option<Rc<Datatype>>>,
    /// Classes being resolved: a member pointing back at one is not typed.
    open: BTreeSet<Node>,
    /// Class root -> its union, and what takes it.
    taken: BTreeMap<Node, Taken>,
    /// How many members were typed as pointers to a record.
    typed: usize,
}

impl Minter<'_> {
    /// The record every parameter of the class rooted at `root` holds once the
    /// merge is applied: its union when all of them take it, the record of a
    /// class with one parameter record that keeps it, else `None`. A class no
    /// parameter belongs to has none: a value's record is read off its
    /// variable, which may hold other values too.
    fn resolve(&mut self, root: Node) -> Option<Rc<Datatype>> {
        if let Some(t) = self.done.get(&root) {
            return t.clone();
        }
        let class = self.classes.class.get(&root)?.clone();
        if !self.open.insert(root) {
            return None;
        }
        let mut claims = class.claims.clone();
        let mut selfs = class.selfs.clone();
        let mut typed: Vec<(int4, bool)> = Vec::new();
        let mut renames: BTreeMap<int4, FieldKey> = BTreeMap::new();
        // A record whose every claim is a link back into its own class is the
        // link block of a larger object, an intrusive list node: its links
        // point at the block, not at a record of that block's size.
        let mut pointees: BTreeMap<int4, Node> = BTreeMap::new();
        for &off in class.members.keys() {
            let why = match self.classes.pointee(root, off) {
                _ if class.indexed.contains(&off) || off < 0 => "indexed",
                Err(()) => "mixed",
                Ok(None) => "pointee has no record",
                Ok(Some(p)) => {
                    pointees.insert(off, p);
                    continue;
                }
            };
            if self.trace {
                eprintln!("structflow-member: {:#x} {:?} +{off:#x}: {why}", root.0 .1, root.1);
            }
        }
        let links_only = !class.claims.is_empty() && class.claims.keys().all(|o| pointees.get(o) == Some(&root));
        for (&off, &pointee) in &pointees {
            if pointee == root && links_only {
                if self.trace {
                    eprintln!("structflow-member: {:#x} {:?} +{off:#x}: links only", root.0 .1, root.1);
                }
                continue;
            }
            // Bytes past every record of the class may be a member of the next
            // element of an array of it (`p[1].m`), not one of this record.
            if !claims.contains_key(&off) && off.saturating_add(self.ptr_size) > class.size {
                if self.trace {
                    eprintln!(
                        "structflow-member: {:#x} {:?} +{off:#x}: past the records ({:#x} bytes)",
                        root.0 .1, root.1, class.size
                    );
                }
                continue;
            }
            let ct = if pointee == root {
                claims.get(&off).map(|(_, t)| Rc::clone(t)).or_else(|| self.opaque_pointer())
            } else {
                self.resolve(pointee).and_then(|rec| self.types.get_type_pointer(self.ptr_size, rec, self.unit).ok())
            };
            let Some(ct) = ct.filter(|t| t.get_size() == self.ptr_size) else {
                if self.trace {
                    eprintln!("structflow-member: {:#x} {:?} +{off:#x}: pointee has no record", root.0 .1, root.1);
                }
                continue;
            };
            let Some(key) = ledger::claim_key(off, &ct) else { continue };
            let free = match claims.get(&off) {
                Some((k, _)) => k.width == self.ptr_size && matches!(strength(k), Some(0..=2)),
                None => !claims.values().any(|(k, _)| overlaps(k, &key)),
            };
            // A reader that typed the member as a pointer to a record of the
            // pointee's class read the same object before the merge renamed it.
            let renamed = claims.get(&off).is_some_and(|(k, t)| {
                (*k != key || pointee == root)
                    && k.pointer
                    && t.get_ptr_to().is_some_and(|r| {
                        self.classes.class.get(&pointee).is_some_and(|c| c.records.contains_key(r.get_name()))
                    })
            });
            if self.trace {
                eprintln!(
                    "structflow-member: {:#x} {:?} +{off:#x}: {} -> {} {}",
                    root.0 .1,
                    root.1,
                    claims.get(&off).map_or("-".to_string(), |(k, _)| k.ty.clone()),
                    key.ty,
                    if pointee == root && selfs.contains(&off) {
                        "same"
                    } else if free {
                        "free"
                    } else if renamed {
                        "renamed"
                    } else if pointee != root && claims.get(&off).is_some_and(|(k, _)| *k == key) {
                        "same"
                    } else {
                        "held"
                    }
                );
            }
            let held = claims.contains_key(&off);
            if pointee == root {
                if !selfs.contains(&off) && (free || renamed) {
                    if renamed {
                        renames.insert(off, claims[&off].0.clone());
                    }
                    claims.entry(off).or_insert_with(|| (key, Rc::clone(&ct)));
                    selfs.insert(off);
                    typed.push((off, held));
                }
            } else if free || renamed {
                if let Some((was, _)) = claims.insert(off, (key, ct)) {
                    if renamed {
                        renames.insert(off, was);
                    }
                }
                typed.push((off, held));
            }
        }
        self.open.remove(&root);
        let target = self.mint(root, &class, claims, selfs, &typed, &renames);
        self.done.insert(root, target.clone());
        target
    }

    /// The parameter records of `class` that would take a union laid out as
    /// `claims`, with its plan, or `None` where the claims do not lay out. A
    /// record's claim `renames` holds stands for the claim the union makes at
    /// that offset.
    fn takers_of(
        &self,
        class: &Class,
        claims: &BTreeMap<int4, (FieldKey, Rc<Datatype>)>,
        selfs: &[int4],
        renames: &BTreeMap<int4, FieldKey>,
    ) -> Option<(BTreeSet<String>, Vec<crate::dtype::TypeField>, int4)> {
        let plain: BTreeMap<int4, Rc<Datatype>> = claims.iter().map(|(o, (_, t))| (*o, Rc::clone(t))).collect();
        let (fields, size) = crate::kuna_structmerge::plan(self.types, &plain, class.size)?;
        let ul = ledger::layout_of_fields(&fields, size, selfs);
        let takers = class
            .params
            .iter()
            .filter(|(name, rec)| takes(&ul, size, rec, renames, class.spare(name)))
            .map(|(name, _)| name.clone())
            .collect();
        Some((takers, fields, size))
    }

    /// Does some reader of the class's one record claim more than it holds?
    fn past_its_record(&self, class: &Class) -> bool {
        class.records.values().next().and_then(|r| ledger::layout_of(r)).is_some_and(|l| l.fields.len() < class.claims.len())
    }

    /// `void *` at pointer width, the stand-in type of a self member the ledger
    /// retypes.
    fn opaque_pointer(&self) -> Option<Rc<Datatype>> {
        let byte = self.types.get_base(1, type_metatype::TYPE_UNKNOWN).ok()?;
        self.types.get_type_pointer(self.ptr_size, byte, self.unit).ok()
    }

    /// Mint the union of a class with the members `typed` typed, and decide
    /// which of its parameter records take it.
    ///
    /// A typed member at bytes no reader claimed is one more claim, and the
    /// growth cap counts it: such members are kept only while every reader
    /// that takes the union without them still takes it with them.
    fn mint(
        &mut self,
        root: Node,
        class: &Class,
        claims: BTreeMap<int4, (FieldKey, Rc<Datatype>)>,
        mut selfs: BTreeSet<int4>,
        typed: &[(int4, bool)],
        renames: &BTreeMap<int4, FieldKey>,
    ) -> Option<Rc<Datatype>> {
        let only = || (class.params.len() == 1).then(|| class.params.values().next().cloned()).flatten();
        if !class.is_record() {
            return None;
        }
        let single = class.records.len() < 2 && class.measured.is_empty() && !self.past_its_record(class);
        if single && typed.is_empty() {
            return only();
        }
        let names = || class.records.keys().cloned().collect::<Vec<_>>().join(" ");
        let mut typed: Vec<(int4, bool)> = typed.to_vec();
        let mut planned = self.takers_of(class, &claims, &selfs.iter().copied().collect::<Vec<_>>(), renames);
        if typed.iter().any(|&(_, held)| !held) {
            let mut fewer = claims.clone();
            let mut fewer_selfs = selfs.clone();
            for &(off, held) in &typed {
                if !held {
                    fewer.remove(&off);
                    fewer_selfs.remove(&off);
                }
            }
            let without = self.takers_of(class, &fewer, &fewer_selfs.iter().copied().collect::<Vec<_>>(), renames);
            let keeps = match (&planned, &without) {
                (Some((with, ..)), Some((wo, ..))) => wo.is_subset(with),
                (None, _) => false,
                (Some(_), None) => true,
            };
            if !keeps {
                selfs = fewer_selfs;
                typed.retain(|&(_, held)| held);
                planned = without;
            }
        }
        if single && typed.is_empty() {
            return only();
        }
        let selfs: Vec<int4> = selfs.into_iter().collect();
        let Some((_, fields, size)) = planned else {
            if self.trace {
                eprintln!("structflow: {}: the union's claims do not lay out", names());
            }
            return only();
        };
        let minted = ledger::lookup_or_mint(
            self.types,
            fields,
            size,
            &[],
            &selfs,
            crate::kuna_structmerge::StructMergeMode::Off,
        );
        let Some((u, ul)) = minted.and_then(|u| ledger::layout_of(&u).map(|l| (u, l))) else {
            if self.trace {
                eprintln!("structflow: {}: the union would not mint", names());
            }
            return only();
        };
        let takers: BTreeSet<String> = class
            .params
            .iter()
            .filter(|(name, rec)| name.as_str() != u.get_name() && takes(&ul, u.get_size(), rec, renames, class.spare(name)))
            .map(|(name, _)| name.clone())
            .collect();
        if self.trace {
            let members: Vec<String> = typed
                .iter()
                .filter_map(|(o, _)| ul.fields.iter().find(|k| k.offset == *o))
                .map(|k| format!("{:#x}", k.offset))
                .collect();
            eprintln!(
                "structflow: {} -> {} ({} claims, {} bytes; the union of {}; pointer members at [{}]): {} of {} parameter records take it",
                names(),
                u.get_name(),
                ul.fields.len(),
                u.get_size(),
                class.layout().fields.len(),
                members.join(" "),
                takers.len(),
                class.params.len()
            );
        }
        self.typed += typed.len();
        let returns: BTreeSet<Node> = class
            .measured
            .iter()
            .filter(|(_, c)| {
                let own = ledger::layout_of_fields(&c.fields, c.size, &[]);
                covers(&ul, &own) && capped(&ul, u.get_size(), &own, Spare::default())
            })
            .map(|(n, _)| *n)
            .collect();
        let all = class.params.keys().all(|n| n.as_str() == u.get_name() || takers.contains(n));
        let kept = only().filter(|r| !takers.contains(r.get_name()));
        if !takers.is_empty() || !returns.is_empty() {
            self.taken.insert(root, Taken { union: Rc::clone(&u), records: takers, returns });
        }
        if all {
            Some(u)
        } else {
            kept
        }
    }
}

/// Decide the merge from every summary filed so far: mint each class's union
/// and record, per function, the parameters and the returned object that take it.
/// Returns what the convergence sweep has to decompile again.
pub fn decide(arch: &mut Architecture) -> Stale {
    let types = arch.types_rc();
    let trace = trace_on();
    let mut classes = Classes::default();
    let (mut joined, mut refused) = (0usize, 0usize);
    let summaries = &arch.kuna_structflow.summaries;
    let speaks = speaking(summaries);
    for (&caller, summary) in summaries {
        for flow in &summary.calls {
            let of_record = |src| {
                summary.results.iter().any(|(id, callee)| Source::Value(*id) == src && speaks.contains(callee))
            };
            if !flow.pointer && !of_record(flow.from) {
                continue;
            }
            let Some(callee) = summaries.get(&flow.callee) else { continue };
            let Some(rec) = callee.params.get(flow.arg).and_then(|p| p.record.as_ref()) else { continue };
            let theirs = (flow.callee, Source::Param(flow.arg));
            let mine = (caller, flow.from);
            let my_rec = record_of(summary, flow.from);
            if !classes.add(theirs, Some(rec)) || !classes.add_measured(mine, my_rec, summary.measured.get(&flow.from)) {
                continue;
            }
            let ok = classes.union(mine, theirs);
            if trace {
                eprintln!(
                    "structflow: {:#x} {:?} -> {:#x} arg {} ({} -> {}){}",
                    caller.1,
                    flow.from,
                    flow.callee.1,
                    flow.arg,
                    my_rec.map_or("-", |r| r.get_name()),
                    rec.get_name(),
                    if ok { "" } else { ": disagree" }
                );
            }
            if ok {
                joined += 1;
            } else {
                refused += 1;
            }
        }
    }
    classes.count_arguments();
    // What a function returns is what its callers get, where the function itself
    // says what that is: an allocator's callers share nothing.
    let mut results: BTreeMap<Node, Vec<Node>> = BTreeMap::new();
    for (&f, summary) in summaries {
        let own = speaks.contains(&f).then_some(&summary.returns).into_iter().flatten();
        let own = own.map(|&src| ((f, Source::Return), (f, src)));
        let called = summary.results.iter().filter(|(_, callee)| speaks.contains(callee));
        let called = called.map(|&(id, callee)| ((callee, Source::Return), (f, Source::Value(id))));
        for (ret, value) in own.chain(called) {
            let from = &summaries[&ret.0];
            if classes.add_measured(ret, record_of(from, ret.1), from.measured.get(&ret.1))
                && classes.add_measured(value, record_of(summary, value.1), summary.measured.get(&value.1))
            {
                results.entry(ret).or_default().push(value);
            }
        }
    }
    for (ret, values) in results {
        // Callers that read different records of one function's result say it
        // hands out memory, not an object: none of them learns from another.
        let agreed = classes.agree(ret, &values);
        for value in values {
            let ok = agreed && classes.union(ret, value);
            if trace {
                eprintln!(
                    "structflow: {:#x} returns {} to {:#x} {:?} ({}){}",
                    ret.0 .1,
                    record_of(&summaries[&ret.0], ret.1).map_or("-", |r| r.get_name()),
                    value.0 .1,
                    value.1,
                    record_of(&summaries[&value.0], value.1).map_or("-", |r| r.get_name()),
                    if ok { "" } else { ": disagree" }
                );
            }
            if ok {
                joined += 1;
            } else {
                refused += 1;
            }
        }
    }
    // A pointer loaded from or stored to a member of a value is the member's
    // pointee: one object, whoever reads it.
    let mut linked = 0usize;
    for (&f, summary) in summaries {
        for m in &summary.members {
            let Ok(off) = int4::try_from(m.offset) else { continue };
            let (base, value) = ((f, m.base), (f, m.value));
            if off < 0
                || !classes.add(base, record_of(summary, m.base))
                || !classes.add(value, record_of(summary, m.value))
            {
                continue;
            }
            classes.link(base, off, value);
            linked += 1;
        }
    }
    // A member some reader indexes holds an array, whatever else it is passed as.
    for (&f, summary) in summaries {
        for &(base, offset) in &summary.indexed {
            let Ok(off) = int4::try_from(offset) else { continue };
            if classes.add((f, base), record_of(summary, base)) {
                classes.mark_indexed((f, base), off);
            }
        }
    }
    let roots: Vec<Node> = classes.class.keys().copied().collect();
    let mut minter = Minter {
        classes: &mut classes,
        types: types.as_ref(),
        ptr_size: types.get_size_of_pointer(),
        unit: arch.manage().get_default_data_space().map_or(1, |s| s.get_word_size()),
        trace,
        done: BTreeMap::new(),
        open: BTreeSet::new(),
        taken: BTreeMap::new(),
        typed: 0,
    };
    for root in roots {
        minter.resolve(root);
    }
    let (taken, typed) = (std::mem::take(&mut minter.taken), minter.typed);
    let mut decided: BTreeMap<Key, Unions> = BTreeMap::new();
    let mut replaced: BTreeSet<String> = BTreeSet::new();
    let nodes: Vec<Node> = classes.parent.keys().copied().collect();
    for node in nodes {
        let root = classes.find(node);
        let Some(t) = taken.get(&root) else { continue };
        let (key, src) = node;
        let Some(summary) = summaries.get(&key) else { continue };
        let rec = record_of(summary, src).filter(|r| r.get_name() != t.union.get_name());
        match src {
            Source::Value(id) => {
                // A result takes the union its callee returns.
                let Some(&(_, callee)) = summary.results.iter().find(|(v, _)| *v == id) else { continue };
                let ret = (callee, Source::Return);
                if !speaks.contains(&callee) || classes.find(ret) != root {
                    continue;
                }
                let fits = |r: &Rc<Datatype>| {
                    let ul = ledger::layout_of(&t.union);
                    ul.is_some_and(|ul| takes(&ul, t.union.get_size(), r, &BTreeMap::new(), Spare::default()))
                };
                if let Some(r) = rec.filter(|r| fits(r)) {
                    replaced.insert(r.get_name().to_string());
                }
            }
            Source::Param(j) => {
                let Some(rec) = rec.filter(|r| t.records.contains(r.get_name())) else { continue };
                replaced.insert(rec.get_name().to_string());
                let p = &summary.params[j];
                decided.entry(key).or_default().params.push(ParamUnion {
                    addr: p.addr.clone(),
                    size: p.size,
                    union: Rc::clone(&t.union),
                    had: Rc::clone(rec),
                    spare: classes.class[&root].spare(rec.get_name()),
                });
            }
            Source::Return => {
                let had = rec.filter(|r| t.records.contains(r.get_name()));
                if had.is_none() && !t.returns.contains(&node) {
                    continue;
                }
                if let Some(r) = had {
                    replaced.insert(r.get_name().to_string());
                }
                let alone = summary.returned.as_ref().is_some_and(|r| r.alone);
                decided.entry(key).or_default().returned =
                    Some(ReturnUnion { union: Rc::clone(&t.union), had: had.cloned(), alone });
            }
        }
    }
    if trace {
        eprintln!(
            "structflow: {joined} edges joined, {refused} refused, {linked} member edges, {typed} members typed, {} records replaced, {} functions retyped, {} returns typed",
            replaced.len(),
            decided.len(),
            decided.values().filter(|u| u.returned.is_some()).count()
        );
    }
    let returning = decided.iter().filter(|(_, u)| u.returned.is_some()).map(|(k, _)| *k).collect();
    arch.kuna_structflow.decided = decided.into_iter().map(|(k, v)| (k, Rc::new(v))).collect();
    Stale { records: replaced.into_iter().collect(), returning }
}

/// What the convergence sweep decompiles again for the merge.
#[derive(Debug, Default)]
pub struct Stale {
    /// The records whose readers take a union instead.
    pub records: Vec<String>,
    /// The functions whose return takes a union.
    pub returning: BTreeSet<Key>,
}

/// The functions whose returned object their callers' results join: one that
/// returns a record or measured one, or that only hands on what such functions
/// return.
fn speaking(summaries: &BTreeMap<Key, Summary>) -> BTreeSet<Key> {
    let of = |s: &Summary| {
        s.returned.as_ref().is_some_and(|r| r.record.is_some() || s.measured.contains_key(&Source::Return))
    };
    let mut out: BTreeSet<Key> = summaries.iter().filter(|(_, s)| of(s)).map(|(k, _)| *k).collect();
    loop {
        let more: Vec<Key> = summaries
            .iter()
            .filter(|(k, _)| !out.contains(k))
            .filter(|(_, s)| {
                s.returned.as_ref().is_some_and(|r| !r.forwards.is_empty() && r.forwards.iter().all(|f| out.contains(f)))
            })
            .map(|(k, _)| *k)
            .collect();
        if more.is_empty() {
            return out;
        }
        out.extend(more);
    }
}

/// What of a union the growth cap does not count: the claims and bytes only the
/// object a function returned brought.
#[derive(Debug, Clone, Copy, Default)]
pub struct Spare {
    pub claims: usize,
    pub size: int4,
}

/// The growth cap: at most [`MAX_CLAIM_GROWTH`] times the claims and
/// [`MAX_SIZE_GROWTH`] times the size of `own`, `spare` aside.
fn capped(union: &Layout, size: int4, own: &Layout, spare: Spare) -> bool {
    union.fields.len().saturating_sub(spare.claims) <= own.fields.len().saturating_mul(MAX_CLAIM_GROWTH)
        && (size.saturating_sub(spare.size)) as usize <= (own.size.max(1) as usize).saturating_mul(MAX_SIZE_GROWTH)
}

/// The union decided for the parameter of `data` stored at `vns`, or for the
/// record it returns when `vns` are returned values, when it holds
/// every claim the reader measured ([`covers`]), lays the reader's own members
/// over every byte the reader accessed without claiming, and stays within the
/// growth cap of what the reader measured.
///
/// A union that fits but claims bytes whose address the reader hands on
/// ([`keeps_handed_on`]) is refused, and the reader keeps the record it had
/// before the merge ([`own_record`]): left to the ledger, the union would
/// match the reader's layout by shape and be taken anyway.
pub(crate) fn fits(
    data: &Funcdata,
    vns: &[VarnodeId],
    want: &Layout,
    own: &[Member],
    unclaimed: &[(int4, int4)],
    unit: u32,
) -> Option<Rc<Datatype>> {
    if !data.get_arch().struct_merge.flows() {
        return None;
    }
    let decided = data.kuna_structflow_unions()?;
    let v = data.vbank().get(*vns.first()?)?;
    let (u, had, spare) = if v.is_input() {
        let at = |p: &&ParamUnion| p.size == v.get_size() && &p.addr == v.get_addr();
        decided.params.iter().find(at).map(|p| (&p.union, Some(&p.had), p.spare))?
    } else {
        let rets = crate::kuna_structsynth::returned_values(data);
        let ret = decided.returned.as_ref()?;
        rets.iter().any(|&r| vns.contains(&r) || vns.contains(&copy_root(data, r))).then_some((&ret.union, ret.had.as_ref(), Spare::default()))?
    };
    let layout = ledger::layout_of(u)?;
    let held = ledger::members_of(u);
    // A member the reader measured as a pointer to the union is the union's self pointer.
    let mine = ledger::spelled_as_self(want, u);
    let ok = covers(&layout, &mine)
        && capped(&layout, u.get_size(), &mine, spare)
        && (unclaimed.is_empty() || ledger::keeps_unclaimed(&held, own, unclaimed));
    let handed = handed_on_offsets(data, vns, unit);
    let taken = match ok {
        false => None,
        true if keeps_handed_on(&handed, &layout, &mine) => Some(Rc::clone(u)),
        true => had.and_then(|had| own_record(had, want, own, unclaimed)),
    };
    if trace_on() {
        eprintln!(
            "structflow: {} for a reader of {} claims in {} (hands on {:?}): {}",
            u.get_name(),
            want.fields.len(),
            data.get_name(),
            handed,
            match &taken {
                Some(t) if Rc::ptr_eq(t, u) => "taken".to_string(),
                Some(t) => format!("keeps {}", t.get_name()),
                None => "does not fit".to_string(),
            }
        );
    }
    taken
}

/// `had`, the record the parameter had before the merge, when it still holds
/// every claim the reader measured and lays the reader's members over its
/// unclaimed bytes.
fn own_record(had: &Rc<Datatype>, want: &Layout, own: &[Member], unclaimed: &[(int4, int4)]) -> Option<Rc<Datatype>> {
    let layout = ledger::layout_of(had)?;
    let held = ledger::members_of(had);
    (covers(&layout, want) && (unclaimed.is_empty() || ledger::keeps_unclaimed(&held, own, unclaimed)))
        .then(|| Rc::clone(had))
}

/// Does `union` leave alone every member whose address the reader hands on?
///
/// A reader that passes `&p->member` to a call, returns it or stores it treats
/// the bytes there as one object of their own, often a record inside the record
/// (gnulib `fts_stat` hands `&p->fts_stat` to `fstatat`). A claim another
/// reader made at those bytes, the first member of that inner object, would
/// retype the address the reader hands on, so where the reader measured no
/// member there itself it keeps its own record.
fn keeps_handed_on(handed: &BTreeSet<intb>, union: &Layout, want: &Layout) -> bool {
    handed.iter().all(|&c| {
        want.fields.iter().any(|k| k.offset as intb == c)
            || !union.fields.iter().any(|k| (k.offset as intb) <= c && c < k.offset as intb + k.width.max(1) as intb)
    })
}

/// The nonzero byte offsets `c` at which `p + c`, for the values `roots` of one
/// pointer with `unit` bytes to an address, is passed to a call, returned or stored as
/// a value.
fn handed_on_offsets(fd: &Funcdata, roots: &[VarnodeId], unit: u32) -> BTreeSet<intb> {
    // Calls have no op-code list of their own; their specs list every one.
    let calls = (0..fd.num_calls()).map(|i| (fd.get_call_specs(i).get_op(), 1));
    let rest = [OpCode::CPUI_RETURN, OpCode::CPUI_STORE]
        .into_iter()
        .flat_map(|opc| fd.obank().iter_code(opc).map(move |id| (id, if opc == OpCode::CPUI_STORE { 2 } else { 1 })));
    let mut out = BTreeSet::new();
    for (id, first) in calls.chain(rest).collect::<Vec<_>>() {
        let Some(op) = fd.obank().get(id).filter(|o| !o.is_dead()) else { continue };
        for slot in first..op.num_input() {
            let Some(input) = op.get_in(slot) else { continue };
            if let Some(off) = interior_of(fd, input, roots, 0) {
                if off != 0 {
                    out.insert(AddrSpace::address_to_byte_int(off, unit));
                }
            }
        }
    }
    out
}

/// A shared phi may be reachable with different budgets. Keep its answers
/// local to one query with fixed roots, including failures at the depth limit.
type InteriorJoins = HashMap<(VarnodeId, usize), Option<intb>>;

/// The offset of the address `vn` from one of `roots`, as [`peel_base`] finds
/// it, also through the inputs of a `MULTIEQUAL` that all peel to one address.
fn interior_of(fd: &Funcdata, vn: VarnodeId, roots: &[VarnodeId], depth: usize) -> Option<intb> {
    interior_path(fd, vn, roots, depth, &mut InteriorJoins::new())
}

fn interior_path(
    fd: &Funcdata,
    vn: VarnodeId,
    roots: &[VarnodeId],
    depth: usize,
    joins: &mut InteriorJoins,
) -> Option<intb> {
    if depth > MAX_COPIES {
        return None;
    }
    if roots.contains(&vn) {
        return Some(0);
    }
    let v = fd.vbank().get(vn)?;
    let op = fd.obank().get(v.get_def()?)?;
    match op.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST => interior_path(fd, op.get_in(0)?, roots, depth + 1, joins),
        OpCode::CPUI_INDIRECT if !op.is_indirect_creation() => interior_path(fd, op.get_in(0)?, roots, depth + 1, joins),
        OpCode::CPUI_MULTIEQUAL => {
            // Only joins branch. Straight-line pointer arithmetic needs no table entries.
            if let Some(&answer) = joins.get(&(vn, depth)) {
                return answer;
            }
            let answer = interior_join(fd, vn, op, roots, depth, joins);
            joins.insert((vn, depth), answer);
            answer
        }
        OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => {
            let c = fd.vbank().get(op.get_in(1)?)?;
            if !c.is_constant() {
                return None;
            }
            let bits = 64 - 8 * c.get_size().clamp(1, 8) as u32;
            let off = interior_path(fd, op.get_in(0)?, roots, depth + 1, joins)?;
            Some(off.wrapping_add(((c.get_offset() << bits) as intb) >> bits))
        }
        OpCode::CPUI_PTRADD => {
            let (i, e) = (fd.vbank().get(op.get_in(1)?)?, fd.vbank().get(op.get_in(2)?)?);
            if !i.is_constant() || !e.is_constant() {
                return None;
            }
            let bits = 64 - 8 * i.get_size().clamp(1, 8) as u32;
            let index = ((i.get_offset() << bits) as intb) >> bits;
            let off = interior_path(fd, op.get_in(0)?, roots, depth + 1, joins)?;
            Some(off.wrapping_add(index.wrapping_mul(e.get_offset() as intb)))
        }
        _ => None,
    }
}

fn interior_join(
    fd: &Funcdata,
    vn: VarnodeId,
    op: &PcodeOp,
    roots: &[VarnodeId],
    depth: usize,
    joins: &mut InteriorJoins,
) -> Option<intb> {
    let mut seen: Option<intb> = None;
    for i in 0..op.num_input() {
        let input = op.get_in(i)?;
        if input == vn {
            continue;
        }
        let got = interior_path(fd, input, roots, depth + 1, joins)?;
        if seen.is_some_and(|s| s != got) {
            return None;
        }
        seen = Some(got);
    }
    seen
}

/// Hand a function about to be decompiled the unions its parameters take.
pub fn seed(arch: &Architecture, data: &mut Funcdata) {
    if !arch.struct_merge.flows() {
        return;
    }
    let Some(key) = key_of(data.get_address()) else { return };
    if let Some(unions) = arch.kuna_structflow.decided.get(&key) {
        data.kuna_set_structflow_unions(Some(Rc::clone(unions)));
    }
}

/// One `structflow:` line per decision on stderr under `KUNA_STRUCTFLOW_TRACE=1`.
pub(crate) fn trace_on() -> bool {
    std::env::var_os("KUNA_STRUCTFLOW_TRACE").is_some()
}

mod uses;
pub use uses::{note as note_uses, same_output, Uses};

#[cfg(test)]
mod tests;
