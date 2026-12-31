//! (kuna `protoorder`) What a callee's own recovery found, stated for its callers.
//!
//! `kuna decompile-all` decompiles callees before callers (the ordering lives in
//! `kuna-cli/src/decompile_all.rs`); after each function this module decides what
//! may be said about it, and at each later call site what a caller may take.
//!
//! `types` records the recovered parameter types against the storage they were
//! recovered in ([`RecoveredTypes`]).  A caller's argument takes one as a vote in
//! `Varnode::getLocalType`'s fold ([`call_argument_vote`]), refused wherever the
//! caller holds evidence the fold cannot weigh.  Nothing is locked, so no call's
//! arity can move.  `cycles` (the default) is `types` for the members of a
//! call-graph cycle too, which the driver decompiles in an order of its own.
//!
//! `lock` parks the recovered prototype on the callee's `FunctionSymbol`, where
//! `ActionDefaultParams` reads a declared one from ([`park_recovered`]).  That
//! input-locks every call to it, so the decline rules below guard against a list
//! that is not evidence of the same quality as what it overwrites.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_base::types::{int4, uintb};

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;
use crate::p4_calls::fspec::{FuncCallSpecs, FuncProto, PrototypePieces};

/// What a recovered prototype is allowed to say about a call site.
///
/// [`ProtoOrderMode::Cycles`] is [`ProtoOrderMode::Types`] with the members of
/// a recursive component stating their types as well.  `types` and `lock`
/// differ in ONE thing -- whether the parked prototype can move a
/// call's ARITY -- and that one thing is the whole difference between a type
/// recovery and a rewrite of what the program does.
///
/// [`ProtoOrderMode::Types`] states only the types: the recovered parameter
/// types are matched, BY STORAGE, against the argument list the caller's own
/// recovery already built, and a matching slot takes the callee's type as one
/// more vote in `Varnode::getLocalType`'s existing fold.  Nothing is locked,
/// nothing is added and nothing is removed, so the call renders with exactly the
/// arguments it renders with when the option is off.
///
/// [`ProtoOrderMode::Lock`] parks the recovered prototype in the symbol table,
/// where `ActionDefaultParams` reads a DECLARED one from.  That does move
/// arity -- which is the point where the caller over-recovered and the defect
/// where the callee under-recovered -- and it is measured: over twenty x86-64
/// userland binaries it gains 818 call arguments and loses 28, but 155 of 7,553
/// functions gain a parameter row of their own, and on two ARM Cortex-M images
/// (four argument registers, all of them busy) 630 of 6,589 do.  A fabricated
/// parameter is invisible to `type_match`, so that cost does not show up in the
/// metric at all; the mode is kept for an operator who wants the arity claim on
/// a program where it holds, and it is never the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProtoOrderMode {
    /// Decompile in the caller's order and state nothing.
    #[default]
    Off,
    /// Callees first; state the recovered TYPES, never the arity.
    Types,
    /// Callees first; park the recovered prototype as a locked one.
    Lock,
    /// [`ProtoOrderMode::Types`], and a function in a call-graph cycle states
    /// its recovered types too, in the order the driver gives the cycle.
    Cycles,
}

impl ProtoOrderMode {
    /// The option token.
    pub fn as_str(self) -> &'static str {
        match self {
            ProtoOrderMode::Off => "off",
            ProtoOrderMode::Types => "types",
            ProtoOrderMode::Lock => "lock",
            ProtoOrderMode::Cycles => "cycles",
        }
    }

    /// Is a callee-first run wanted at all?
    pub fn is_on(self) -> bool {
        !matches!(self, ProtoOrderMode::Off)
    }

    /// Does this mode state types only, never the arity?
    pub fn states_types_only(self) -> bool {
        matches!(self, ProtoOrderMode::Types | ProtoOrderMode::Cycles)
    }

    /// May a member of a call-graph cycle state its recovered types?
    pub fn states_in_cycles(self) -> bool {
        self == ProtoOrderMode::Cycles
    }

    /// The mode for a `u8` live value (the console's live reader).
    pub fn from_u8(v: u8) -> ProtoOrderMode {
        match v {
            1 => ProtoOrderMode::Types,
            2 => ProtoOrderMode::Lock,
            3 => ProtoOrderMode::Cycles,
            _ => ProtoOrderMode::Off,
        }
    }

    /// The `u8` the seam carries.
    pub fn as_u8(self) -> u8 {
        match self {
            ProtoOrderMode::Off => 0,
            ProtoOrderMode::Types => 1,
            ProtoOrderMode::Lock => 2,
            ProtoOrderMode::Cycles => 3,
        }
    }
}

/// (kuna) Parse `option protoorder off|types|cycles|lock`.
pub struct OptionProtoOrder;

impl OptionProtoOrder {
    /// The option name.
    pub const NAME: &'static str = "protoorder";

    /// Parse + validate the value.
    pub fn apply(&self, p1: &str) -> kuna_base::error::KunaResult<(ProtoOrderMode, String)> {
        let mode = match p1 {
            "off" => ProtoOrderMode::Off,
            "types" => ProtoOrderMode::Types,
            "cycles" => ProtoOrderMode::Cycles,
            "lock" => ProtoOrderMode::Lock,
            other => {
                return Err(kuna_base::error::KunaError::parse(format!(
                    "Unknown protoorder value: {other} (expected off|types|cycles|lock)"
                )))
            }
        };
        Ok((mode, format!("Callee-first recovered-prototype ordering set to {}", mode.as_str())))
    }
}

/// A callee's recovered parameter types, against the storage they were
/// recovered in: the whole of what [`ProtoOrderMode::Types`] states.
#[derive(Debug, Clone)]
pub struct RecoveredTypes {
    /// One entry per recovered parameter, in the callee's own order: the storage
    /// recovery put it in, and the type recovery gave it.
    pub inputs: Vec<(Address, int4, Rc<Datatype>)>,
    /// (`kuna_pairslots`) The list as recovered where [`Self::inputs`] has the
    /// registers of a 64-bit parameter apart; empty otherwise.
    pub arguments: Vec<(Address, int4, Rc<Datatype>)>,
    /// Would [`ProtoOrderMode::Lock`]'s arity policy accept this list -- it does
    /// not end on the register-file boundary a variadic's register-save prologue
    /// leaves, and it is where the convention would put those types?  Computed
    /// only when `option passthrough` is on, the one reader that moves arity on
    /// a stated list ([`crate::p4_calls::kuna_passthrough`]); `false` otherwise.
    pub arity_sound: bool,
    /// (`gottailcall`) The list is empty and the callee's own decompile proves
    /// it takes no argument at all (`kuna_gottailcall::takes_nothing`):
    /// the one empty list a bound PLT stub takes as its export's whole list.
    /// [`Self::arity_sound`] stays `false` for it, so no other reader moves.
    /// Computed only when `option passthrough` is on and the image binds a PLT
    /// stub to the callee; `false` otherwise.
    pub takes_nothing: bool,
    /// (`gottailcall`) [`Self::arity_sound`], and the callee's own decompile
    /// proves it takes no argument past [`Self::inputs`], in either register
    /// file or on the stack (`kuna_gottailcall::takes_nothing_else`): the one
    /// list a bound PLT stub takes as its export's whole list. Computed only
    /// as [`Self::takes_nothing`] is; `false` otherwise.
    pub takes_nothing_else: bool,
    /// (`gottailcall`) The callee reads no stack argument, and hands its stack on
    /// only to callees that read none (`kuna_gottailcall::reads_no_stack_argument`).
    /// Computed only when `option passthrough` is on and the image binds a PLT
    /// stub to a definition of its own; `false` otherwise.
    pub no_stack_argument: bool,
    /// The recovered return value -- storage, size and type -- when it is not
    /// `void`. Recorded when `option passthrough` is on for tail-call recovery
    /// and narrow scalar call-result emission; `None` otherwise.
    pub output: Option<(Address, int4, Rc<Datatype>)>,
    /// Where the recovered return value lives, when it is not `void`, whether
    /// or not every return computes it: the registers a return can hand back to
    /// a caller. Recorded only when `option passthrough` is on; read by
    /// [`crate::kuna_armfloatargs`].
    pub result: Option<(Address, int4)>,
    /// The storage of every parameter in [`Self::inputs`] the callee's body only
    /// ever feeds to a variadic tail
    /// ([`crate::p4_calls::kuna_varargtail`]): read by the callee, but only
    /// where the ABI lets a caller leave the register unset, so
    /// [`crate::p4_calls::kuna_passthrough`] never claims it.  Recorded only when
    /// `option passthrough` is on; empty otherwise.
    pub vararg_tail: Vec<Address>,
    /// The incoming registers the body reads, itself or through a callee it
    /// forwards them to ([`crate::kuna_entryreads`]). Recorded only when
    /// `option passthrough` is on; empty otherwise.
    pub reads: Vec<(Address, int4)>,
    /// The part of [`Self::reads`] the body reads only by handing the register
    /// on, to a declared parameter or a callee that reads it.
    pub passes: Vec<(Address, int4)>,
    /// The registers in [`Self::inputs`] the finished function only copies into
    /// its own frame, as a variadic's register-save prologue does
    /// ([`crate::p4_calls::kuna_passthrough::spilled_inputs`]). Recorded only
    /// when `option passthrough` is on; empty otherwise.
    pub spilled: Vec<Address>,
    /// The incoming registers some op of the finished function still uses
    /// ([`crate::kuna_entryreads::live_inputs`]); `None` where it was not
    /// recorded.
    pub live: Option<Vec<(Address, int4)>>,
    /// The part of [`Self::live`] the finished function itself computes with
    /// ([`crate::kuna_entryreads::used_inputs`]).
    pub used: Vec<(Address, int4)>,
    /// Flow stopped inside the callee's body
    /// ([`crate::kuna_entryreads::cut_short`]), so what the body does not show
    /// proves nothing. `passthrough` then only forwards registers to it, and
    /// binds no argument by this list
    /// ([`crate::substrate::funcdata::Funcdata::kuna_binding_statement`]).
    pub cut_short: bool,
    /// Finished without any call (including a tail jump) and with a normal return.
    pub returning_leaf: bool,
    /// (`structheadless`) The pointer type each parameter in [`Self::inputs`]
    /// that is a headless record had before the record: what the callee states
    /// to a caller that refuses the record.
    pub priors: Vec<(Address, int4, Rc<Datatype>)>,
    /// (`ptrptr`) Positions in the original argument list, before any split, whose pointer to a pointer
    /// the callee holds only because `ptrptr` built it
    /// ([`crate::kuna_ptrptr::introduced`]).
    pub made: Vec<bool>,
}

impl RecoveredTypes {
    /// The callee's recovered type for parameter `index`, but only when that
    /// parameter is in the same storage the CALLER's own recovery put its
    /// argument `index` in.
    ///
    /// Position and storage must agree.  Position alone would re-bind every
    /// later type whenever the two recoveries disagree about how many arguments
    /// there are; storage alone would let a register the conventions reuse carry
    /// a type across a slot boundary.  Together they say "we are talking about
    /// the same argument", which is the only claim a type vote may rest on.
    pub fn param_type_at(&self, index: usize, addr: &Address, size: int4) -> Option<&Rc<Datatype>> {
        let list = if self.arguments.is_empty() { &self.inputs } else { &self.arguments };
        let (paddr, psize, ct) = list.get(index)?;
        if psize != &size || paddr != addr {
            return None;
        }
        Some(ct)
    }

    /// Did `ptrptr` alone give the callee's parameter `index` its type?
    pub fn made_at(&self, index: usize) -> bool {
        self.made.get(index).copied().unwrap_or(false)
    }
}

/// Does the callee of `fc` state a pointer to a pointer for argument `slot`
/// that it holds without `ptrptr`?
pub(crate) fn stated_without_ptrptr(data: &Funcdata, fc: &FuncCallSpecs, slot: int4) -> bool {
    stated_argument_type(data, fc, slot).is_some_and(|ct| {
        crate::kuna_ptrptr::pointer_to_pointer_type(&ct)
            && !data.kuna_protoorder_types(fc.get_entry_address()).is_some_and(|s| s.made_at((slot - 1) as usize))
    })
}

/// The callee's recovered type for argument `slot` of the call `op`, offered to
/// `Varnode::getLocalType`'s fold, or `None` when the vote is refused.
///
/// A vote is refused where the caller already holds better evidence about the
/// value than a recovery of the callee: the value is the address of a frame
/// object (a pointer vote there becomes a stack-layout hint and splits the
/// aggregate), its family is declared, global, frame memory or loaded through
/// itself, another reader or writer of the same value -- a declared parameter
/// or return, or another stated parameter -- puts it in a different class, the
/// value or its storage disagrees with the vote about being a float (a float
/// vote on a value any integer op computes with, truncates or takes bytes out
/// of, or that is stored, returned, passed on, produced by a call without a
/// float type, a NaN constant or a parameter in a register the convention never
/// gives a float, is refused), the vote is deeper than the inferred pointer cap,
/// it would make a pointer of a constant inside a function's code, or what the
/// caller does through a pointer disagrees with the pointee
/// ([`pointee_refuses`]).
pub fn call_argument_vote(
    data: &Funcdata,
    op: OpId,
    fc: &FuncCallSpecs,
    slot: int4,
    arg_size: int4,
) -> Option<Rc<Datatype>> {
    let ct = stated_argument_type(data, fc, slot)?;
    if vote_holds(data, op, fc, slot, arg_size, ct)? {
        return Some(Rc::clone(ct));
    }
    let headless_bare = || {
        let (addr, size) = fc.final_input_storage().get((slot - 1) as usize)?;
        let prior = data.kuna_protoorder_types(fc.get_entry_address()).and_then(|t| {
            t.priors.iter().find(|(a, s, _)| a == addr && s == size).map(|(_, _, p)| Rc::clone(p))
        });
        crate::kuna_structheadless::bare_pointer_for(data, ct, prior)
    };
    let bare = headless_bare().or_else(|| crate::kuna_ptrptr::word_pointer_for(data, ct))?;
    vote_holds(data, op, fc, slot, arg_size, &bare)?.then_some(bare)
}

/// [`call_argument_vote`]'s refusals for one candidate type `ct`.
fn vote_holds(
    data: &Funcdata,
    op: OpId,
    fc: &FuncCallSpecs,
    slot: int4,
    arg_size: int4,
    ct: &Rc<Datatype>,
) -> Option<bool> {
    if class_of(ct).is_none()
        || ct.get_size() > arg_size
        || crate::p5_types::kuna_ptrdepth::pointer_depth(ct, 3) > crate::p5_types::kuna_ptrdepth::MAX_INFERRED_PTR_DEPTH
    {
        return Some(false);
    }
    let vn = data.obank().get(op)?.get_in(slot)?;
    let (addr, size) = fc.final_input_storage().get((slot - 1) as usize)?;
    Some(
        !(addresses_a_frame_object(data, vn)
            || storage_disagrees(fc.proto(), addr, *size, ct)
            || (class_of(ct) == Some(Class::Pointer) && points_into_code(data, op, vn))
            || (class_of(ct) == Some(Class::Float) && !prints_exactly_as_a_float(data, vn))
            || family_refuses(data, vn, Reading::Argument(op, slot), ct)
            || (data.kuna_protoorder_types(fc.get_entry_address()).is_some_and(|s| s.made_at((slot - 1) as usize))
                && crate::kuna_ptrptr::received_record(data, &value_family(data, vn), ct))
            || crate::kuna_structheadless::yields_to_a_declared_pointer(data, vn, ct)),
    )
}

/// Does `vn`, if it is a constant, print as a float literal that compiles back
/// to the same bits?  Every NaN prints as `NAN`, whatever its payload.
fn prints_exactly_as_a_float(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(node) = data.vbank().get(vn).filter(|n| n.is_constant()) else { return true };
    if node.get_size() > 8 {
        return false;
    }
    data.get_arch().get_float_format(node.get_size()).is_some_and(|f| {
        f.get_host_float(node.get_offset()).1 != kuna_num::float::floatclass::nan
    })
}

/// Is `vn` a constant inside a function's code?  A data pointer there renders
/// as a subscript of the function (`&sub_80014f4[1]` for the Thumb address
/// `0x80014f5`), which is not C.
fn points_into_code(data: &Funcdata, op: OpId, vn: VarnodeId) -> bool {
    let Some(node) = data.vbank().get(vn).filter(|n| n.is_constant()) else { return false };
    let Some(at) = data.obank().get(op).map(|o| o.get_addr().clone()) else { return false };
    let glb = data.get_arch();
    let (value, size) = (node.get_offset(), node.get_size());
    glb.infer_ptr_spaces().iter().filter(|spc| spc.get_addr_size() as int4 == size).any(|spc| {
        let mut full = 0;
        glb.resolve_constant(spc, value, size, &at, &mut full).ok().is_some_and(|ram| {
            glb.query_container_global(&ram, 1, &Address::new_invalid()).is_some_and(|e| {
                e.symbol_type.as_ref().is_some_and(|t| t.get_metatype() == type_metatype::TYPE_CODE)
            })
        })
    })
}

/// The type the callee of the call `op` states for its argument `slot`.
pub(crate) fn stated_type_at(data: &Funcdata, op: OpId, slot: int4) -> Option<Rc<Datatype>> {
    let fc = data.get_call_specs(data.get_call_specs_index(op)?);
    stated_argument_type(data, fc, slot).cloned()
}

/// (kuna `carmelc tasking`) Does the finished definition of the callee lack a parameter at
/// `at`? Its C cannot read an argument there, and its compiler refuses a call that has one.
pub(crate) fn untaken_in_tasking_c(data: &Funcdata, call: &FuncCallSpecs, at: &Address, size: int4) -> bool {
    if !data.get_arch().tasking_c { return false; }
    let Some(stated) = data.kuna_protoorder_types(call.get_entry_address()).filter(|stated| !stated.cut_short)
    else { return false };
    lacks_parameter(stated, at, size)
}

/// Does no parameter that the callee states overlap `[at, at + size)`?
pub(crate) fn lacks_parameter(stated: &RecoveredTypes, at: &Address, size: int4) -> bool {
    !stated.inputs.iter().chain(&stated.arguments).any(|(to, n, _)| {
        to.get_space().zip(at.get_space()).is_some_and(|(a, b)| a.get_index() == b.get_index())
            && to.get_offset() < at.get_offset() + size as u64 && at.get_offset() < to.get_offset() + *n as u64
    })
}

/// (kuna `carmelc tasking`) The callee's pointer type for an argument of the pointer type `held`,
/// where one of the two points to a struct that the other does not. ISO C has no such
/// conversion without a cast, and `ccarm` refuses the call.
pub(crate) fn record_cast_in_tasking_c(data: &Funcdata, op: OpId, slot: int4, held: &Datatype) -> Option<Rc<Datatype>> {
    if !data.get_arch().tasking_c || slot < 1 { return None; }
    let stated = stated_type_at(data, op, slot)?;
    let (to, from) = (&stated.get_ptr_to()?, &held.get_ptr_to()?);
    let void = |ct: &Rc<Datatype>| ct.get_metatype() == type_metatype::TYPE_VOID;
    let record = |ct: &Rc<Datatype>| ct.get_metatype() == type_metatype::TYPE_STRUCT;
    ((record(to) || record(from)) && !void(to) && !void(from) && to.get_name() != from.get_name()).then_some(stated)
}

fn stated_argument_type<'a>(data: &'a Funcdata, fc: &FuncCallSpecs, slot: int4) -> Option<&'a Rc<Datatype>> {
    let index = (slot - 1) as usize;
    let (addr, size) = fc.final_input_storage().get(index)?;
    match data.kuna_protoorder_types(fc.get_entry_address()) {
        // The slot a variadic prologue saves an unnamed general register in
        // has the type `va_arg` reads some other argument by.
        Some(stated)
            if stated.spilled.contains(addr)
                && crate::p4_calls::kuna_passthrough::vector_file(fc.proto(), addr, *size) != Some(true)
                && crate::p4_calls::kuna_passthrough::spills_registers(fc.proto(), stated) =>
        {
            None
        }
        Some(stated) => stated.param_type_at(index, addr, *size),
        // A variadic callee's named parameters, at the same position and storage.
        None => data
            .kuna_protoorder_variadic(fc.get_entry_address())?
            .params
            .get(index)
            .filter(|(a, s, _)| a == addr && s == size)
            .map(|(_, _, ct)| ct),
    }
}

/// Is `vn` computed from the stack pointer -- the address of something in the
/// frame?  `gatherOpen` turns a pointer's pointee at a frame address into a
/// range hint, so a vote there re-lays the frame rather than typing a value.
pub(crate) fn addresses_a_frame_object(data: &Funcdata, vn: VarnodeId) -> bool {
    crate::kuna_votememo::frame_object(data, vn, || frame_walk(data, vn))
}

/// The walk behind [`addresses_a_frame_object`]: at most 32 varnodes, depth first.
fn frame_walk(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut work: smallvec::SmallVec<[VarnodeId; 64]> = smallvec::smallvec![vn];
    let mut seen: smallvec::SmallVec<[VarnodeId; 32]> = smallvec::SmallVec::new();
    while let Some(v) = work.pop() {
        if seen.len() >= 32 {
            return false;
        }
        if seen.contains(&v) {
            continue;
        }
        seen.push(v);
        let Some(node) = data.vbank().get(v) else { continue };
        if node.is_spacebase() && !node.is_constant() {
            return true;
        }
        let Some(o) = node.get_def().and_then(|d| data.obank().get(d)) else { continue };
        let inputs: &[int4] = match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_PTRSUB | OpCode::CPUI_PTRADD
            | OpCode::CPUI_INT_SUB => &[0],
            OpCode::CPUI_INT_ADD => &[0, 1],
            OpCode::CPUI_MULTIEQUAL => &[0, 1, 2, 3],
            _ => &[],
        };
        work.extend(inputs.iter().filter_map(|&i| o.get_in(i)));
    }
    false
}

/// Is `node` frame memory a vote would re-lay?  Either the frame already holds a
/// struct or array symbol over it, or it starts at a frame address the function
/// takes, or it lies in an indexed region: at or above a frame address the
/// function indexes with a non-constant, below the next address it takes.  Each
/// such address opens a `gatherOpen` range, which a typed element cuts short or
/// merges its neighbour into.
fn inside_a_frame_aggregate(
    data: &Funcdata,
    v: VarnodeId,
    node: &crate::varnode::Varnode,
    regions: &mut Option<crate::kuna_votememo::Regions>,
    word_ok: bool,
) -> bool {
    crate::kuna_votememo::aggregate(data, v, word_ok, || frame_aggregate(data, node, regions, word_ok))
}

fn frame_aggregate(
    data: &Funcdata,
    node: &crate::varnode::Varnode,
    regions: &mut Option<crate::kuna_votememo::Regions>,
    word_ok: bool,
) -> bool {
    let Some(scope) = data.get_scope_local() else { return false };
    let space = scope.get_space_id();
    if node.get_space().get_index() != space.get_index() {
        return false;
    }
    let db = scope.database();
    if let Some(eref) = db.find_overlap(scope.scope_id(), node.get_addr(), node.get_size()) {
        let entry = db.entry(scope.scope_id(), eref);
        if entry.size > node.get_size()
            && db.symbol(entry.symbol).dtype.as_ref().is_some_and(|t| {
                matches!(t.get_metatype(), type_metatype::TYPE_STRUCT | type_metatype::TYPE_ARRAY)
            })
        {
            return true;
        }
    }
    let shift = 64 - 8 * space.get_addr_size().clamp(1, 8);
    let signed = |x: kuna_base::types::uintb| ((x << shift) as i64) >> shift;
    let lay_out = || {
        let Some(sp) = data.find_spacebase_input(space) else { return Vec::new() };
        let mut bases = Vec::new();
        data.gather_additive_base(sp, &mut bases, false);
        let mut offs: Vec<(i64, bool)> =
            bases.iter().map(|b| (signed(data.gather_offset(b.base)), b.index.is_some())).collect();
        offs.sort_unstable();
        offs.iter()
            .map(|&(c, indexed)| {
                let next = offs.iter().map(|o| o.0).find(|&n| n > c);
                (c, if indexed { next } else { Some(c + 1) })
            })
            .collect()
    };
    let regions = regions.get_or_insert_with(|| crate::kuna_votememo::regions(data, lay_out));
    let o = signed(node.get_offset());
    let word = word_ok && node.get_size() == data.get_arch().types().map_or(8, |t| t.get_size_of_pointer());
    regions.iter().any(|&(c, end)| o >= c && end.is_none_or(|n| o < n) && !(word && end == Some(c + 1)))
}

/// Is the LOAD `o` reached through an address computed from the value it
/// produces (`p = *p`, `p = p->next`)?  That is `T == ptr(T)`, which no finite
/// type satisfies: a pointer vote seeds it and every inference pass deepens it.
fn loaded_through_itself(
    data: &Funcdata,
    o: &crate::op::PcodeOp,
    members: &crate::kuna_fasthash::FxHashSet<VarnodeId>,
) -> bool {
    let mut at = o.get_in(1);
    for _ in 0..8 {
        let Some(v) = at else { return false };
        if members.contains(&v) {
            return true;
        }
        let Some(def) = data.vbank().get(v).and_then(|n| n.get_def()).and_then(|d| data.obank().get(d)) else {
            return false;
        };
        at = match def.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD
            | OpCode::CPUI_PTRSUB => def.get_in(0),
            _ => return false,
        };
    }
    false
}

/// Does the LOAD or STORE `o` reach memory through a frame address?  The value
/// it moves is then frame memory, and typing it types the frame.
fn through_the_frame(data: &Funcdata, o: &crate::op::PcodeOp) -> bool {
    o.get_in(1).is_some_and(|p| addresses_a_frame_object(data, p))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Pointer,
    Integer,
    Float,
}

fn class_of(ct: &Datatype) -> Option<Class> {
    match ct.get_metatype() {
        type_metatype::TYPE_PTR | type_metatype::TYPE_PTRREL => Some(Class::Pointer),
        type_metatype::TYPE_FLOAT => Some(Class::Float),
        type_metatype::TYPE_INT
        | type_metatype::TYPE_UINT
        | type_metatype::TYPE_BOOL
        | type_metatype::TYPE_ENUM_INT
        | type_metatype::TYPE_ENUM_UINT => Some(Class::Integer),
        _ => None,
    }
}

/// A float vote in a general register is ordinary (soft-float ABIs); an integer
/// or pointer vote in a float register is a bit reinterpretation.
fn storage_disagrees(proto: &FuncProto, addr: &Address, size: int4, ct: &Datatype) -> bool {
    if ct.get_metatype() == type_metatype::TYPE_FLOAT || !proto.has_model() {
        return false;
    }
    let Some(list) = proto.model().input_opt() else { return false };
    list.find_entry(addr, size, true)
        .is_some_and(|i| list.get_entry()[i].get_type() == crate::dtype::type_class::TYPECLASS_FLOAT)
}

/// The value `vn` carries: every varnode joined to it by COPY, CAST, MULTIEQUAL
/// or INDIRECT, in either direction -- the edges type propagation crosses, so
/// the varnodes a vote on `vn` would end up typing.  At -O0 one parameter is
/// reloaded for every call it is passed to and merged through its stack slot's
/// phi-nodes, so the readers that speak about the same value are spread over
/// many varnodes.
pub(crate) fn value_family(data: &Funcdata, vn: VarnodeId) -> Vec<VarnodeId> {
    crate::kuna_votememo::family(data, vn, || family_walk(data, vn))
}

/// The walk behind [`value_family`]: breadth first, until the family has 128
/// members or no more.
fn family_walk(data: &Funcdata, vn: VarnodeId) -> Vec<VarnodeId> {
    let joins = |o: &crate::op::PcodeOp| {
        matches!(
            o.code(),
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT
        )
    };
    let mut family = Vec::with_capacity(16);
    family.push(vn);
    let mut seen: Option<crate::kuna_fasthash::FxHashSet<VarnodeId>> = None;
    let mut add = |family: &mut Vec<VarnodeId>, v: VarnodeId| {
        if data.vbank().get(v).is_none_or(|n| n.is_constant()) {
            return;
        }
        let known = match seen.as_mut() {
            Some(s) => !s.insert(v),
            None => family.contains(&v),
        };
        if known {
            return;
        }
        family.push(v);
        if seen.is_none() && family.len() > 32 {
            seen = Some(family.iter().copied().collect());
        }
    };
    let mut at = 0;
    while at < family.len() && family.len() < 128 {
        let Some(node) = data.vbank().get(family[at]) else { break };
        at += 1;
        if let Some(o) = node.get_def().and_then(|d| data.obank().get(d)).filter(|o| joins(o)) {
            let n = if o.code() == OpCode::CPUI_INDIRECT { 1 } else { o.num_input() };
            for i in 0..n {
                if let Some(v) = o.get_in(i) {
                    add(&mut family, v);
                }
            }
        }
        for r in node.descend_iter() {
            if let Some(out) = data.obank().get(r).filter(|o| joins(o)).and_then(|o| o.get_out()) {
                add(&mut family, out);
            }
        }
    }
    family
}

/// Where a type is being asked of a value: a call argument's own vote, or a
/// float member of a pointer vote's pointee, reached by the loads and stores in
/// the set.
#[derive(Clone, Copy)]
enum Reading<'a> {
    Argument(OpId, int4),
    Member(&'a crate::kuna_fasthash::FxHashSet<OpId>),
    Input,
    /// An input whose other calls speak only through a declared prototype.
    DeclaredInput,
    /// A value returned in a float register: a mask that flips or clears its
    /// sign bit is a float operation on it.
    Signed,
}

/// (kuna `calleevote`) Does anything the function does with its input `vn`
/// outrank a caller's type `ct` for it?  The refusals a callee's vote meets at
/// a call site, asked of the callee's own uses, and one more for a character
/// pointer ([`splits_a_wide_constant`]).
pub(crate) fn input_refuses(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    class_of(ct).is_none()
        || family_refuses(data, vn, Reading::Input, ct)
        || indexes_a_pointer(data, vn)
        || splits_a_wide_constant(data, &value_family(data, vn), ct, 0)
}

/// (kuna `floatreg`) [`input_refuses`] for a float returned in a float
/// register, where a mask that flips or clears the value's sign bit
/// ([`crate::typeop::float_sign_manipulation`]) negates it or takes its
/// magnitude as a float.
pub(crate) fn signed_refuses(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    class_of(ct).is_none()
        || family_refuses(data, vn, Reading::Signed, ct)
        || indexes_a_pointer(data, vn)
        || splits_a_wide_constant(data, &value_family(data, vn), ct, 0)
}

/// Is the op `op` a mask that flips or clears the sign bit of its first
/// input, a float negation or magnitude?
pub(crate) fn sign_manipulation(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    let constant = o.get_in(1).and_then(|c| data.vbank().get(c)).filter(|c| c.is_constant()).map(|c| (c.get_size(), c.get_offset()));
    crate::typeop::float_sign_manipulation(o.code(), constant) != OpCode::CPUI_MAX
}

/// (kuna `callerptr`) [`input_refuses`], with the class a call reads the value as
/// taken from a declared prototype only, never from another callee's recovery.
pub(crate) fn input_refuses_declared(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    class_of(ct).is_none()
        || family_refuses(data, vn, Reading::DeclaredInput, ct)
        || indexes_a_pointer(data, vn)
        || splits_a_wide_constant(data, &value_family(data, vn), ct, 0)
}

/// (kuna `callrettype`) Does anything the caller does with the call result
/// `vn` outrank the callee's stated return type `ct` for it?  The refusals a
/// callee's vote meets at a call argument, asked of the result's own uses.
pub(crate) fn output_refuses(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    class_of(ct).is_none() || family_refuses(data, vn, Reading::Input, ct)
}

/// Is the value `vn` the index of a pointer addition (`((char *)0x1018)[a0]`,
/// a constant the recovery took for the pointer)?  The function then adds it
/// to an address as a number, and a pointer type for it prints as a cast at
/// every such use (`[(long)a0]`).
fn indexes_a_pointer(data: &Funcdata, vn: VarnodeId) -> bool {
    value_family(data, vn).into_iter().any(|v| {
        data.vbank().get(v).is_some_and(|node| {
            node.descend_iter().any(|r| {
                data.obank().get(r).is_some_and(|o| o.code() == OpCode::CPUI_PTRADD && o.get_in(1) == Some(v))
            })
        })
    })
}

/// (kuna `calleevote`) Is the value `vn` handed to a call whose declared
/// prototype types that parameter a pointer to something (`pipe (int *)`)?
pub(crate) fn handed_to_a_declared_pointer(data: &Funcdata, vn: VarnodeId) -> bool {
    value_family(data, vn).into_iter().any(|v| {
        let Some(node) = data.vbank().get(v) else { return false };
        node.descend_iter().any(|r| {
            let Some(o) = data.obank().get(r) else { return false };
            if !matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
                return false;
            }
            let Some(fc) = data.get_call_specs_index(r).map(|i| data.get_call_specs(i)) else { return false };
            (1..o.num_input()).filter(|&s| o.get_in(s) == Some(v)).any(|s| {
                fc.proto().get_param(s - 1).is_some_and(|p| {
                    p.is_type_locked()
                        && p.get_type().and_then(|t| t.get_ptr_to()).is_some_and(|pt| {
                            !matches!(pt.get_metatype(), type_metatype::TYPE_VOID | type_metatype::TYPE_UNKNOWN)
                        })
                })
            })
        })
    })
}

/// (kuna `calleevote`) Does the function load or store outside the one pointee
/// of `ct`, or step through more than that one object?
pub(crate) fn reaches_past_the_pointee(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    let Some(pointee) = ct.get_ptr_to() else { return false };
    let Some((accesses, _, _)) = accesses_through(data, &value_family(data, vn)) else { return true };
    accesses.iter().any(|a| a.stride != 0 || a.at < 0 || a.at > pointee.get_size() as i64 - a.size as i64)
}

/// Would `ct` on the values in `family` make the printer spell a constant
/// stored through a `char *` wider than a byte as one character store per
/// byte?  For a `char *` the stores are the ones through the value itself; for
/// a pointer to a pointer, the ones through every pointer-width value loaded
/// through it or stored through it, which take the pointee.
fn splits_a_wide_constant(data: &Funcdata, family: &[VarnodeId], ct: &Datatype, depth: u32) -> bool {
    let Some(pointee) = ct.get_ptr_to() else { return false };
    let character = pointee.get_size() == 1 && pointee.is_char_print();
    if !character && (pointee.get_metatype() != type_metatype::TYPE_PTR || depth >= 2) {
        return false;
    }
    let family = with_sibling_loads(data, family);
    let Some((accesses, _, _)) = accesses_through(data, &family) else { return true };
    if character {
        return accesses
            .iter()
            .any(|a| a.store && a.size > 1 && data.vbank().get(a.value).is_some_and(|n| n.is_constant()));
    }
    accesses.iter().filter(|a| a.size == pointee.get_size()).any(|a| {
        data.vbank().get(a.value).is_some_and(|n| !n.is_constant())
            && splits_a_wide_constant(data, &value_family(data, a.value), &pointee, depth + 1)
    })
}

/// Does anything else about the value `vn` outrank the vote `ct`?
///
/// A float vote also needs every other reader and writer of the value to be a
/// float or to pass the bits through untouched.  A store, and a return, another
/// call or a call's result outside a float register, each hand the value to a
/// type decided elsewhere, and the printer bridges a float to an integer there
/// with a value conversion: `a2[1] = (int)v1` for a float stored through an
/// `int *`.  So does a parameter of the caller's own in a register the
/// convention never passes a float in, and, for a member, a load through
/// another pointer that nothing reads as a float.
fn family_refuses(data: &Funcdata, vn: VarnodeId, reading: Reading, ct: &Datatype) -> bool {
    let class = class_of(ct);
    let mut float_seen = false;
    let mut integer_seen = false;
    let mut bits_seen = false;
    let mut handed_on = false;
    let mut loaded_elsewhere = false;
    let float_vote = class == Some(Class::Float);
    let own = |op: OpId| matches!(reading, Reading::Member(set) if set.contains(&op));
    let mut regions: Option<crate::kuna_votememo::Regions> = None;
    let family = value_family(data, vn);
    let mut members: Option<crate::kuna_fasthash::FxHashSet<VarnodeId>> = None;
    let mut globals: Vec<(Address, int4)> = Vec::new();
    for &v in &family {
        let Some(node) = data.vbank().get(v) else { continue };
        let float_global = float_vote && node.is_persist() && node.get_size() == ct.get_size();
        if node.is_type_lock()
            || (node.is_persist() && !float_global)
            || inside_a_frame_aggregate(data, v, node, &mut regions, matches!(reading, Reading::DeclaredInput))
            || (v != vn && addresses_a_frame_object(data, v))
        {
            return true;
        }
        if float_global && !globals.iter().any(|(at, size)| at == node.get_addr() && *size == node.get_size()) {
            globals.push((node.get_addr().clone(), node.get_size()));
        }
        if float_vote && node.is_input() && !a_float_can_arrive_in(data, node) {
            return true;
        }
        if let Some(def) = node.get_def() {
            let o = data.obank().get(def);
            if o.is_some_and(|o| {
                o.code() == OpCode::CPUI_LOAD
                    && (through_the_frame(data, o)
                        || loaded_through_itself(data, o, members.get_or_insert_with(|| family.iter().copied().collect())))
            }) {
                return true;
            }
            match o.map(|o| o.code()) {
                Some(OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) => match writer_class(data, def) {
                    Some(c) if Some(c) != class => return true,
                    Some(_) => {}
                    None if float_vote => handed_on |= !in_a_float_register(call_model(data, def, false), node),
                    None => {}
                },
                Some(OpCode::CPUI_LOAD) if matches!(reading, Reading::Member(_)) && !own(def) => {
                    loaded_elsewhere = true;
                }
                Some(_) if matches!(reading, Reading::Signed) && sign_manipulation(data, def) => float_seen = true,
                Some(code) => match produced_class(code) {
                    Some(Class::Float) => float_seen = true,
                    Some(Class::Integer) => integer_seen = true,
                    _ => bits_seen |= integer_but_pointer_neutral(code),
                },
                None => {}
            }
        }
        for r in node.descend_iter() {
            let Some(o) = data.obank().get(r) else { continue };
            match o.code() {
                OpCode::CPUI_STORE if o.get_in(2) == Some(v) => {
                    if through_the_frame(data, o) {
                        return true;
                    }
                    handed_on |= !own(r);
                }
                OpCode::CPUI_RETURN if float_vote => handed_on |= returned_as_other_than_float(data, o, v, node),
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    for s in 1..o.num_input() {
                        if o.get_in(s) != Some(v) || matches!(reading, Reading::Argument(c, k) if (c, k) == (r, s)) {
                            continue;
                        }
                        let read = if matches!(reading, Reading::DeclaredInput) {
                            declared_reader_class(data, r, s)
                        } else {
                            reader_class(data, r, s)
                        };
                        match read {
                            Some(c) if Some(c) != class => return true,
                            Some(_) => {}
                            None if float_vote => {
                                handed_on |= !in_a_float_register(call_model(data, r, true), node)
                            }
                            None => {}
                        }
                    }
                }
                _ if matches!(reading, Reading::Signed) && o.get_in(0) == Some(v) && sign_manipulation(data, r) => {
                    float_seen = true
                }
                // (kuna `gostringargs`) A word of a string argument is read as its field.
                OpCode::CPUI_PIECE | OpCode::CPUI_INT_ZEXT if string_word_class(data, r, v).is_some() => {
                    if string_word_class(data, r, v) != class {
                        return true;
                    }
                }
                code => match read_class(code) {
                    Some(Class::Float) => float_seen = true,
                    Some(Class::Integer) => integer_seen = true,
                    _ => bits_seen |= integer_but_pointer_neutral(code),
                },
            }
        }
    }
    match class {
        Some(Class::Float) => {
            integer_seen
                || bits_seen
                || handed_on
                || (loaded_elsewhere && !float_seen)
                || globals.iter().any(|(at, size)| !crate::kuna_floatglobals::float_only(data, at, *size))
        }
        Some(Class::Pointer) => float_seen || integer_seen || pointee_refuses(data, &family, ct, 0),
        _ => float_seen,
    }
}

/// Could the calling convention pass a float in the register `node`, the caller's
/// own input?  A soft-float convention (no float-class entry at all) always can.
/// Otherwise the model is asked where a float would go at `node`'s position among
/// the general registers: `rsi` gets an integer on SysV (a float at that position
/// goes to `xmm0`), while MIPS o32 puts a float after an integer in `a1`.
fn a_float_can_arrive_in(data: &Funcdata, node: &crate::varnode::Varnode) -> bool {
    if !crate::kuna_calleearitybody::is_register(node.get_addr()) {
        return true;
    }
    let proto = data.get_func_proto();
    let Some(list) = proto.has_model().then(|| proto.model().input_opt()).flatten() else { return true };
    let float_class = |e: &crate::p4_calls::fspec::ParamEntry| e.get_type() == crate::dtype::type_class::TYPECLASS_FLOAT;
    if !list.get_entry().iter().any(float_class) {
        return true;
    }
    let Some(at) = list.find_entry(node.get_addr(), node.get_size(), true) else { return false };
    if float_class(&list.get_entry()[at]) {
        return true;
    }
    let before = list.get_entry()[..at].iter().filter(|e| !float_class(e)).count();
    let arch = data.get_arch();
    let (Some(types), Some(dfp)) = (arch.types(), arch.default_fp()) else { return true };
    let (Ok(void_ty), Ok(word), Ok(float)) = (
        types.get_type_void(),
        types.get_base(types.get_size_of_pointer(), type_metatype::TYPE_UINT),
        types.get_base(node.get_size(), type_metatype::TYPE_FLOAT),
    ) else {
        return false;
    };
    let mut intypes = vec![word; before];
    intypes.push(float);
    let pieces = PrototypePieces {
        name: String::new(),
        outtype: None,
        innames: (0..intypes.len()).map(|i| format!("a{i}")).collect(),
        first_var_arg_slot: -1,
        intypes,
        output_storage: None,
        input_storage: Vec::new(),
        kuna_library_names: None,
        kuna_library_table: false,
        void_prototype_source: None,
    };
    let mut fp = FuncProto::new();
    if fp.seed_locked_from_pieces(&pieces, Rc::clone(dfp), void_ty, types, arch.manage()).is_err() {
        return true;
    }
    fp.get_param(before as int4).is_some_and(|p| {
        let a = p.get_address();
        a.get_space().map(|s| s.get_index()) == node.get_addr().get_space().map(|s| s.get_index())
            && list.find_entry(&a, p.get_size(), true) == Some(at)
    })
}

/// `family` plus every other load of the memory a member of it was loaded from:
/// the same base and constant offset, at the same width.  A type the vote gives
/// one of those loads reaches the field it was loaded from, and through it every
/// other load of that field (`v2 = a0->field_0x0` elsewhere in the function).
pub(crate) fn with_sibling_loads(data: &Funcdata, family: &[VarnodeId]) -> Vec<VarnodeId> {
    let mut out = family.to_vec();
    let place = |mut v: VarnodeId| -> Option<(VarnodeId, uintb)> {
        let mut off: uintb = 0;
        for _ in 0..4 {
            let def = data.vbank().get(v)?.get_def().and_then(|d| data.obank().get(d));
            match def {
                Some(o) if matches!(o.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB) => {
                    let k = o.get_in(1).and_then(|c| data.vbank().get(c)).filter(|n| n.is_constant())?;
                    off = off.wrapping_add(k.get_offset());
                    v = o.get_in(0)?;
                }
                Some(o) if matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST) => v = o.get_in(0)?,
                _ => return Some((v, off)),
            }
        }
        Some((v, off))
    };
    for &m in family {
        let Some(node) = data.vbank().get(m) else { continue };
        let Some(o) = node.get_def().and_then(|d| data.obank().get(d)).filter(|o| o.code() == OpCode::CPUI_LOAD) else {
            continue;
        };
        if through_the_frame(data, o) {
            continue;
        }
        let Some((base, off)) = o.get_in(1).and_then(&place) else { continue };
        let Some(bnode) = data.vbank().get(base) else { continue };
        let mut addrs: Vec<VarnodeId> = if off == 0 { vec![base] } else { Vec::new() };
        for r in bnode.descend_iter() {
            let Some(u) = data.obank().get(r) else { continue };
            if matches!(u.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB)
                && u.get_in(0) == Some(base)
                && u.get_in(1).and_then(|c| data.vbank().get(c)).is_some_and(|c| c.is_constant() && c.get_offset() == off)
            {
                addrs.extend(u.get_out());
            }
        }
        for a in addrs {
            let Some(anode) = data.vbank().get(a) else { continue };
            for r in anode.descend_iter() {
                let Some(l) = data.obank().get(r).filter(|l| l.code() == OpCode::CPUI_LOAD && l.get_in(1) == Some(a))
                else {
                    continue;
                };
                let Some(lo) = l.get_out() else { continue };
                if out.contains(&lo) || data.vbank().get(lo).is_none_or(|n| n.get_size() != node.get_size()) {
                    continue;
                }
                for v in value_family(data, lo) {
                    if !out.contains(&v) {
                        out.push(v);
                    }
                }
                if out.len() > 256 {
                    return out;
                }
            }
        }
    }
    out
}

/// A load or store through a pointer, at `at` bytes from where the vote's value
/// points (plus any multiple of `stride` when the pointer is indexed or stepped).
pub(crate) struct Access {
    pub(crate) op: OpId,
    pub(crate) value: VarnodeId,
    pub(crate) at: i64,
    pub(crate) stride: i64,
    pub(crate) size: int4,
    pub(crate) store: bool,
    /// The stride includes a scalar merge's unmodeled step.
    pub(crate) loose: bool,
}

fn gcd(a: i64, b: i64) -> i64 {
    let (mut a, mut b) = (a.unsigned_abs(), b.unsigned_abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a as i64
}

/// Every load and store the caller makes through the pointer `family` holds,
/// following constant offsets, indexing and copies, and where every address it
/// derives points, in bytes. `None` for mixed address units or too many uses.
/// The final flag says every index was modeled; an unknown grid cannot rule out an access.
pub(crate) fn accesses_through(data: &Funcdata, family: &[VarnodeId]) -> Option<(Vec<Access>, Vec<(i64, i64)>, bool)> {
    let mut place: crate::kuna_fasthash::FxHashMap<VarnodeId, (i64, i64)> =
        family.iter().map(|&v| (v, (0, 0))).collect();
    let mut work: Vec<VarnodeId> = family.to_vec();
    let mut budget = 512;
    let constant = |v: Option<VarnodeId>| {
        v.and_then(|v| data.vbank().get(v)).filter(|n| n.is_constant()).map(|n| {
            let shift = 64 - 8 * n.get_size().clamp(1, 8) as u32;
            ((n.get_offset() << shift) as i64) >> shift
        })
    };
    // Keep a displacement and a divisor across distributed arithmetic. One
    // shared budget bounds the entire expression, not each side of an ADD;
    // `walk.1` records that a scalar merge contributed its unmodeled step.
    fn grid(data: &Funcdata, value: Option<VarnodeId>, width: int4, walk: &mut (usize, bool)) -> (i64, i64, bool) {
        let Some(left) = walk.0.checked_sub(1) else { return (0, 1, false) };
        walk.0 = left;
        let Some(node) = value.and_then(|value| data.vbank().get(value)) else { return (0, 1, false) };
        let bytes = node.get_size().clamp(1, 8);
        let shift = 64 - 8 * bytes as u32;
        let signed = |value: i64| (value << shift) >> shift;
        if node.is_constant() { return (signed(node.get_offset() as i64), 0, true); }
        let Some(op) = node.get_def().and_then(|id| data.obank().get(id)) else { return (0, 1, true) };
        let result = match op.code() {
            OpCode::CPUI_MULTIEQUAL => {
                walk.1 = true;
                (0, 1, true)
            }
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_SEXT | OpCode::CPUI_INT_ZEXT => {
                let result = grid(data, op.get_in(0), width, walk);
                if result.1 == 0 && op.code() == OpCode::CPUI_INT_ZEXT {
                    let size = op.get_in(0).and_then(|value| data.vbank().get(value))
                        .map_or(8, |node| node.get_size().clamp(1, 8));
                    let shift = 64 - 8 * size as u32;
                    (((result.0 as u64) << shift >> shift) as i64, 0, result.2)
                } else { result }
            }
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
                let (a, sa, ka) = grid(data, op.get_in(0), width, walk);
                let (b, sb, kb) = grid(data, op.get_in(1), width, walk);
                (if op.code() == OpCode::CPUI_INT_ADD { a.wrapping_add(b) } else { a.wrapping_sub(b) }, gcd(sa, sb), ka && kb)
            }
            OpCode::CPUI_INT_MULT => {
                let (a, sa, ka) = grid(data, op.get_in(0), width, walk);
                let (b, sb, kb) = grid(data, op.get_in(1), width, walk);
                if sa == 0 { (a.wrapping_mul(b), a.wrapping_mul(sb), ka && kb) }
                else if sb == 0 { (a.wrapping_mul(b), b.wrapping_mul(sa), ka && kb) }
                else { (0, 1, false) }
            }
            OpCode::CPUI_INT_LEFT => {
                let (amount, step, known) = grid(data, op.get_in(1), width, walk);
                if step != 0 || !(0..8 * bytes as i64).contains(&amount) { return (0, 1, false); }
                let (offset, stride, input_known) = grid(data, op.get_in(0), width, walk);
                (offset.wrapping_shl(amount as u32), stride.wrapping_shl(amount as u32), known && input_known)
            }
            OpCode::CPUI_INT_2COMP | OpCode::CPUI_INT_NEGATE => {
                let (offset, stride, known) = grid(data, op.get_in(0), width, walk);
                let offset = offset.wrapping_neg();
                (if op.code() == OpCode::CPUI_INT_NEGATE { offset.wrapping_sub(1) } else { offset }, stride, known)
            }
            _ => return (0, 1, false),
        };
        if result.1 == 0 { return (signed(result.0), 0, result.2); }
        // Narrow arithmetic can wrap before it is widened to an address.
        if bytes < width && bytes < 8 {
            (result.0, gcd(result.1, 1i64 << (8 * bytes)), result.2)
        } else { result }
    }
    let width = family.first().and_then(|value| data.vbank().get(*value)).map_or(8, |node| node.get_size());
    let mut complete = true;
    let mut loose: crate::kuna_fasthash::FxHashSet<VarnodeId> = Default::default();
    let mut edges: Vec<(VarnodeId, VarnodeId)> = Vec::new();
    let mut pointers: Vec<(OpId, VarnodeId, VarnodeId, bool)> = Vec::new();
    let mut accessed = None;
    while let Some(v) = work.pop() {
        budget -= 1;
        if budget == 0 {
            return None;
        }
        let (c, stride) = place[&v];
        let Some(node) = data.vbank().get(v) else { continue };
        for r in node.descend_iter() {
            let Some(o) = data.obank().get(r) else { continue };
            let out = o.get_out();
            if matches!(o.code(), OpCode::CPUI_LOAD | OpCode::CPUI_STORE) && o.get_in(1) == Some(v) {
                let unit = crate::kuna_structsynth::access_unit(data, o);
                if *accessed.get_or_insert(unit) != unit {
                    return None;
                }
            }
            let mut via = (32, false);
            let next = match o.code() {
                OpCode::CPUI_LOAD if o.get_in(1) == Some(v) => {
                    if let Some(out) = out {
                        pointers.push((r, v, out, false));
                    }
                    None
                }
                OpCode::CPUI_STORE if o.get_in(1) == Some(v) => {
                    if let Some(val) = o.get_in(2) {
                        pointers.push((r, v, val, true));
                    }
                    None
                }
                OpCode::CPUI_INT_ADD => {
                    let other = if o.get_in(0) == Some(v) { o.get_in(1) } else { o.get_in(0) };
                    let (offset, step, known) = grid(data, other, width, &mut via);
                    complete &= known;
                    Some((c.wrapping_add(offset), gcd(stride, step)))
                }
                OpCode::CPUI_INT_SUB if o.get_in(0) == Some(v) => {
                    let (offset, step, known) = grid(data, o.get_in(1), width, &mut via);
                    complete &= known;
                    Some((c.wrapping_sub(offset), gcd(stride, step)))
                }
                OpCode::CPUI_PTRSUB if o.get_in(0) == Some(v) => {
                    let (offset, step, known) = grid(data, o.get_in(1), width, &mut via);
                    complete &= known;
                    Some((c.wrapping_add(offset), gcd(stride, step)))
                }
                OpCode::CPUI_PTRADD if o.get_in(0) == Some(v) => {
                    let elsize = constant(o.get_in(2));
                    complete &= elsize.is_some();
                    let elsize = elsize.unwrap_or(1);
                    let (offset, step, known) = grid(data, o.get_in(1), width, &mut via);
                    complete &= known;
                    Some((c.wrapping_add(offset.wrapping_mul(elsize)), gcd(stride, step.wrapping_mul(elsize))))
                }
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => Some((c, stride)),
                OpCode::CPUI_INDIRECT if o.get_in(0) == Some(v) => Some((c, stride)),
                _ => None,
            };
            let (Some((nc, ns)), Some(out)) = (next, out) else { continue };
            if via.1 {
                loose.insert(out);
            }
            edges.push((v, out));
            match place.get(&out).copied() {
                None => {
                    place.insert(out, (nc, ns));
                    work.push(out);
                }
                Some((pc, ps)) => {
                    let merged = gcd(gcd(ps, ns), nc.wrapping_sub(pc));
                    if merged != ps {
                        place.insert(out, (pc, merged));
                        work.push(out);
                    }
                }
            }
        }
    }
    if !loose.is_empty() {
        edges.sort_unstable();
        let mut stack: Vec<VarnodeId> = loose.iter().copied().collect();
        while let Some(v) = stack.pop() {
            let at = edges.partition_point(|e| e.0 < v);
            for &(_, to) in edges[at..].iter().take_while(|e| e.0 == v) {
                if loose.insert(to) {
                    stack.push(to);
                }
            }
        }
    }
    // The arithmetic above counts addresses, and every reader counts bytes.
    let unit = accessed.unwrap_or_else(|| {
        data.get_arch().manage().get_default_data_space().map_or(1, |s| s.get_word_size())
    });
    let bytes = |(at, stride): (i64, i64)| {
        (AddrSpace::address_to_byte_int(at, unit), AddrSpace::address_to_byte_int(stride, unit))
    };
    let accesses = pointers
        .into_iter()
        .filter_map(|(op, ptr, value, store)| {
            let (at, stride) = bytes(place[&ptr]);
            let size = data.vbank().get(value)?.get_size();
            Some(Access { op, value, at, stride, size, store, loose: loose.contains(&ptr) })
        })
        .collect();
    Some((accesses, place.into_values().map(bytes).collect(), complete))
}

enum Member {
    Exact(Rc<Datatype>),
    Gap,
    Split,
}

/// The component of `ct` an access of `size` bytes at `off` lands on: exactly one
/// (nested) member, a hole in a structure, or anything else -- part of a member,
/// or several at once, which the split rules print piece by piece
/// (`v6._0_1_ = a4[1].field_0x0`).
fn member_at(ct: &Rc<Datatype>, off: i64, size: int4) -> Member {
    let composite = |t: &Datatype| {
        matches!(
            t.get_metatype(),
            type_metatype::TYPE_STRUCT
                | type_metatype::TYPE_ARRAY
                | type_metatype::TYPE_UNION
                | type_metatype::TYPE_PARTIALSTRUCT
                | type_metatype::TYPE_PARTIALUNION
        )
    };
    let mut t = Rc::clone(ct);
    let mut o = off;
    for _ in 0..16 {
        if o == 0 && t.get_size() == size && !composite(&t) {
            return Member::Exact(t);
        }
        match t.get_sub_type(o) {
            Ok((Some(sub), newoff)) if newoff >= 0 && newoff + size as i64 <= sub.get_size() as i64 => {
                t = sub;
                o = newoff;
            }
            Ok((None, _)) if t.get_metatype() == type_metatype::TYPE_STRUCT => return Member::Gap,
            _ => return Member::Split,
        }
    }
    Member::Split
}

/// Does what the caller does through a pointer disagree with the pointee a vote
/// `ct` would give it?  A non-character primitive, float or composite pointee is
/// checked.
///
/// A non-character primitive pointee refuses any constant stored through it
/// wider than itself: `SplitDatatype` reads such a pointer as an array of its
/// pointee, so an `unsigned char *` vote prints the field write
/// `*(long *)(a0 + 0x5c) = 0x100` as eight byte stores, and a buffer filled a
/// word at a time as one store per byte of each word.  A wider store of a
/// computed value prints as a cast and is allowed.  A character pointee is left
/// alone, because the byte stores it produces are what the string-copy idiom
/// prints as `builtin_strncpy`.  Every check refuses when there are too many
/// addresses to follow.
///
/// A composite pointee refuses an access or an address outside it
/// (`a0[0x33].field_0x4` for a caller that reads offset 0x19c of a callee's
/// partial `struct_N`), a pointer stepped or indexed by other than one whole
/// element (`a0 = &a0[4].field_0x8` for `a0 += 0x48` over a 16-byte structure,
/// `v18[-2].field_0x8` for 32-byte records), and an access that is not exactly
/// one member (an 8-byte copy over an `int` and a `float`, printed as four byte
/// pieces or split into two stores).  A pointer member loaded or stored there is
/// held to the same rule for its own pointee, two levels deep.  A float element
/// or member refuses a value the caller computes with as an integer, stores from
/// anything but a float, or hands on: the float-vote rule one level down, so
/// `u->l[0] = v + 1` through a union a callee reads as `double *` does not print
/// as `*a0 = (double)(a1 + 1)`.
fn pointee_refuses(data: &Funcdata, family: &[VarnodeId], ct: &Datatype, depth: u32) -> bool {
    let (pointee, base) = match ct.get_metatype() {
        type_metatype::TYPE_PTR => (ct.get_ptr_to(), 0),
        type_metatype::TYPE_PTRREL => (ct.get_rel_parent(), ct.get_byte_offset().unwrap_or(0) as i64),
        _ => return false,
    };
    let Some(pointee) = pointee else { return false };
    if matches!(
        pointee.get_metatype(),
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_BOOL | type_metatype::TYPE_PTR
    ) && !pointee.is_char_print()
    {
        let width = pointee.get_align_size() as i64;
        let family = with_sibling_loads(data, family);
        let Some((accesses, _, complete)) = accesses_through(data, &family) else { return true };
        if accesses.iter().any(|a| {
            a.store && a.size as i64 > width && data.vbank().get(a.value).is_some_and(|n| n.is_constant())
        }) {
            return true;
        }
        if width <= 1 || !complete {
            return false;
        }
        // The walk declined mixed address units, so one access suffices.
        let Some(op) = accesses.first().and_then(|a| data.obank().get(a.op)) else { return false };
        let unit = crate::kuna_structsynth::access_unit(data, op) as int4;
        let cursor = |a: &Access| a.size == unit && a.stride.rem_euclid(width) != 0;
        let grid = |a: &Access| if a.loose { gcd(a.stride, width) } else { width };
        // Reading a view one address at a time or copying into it does not
        // establish its element type. Require a mutable cursor, with no
        // whole-element access, before refusing the wider callee vote. A
        // scalar merge's unmodeled step cannot place a wide access off-grid.
        return accesses.iter().any(|a| !a.store && cursor(a))
            && accesses.iter().any(|a| a.store && cursor(a))
            && !accesses.iter().any(|a| {
                a.size > 0 && a.size as i64 % width == 0
                    && a.at.wrapping_add(base).rem_euclid(grid(a)) == 0
                    && (a.loose || a.stride.rem_euclid(width) == 0)
            });
    }
    let float = pointee.get_metatype() == type_metatype::TYPE_FLOAT;
    if !float
        && !matches!(
            pointee.get_metatype(),
            type_metatype::TYPE_STRUCT
                | type_metatype::TYPE_ARRAY
                | type_metatype::TYPE_UNION
                | type_metatype::TYPE_PARTIALSTRUCT
                | type_metatype::TYPE_PARTIALUNION
        )
    {
        return false;
    }
    let size = pointee.get_size() as i64;
    let family = with_sibling_loads(data, family);
    let Some((accesses, places, _)) = accesses_through(data, &family) else { return true };
    if size <= 0 {
        return !accesses.is_empty();
    }
    if !float
        && places.iter().any(|&(c, stride)| {
            if stride == 0 { !(0..=size).contains(&c.wrapping_add(base)) } else { stride.unsigned_abs() != size as u64 }
        })
    {
        return true;
    }
    let mut floats: Vec<(&Access, Rc<Datatype>)> = Vec::new();
    for a in &accesses {
        let at = a.at.wrapping_add(base);
        if a.stride % size != 0 || (!float && a.stride != 0 && a.stride.unsigned_abs() != size as u64) {
            return true;
        }
        let off = if float || a.stride != 0 { at.rem_euclid(size) } else { at };
        if off < 0 || off + a.size as i64 > size || crate::kuna_structheadless::reads_filler(data, ct, off, a.size) {
            return true;
        }
        match member_at(&pointee, off, a.size) {
            Member::Split if !a.store && crate::kuna_libcfit::tests_a_member(data, &pointee, off, a.size) => {}
            Member::Split => return true,
            Member::Gap => {}
            Member::Exact(t) if t.get_metatype() == type_metatype::TYPE_FLOAT => floats.push((a, t)),
            Member::Exact(t) if depth < 2 && t.get_metatype() == type_metatype::TYPE_PTR => {
                if !data.vbank().get(a.value).is_some_and(|n| n.is_constant())
                    && pointee_refuses(data, &value_family(data, a.value), &t, depth + 1)
                {
                    return true;
                }
            }
            Member::Exact(t)
                if !a.store
                    && crate::kuna_structheadless::types_a_pointer_as_a_word(data, ct, &t)
                    && accesses_through(data, &value_family(data, a.value)).is_some_and(|(acc, _, _)| !acc.is_empty()) =>
            {
                return true;
            }
            Member::Exact(_) => {}
        }
    }
    let own: crate::kuna_fasthash::FxHashSet<OpId> = floats.iter().map(|(a, _)| a.op).collect();
    floats.iter().any(|(a, t)| {
        if a.store && data.vbank().get(a.value).is_some_and(|n| n.is_constant()) {
            return !prints_exactly_as_a_float(data, a.value);
        }
        family_refuses(data, a.value, Reading::Member(&own), t)
    })
}

/// Does the RETURN `o` hand `node` back as anything but a float?  An undeclared
/// return type follows the value, so a float vote there retypes the function's
/// result for every caller -- unless the result travels in a float register.
fn returned_as_other_than_float(
    data: &Funcdata,
    o: &crate::op::PcodeOp,
    v: VarnodeId,
    node: &crate::varnode::Varnode,
) -> bool {
    if !(1..o.num_input()).any(|s| o.get_in(s) == Some(v)) {
        return false;
    }
    let proto = data.get_func_proto();
    if proto.is_output_locked() {
        return proto.get_output_type().and_then(|t| class_of(t)) != Some(Class::Float);
    }
    !in_a_float_register(proto.has_model().then(|| proto.model().output_list()).flatten(), node)
}

/// The input (`input`) or output resource list of the call `call`'s model.
fn call_model(data: &Funcdata, call: OpId, input: bool) -> Option<&crate::p4_calls::fspec::ParamListStandard> {
    let proto = data.get_call_specs(data.get_call_specs_index(call)?).proto();
    if !proto.has_model() {
        return None;
    }
    if input { proto.model().input_opt() } else { proto.model().output_list() }
}

/// Does `node` live in a register `list` assigns to floats?  A value a call reads
/// or produces there is a float to that call whatever its declaration says.
fn in_a_float_register(list: Option<&crate::p4_calls::fspec::ParamListStandard>, node: &crate::varnode::Varnode) -> bool {
    list.and_then(|l| l.find_entry(node.get_addr(), node.get_size(), true).map(|i| (l, i)))
        .is_some_and(|(l, i)| l.get_entry()[i].get_type() == crate::dtype::type_class::TYPECLASS_FLOAT)
}

/// Does the call `call` read its argument `slot` as a float: a declared
/// parameter of one, or the type the callee's own decompile stated for it?
pub(crate) fn reads_a_float(data: &Funcdata, call: OpId, slot: int4) -> bool {
    printed_reader_class(data, call, slot) == Some(Class::Float)
}

/// The class of the parameter a listing prints at argument `slot` of the call
/// `call`: the declared parameter's when it is type-locked, else the type the
/// callee's own decompile stated or recovered for its parameter at that
/// position, wherever the caller's recovery put the argument.  Raw bytes print
/// as an unsigned integer.  Asked where a mismatch would print a conversion,
/// not to vote.
fn printed_reader_class(data: &Funcdata, call: OpId, slot: int4) -> Option<Class> {
    let printed = |t: &Datatype| {
        class_of(t).or((t.get_metatype() == type_metatype::TYPE_UNKNOWN).then_some(Class::Integer))
    };
    let fc = data.get_call_specs(data.get_call_specs_index(call)?);
    if let Some(param) = fc.proto().get_param(slot - 1).filter(|p| p.is_type_locked()) {
        return param.get_type().and_then(|t| printed(t));
    }
    let index = (slot - 1) as usize;
    let entry = fc.get_entry_address();
    if let Some(class) = data.kuna_protoorder_types(entry).and_then(|s| s.inputs.get(index).and_then(|(_, _, t)| printed(t))) {
        return Some(class);
    }
    let key = (entry.get_space()?.get_index(), entry.get_offset());
    data.kuna_callee_param_float(key, index).map(|f| if f { Class::Float } else { Class::Integer })
}

/// The width of the float the call `call` reads at argument `slot`: a declared
/// parameter's, or the type the callee's own decompile stated for its parameter
/// at that position.  `None` where neither is a float, or no width is known.
pub(crate) fn float_read_width(data: &Funcdata, call: OpId, slot: int4) -> Option<int4> {
    let float = |t: &Datatype| (t.get_metatype() == type_metatype::TYPE_FLOAT).then(|| t.get_size());
    let fc = data.get_call_specs(data.get_call_specs_index(call)?);
    if let Some(param) = fc.proto().get_param(slot - 1).filter(|p| p.is_type_locked()) {
        return param.get_type().and_then(|t| float(t));
    }
    let index = (slot - 1) as usize;
    data.kuna_protoorder_types(fc.get_entry_address())
        .and_then(|s| s.inputs.get(index).and_then(|(_, _, t)| float(t)))
}

/// Does the call `call` read its argument `slot` as an integer or a pointer, by
/// its declaration or the type the callee's own decompile stated?
pub(crate) fn reads_other_than_a_float(data: &Funcdata, call: OpId, slot: int4) -> bool {
    matches!(printed_reader_class(data, call, slot), Some(Class::Integer | Class::Pointer))
}

/// Does the function move an integer through the pointer the LOAD `load` reads
/// through, at the load's width, anywhere but that load?  A float vote on the
/// loaded value types the pointer, and every such access with it: `fld(p)`
/// that writes `p[1] = p[0] + 1` and returns `*(float *)p` in `s0` printed
/// `a0[1] = (float)((int)*a0 + 1)`.  `true` when the accesses are too many to
/// follow.
pub(crate) fn moves_integers_beside(data: &Funcdata, load: OpId, size: int4) -> bool {
    let Some(mut base) = data.obank().get(load).and_then(|o| o.get_in(1)) else { return false };
    for _ in 0..8 {
        let Some(o) = data.vbank().get(base).and_then(|n| n.get_def()).and_then(|d| data.obank().get(d)) else { break };
        match o.code() {
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_PTRADD | OpCode::CPUI_COPY | OpCode::CPUI_CAST => {
                let Some(b) = o.get_in(0) else { break };
                base = b;
            }
            _ => break,
        }
    }
    let Some((accesses, _, _)) = accesses_through(data, &value_family(data, base)) else { return true };
    accesses.iter().filter(|a| a.op != load && a.size == size).any(|a| carries_an_integer(data, a.value))
}

/// Is the value `vn` an integer to the function: computed by or read by an
/// integer op, handed to or produced by a call as one, or a constant other than
/// zero?
fn carries_an_integer(data: &Funcdata, vn: VarnodeId) -> bool {
    value_family(data, vn).into_iter().any(|v| {
        let Some(node) = data.vbank().get(v) else { return false };
        if node.is_constant() {
            return node.get_offset() != 0;
        }
        let defined = node.get_def().and_then(|d| data.obank().get(d).map(|o| (d, o))).is_some_and(|(d, o)| match o.code() {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => writer_class(data, d) == Some(Class::Integer),
            code => produced_class(code) == Some(Class::Integer) || integer_but_pointer_neutral(code),
        });
        defined
            || node.descend_iter().any(|r| {
                data.obank().get(r).is_some_and(|o| match o.code() {
                    OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                        (1..o.num_input()).any(|s| o.get_in(s) == Some(v) && reader_class(data, r, s) == Some(Class::Integer))
                    }
                    code => read_class(code) == Some(Class::Integer) || integer_but_pointer_neutral(code),
                })
            })
    })
}

/// The class a call reads its argument `slot` as: the declared parameter's when
/// the parameter is type-locked, else the type a callee stated for it.
fn reader_class(data: &Funcdata, call: OpId, slot: int4) -> Option<Class> {
    let fc = data.get_call_specs(data.get_call_specs_index(call)?);
    if let Some(param) = fc.proto().get_param(slot - 1) {
        if param.is_type_locked() {
            return param.get_type().and_then(|t| class_of(t));
        }
    }
    stated_argument_type(data, fc, slot).and_then(|t| class_of(t))
}

/// The class of the string field the PIECE (or zero extension) `piece` reads
/// `word` as, when it builds a Go string argument.
fn string_word_class(data: &Funcdata, piece: OpId, word: VarnodeId) -> Option<Class> {
    crate::kuna_gostringtypes::string_word_type(data, piece, word).and_then(|t| class_of(&t))
}

/// The class a call reads its argument `slot` as, when the parameter is declared.
fn declared_reader_class(data: &Funcdata, call: OpId, slot: int4) -> Option<Class> {
    let fc = data.get_call_specs(data.get_call_specs_index(call)?);
    let param = fc.proto().get_param(slot - 1)?;
    if !param.is_type_locked() {
        return None;
    }
    param.get_type().and_then(|t| class_of(t))
}

/// The class a call's result is declared as, when its output is locked.
fn writer_class(data: &Funcdata, call: OpId) -> Option<Class> {
    let proto = data.get_call_specs(data.get_call_specs_index(call)?).proto();
    if !proto.is_output_locked() {
        return None;
    }
    proto.get_output_type().and_then(|t| class_of(t))
}

fn produced_class(code: OpCode) -> Option<Class> {
    use OpCode::*;
    match code {
        CPUI_FLOAT_ADD | CPUI_FLOAT_SUB | CPUI_FLOAT_MULT | CPUI_FLOAT_DIV | CPUI_FLOAT_NEG
        | CPUI_FLOAT_ABS | CPUI_FLOAT_SQRT | CPUI_FLOAT_INT2FLOAT | CPUI_FLOAT_FLOAT2FLOAT
        | CPUI_FLOAT_CEIL | CPUI_FLOAT_FLOOR | CPUI_FLOAT_ROUND => Some(Class::Float),
        CPUI_INT_MULT | CPUI_INT_DIV | CPUI_INT_SDIV | CPUI_INT_REM | CPUI_INT_SREM | CPUI_INT_AND
        | CPUI_INT_OR | CPUI_INT_XOR | CPUI_INT_LEFT | CPUI_INT_RIGHT | CPUI_INT_SRIGHT
        | CPUI_INT_2COMP | CPUI_INT_NEGATE | CPUI_FLOAT_TRUNC => Some(Class::Integer),
        _ => None,
    }
}

/// Integer ops a pointer also meets -- it is added to, subtracted, compared,
/// extended, truncated and pieced together -- so they say nothing against a
/// pointer vote.  A float passed in a general register that meets one is a bit
/// pattern the caller computes with, and a float vote would print that as a value
/// conversion: `(int)v1 + 3`, or `(short)((unsigned int)v1 >> 0x10)` for a
/// halfword taken out of the bits.
fn integer_but_pointer_neutral(code: OpCode) -> bool {
    use OpCode::*;
    matches!(
        code,
        CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_ZEXT | CPUI_INT_SEXT | CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL
            | CPUI_INT_LESS | CPUI_INT_SLESS | CPUI_INT_LESSEQUAL | CPUI_INT_SLESSEQUAL | CPUI_INT_CARRY
            | CPUI_INT_SCARRY | CPUI_INT_SBORROW | CPUI_POPCOUNT | CPUI_LZCOUNT | CPUI_SUBPIECE | CPUI_PIECE
    )
}

fn read_class(code: OpCode) -> Option<Class> {
    use OpCode::*;
    match code {
        CPUI_FLOAT_ADD | CPUI_FLOAT_SUB | CPUI_FLOAT_MULT | CPUI_FLOAT_DIV | CPUI_FLOAT_NEG
        | CPUI_FLOAT_ABS | CPUI_FLOAT_SQRT | CPUI_FLOAT_FLOAT2FLOAT | CPUI_FLOAT_CEIL
        | CPUI_FLOAT_FLOOR | CPUI_FLOAT_ROUND | CPUI_FLOAT_EQUAL | CPUI_FLOAT_NOTEQUAL
        | CPUI_FLOAT_LESS | CPUI_FLOAT_LESSEQUAL | CPUI_FLOAT_NAN | CPUI_FLOAT_TRUNC => {
            Some(Class::Float)
        }
        CPUI_INT_MULT | CPUI_INT_DIV | CPUI_INT_SDIV | CPUI_INT_REM | CPUI_INT_SREM | CPUI_INT_AND
        | CPUI_INT_OR | CPUI_INT_XOR | CPUI_INT_LEFT | CPUI_INT_RIGHT | CPUI_INT_SRIGHT
        | CPUI_INT_2COMP | CPUI_INT_NEGATE | CPUI_FLOAT_INT2FLOAT => Some(Class::Integer),
        _ => None,
    }
}

/// Why a recovered prototype was not parked.
///
/// Every variant is a class of evidence that is weaker than what a locked
/// prototype claims; the driver reports the tally so a run can be audited
/// without re-deriving it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decline {
    /// The function's decompile failed: there is no recovered prototype at all.
    DecompileError,
    /// The recovered prototype has no parameter store (the `setScope` boundary),
    /// so nothing was recovered to state.
    NoRecovery,
    /// No parameters and no return value to state: the prototype says nothing
    /// a caller does not already assume. Where a list decides which registers a call
    /// passes (`positional="all"`), the empty one of a whole body is stated.
    VoidVoid,
    /// The recovered prototype carries a `...`.
    ///
    /// This is NOT the whole variadic rule, and must not be presented as one.
    /// `FuncProto::is_dotdotdot` is set from a DECLARED signature, which
    /// [`Decline::Declared`] rejects one branch earlier, and on an x86-64
    /// System V image from a register-save prologue `varargsave` folded
    /// ([`crate::kuna_varargsave`]); such a prototype is declined here, so its
    /// callers recover their own arguments.  A variadic whose prologue stays in
    /// its body is answered by [`Decline::UnderRecovered`], which reads that
    /// prologue in the callee's own body.
    Variadic,
    /// Model selection did not settle on a known prototype model, so the storage
    /// the parked types would be re-bound to is itself a guess.
    ModelUnknown,
    /// A hidden return pointer or an indirect-storage parameter: the pieces
    /// vocabulary drops hidden parameters, so the slot numbering the storage
    /// carry depends on would not survive the round trip.
    HiddenParam,
    /// A parameter recovered with no data-type.
    UntypedParam,
    /// A parameter whose recovered storage is not a real address.
    InvalidStorage,
    /// The recovered parameters are not where the calling convention would put
    /// those types.  A parked prototype is re-bound from the model
    /// (`set_pieces` -> `update_all_types` -> `assign_parameter_storage`), so
    /// such a prototype cannot be stated faithfully -- and the population is
    /// dominated by one artifact: a variadic register-save prologue reads every
    /// argument register there is, so recovery reports fourteen parameters for a
    /// two-argument function and a lock would promote fourteen live-in registers
    /// to each caller's OWN parameter list.
    NonCanonicalStorage,
    /// The model could not assign storage to the recovered types at all.
    StorageUnderivable,
    /// A prototype is already declared for this function -- a `--assert
    /// prototype`, a libc/`libctypes` table entry, a DWARF (`cppproto`) or
    /// demangled (`cppsig`) signature.  A declared fact outranks a recovered
    /// one, always.
    Declared,
    /// The function is in a call-graph cycle with more than one member, or calls
    /// itself: "callees first" has no meaning inside a cycle.  `types` and
    /// `lock` state nothing there; `cycles` states the types and the driver
    /// orders the cycle ([`ProtoOrderMode::Cycles`]).
    Scc,
    /// The callee's own body PROVABLY reads the argument register that would
    /// hold its next parameter, so its recovered list is short of what the
    /// function really consumes ([`under_recovered`]).  This is the rule that
    /// catches what [`Decline::Variadic`] cannot: a SysV variadic's
    /// register-save prologue reads every argument register there is, and a
    /// forwarding thunk (`jmp *(%rdi)`) passes them through without ever
    /// naming them, and NEITHER carries a declared `...` for
    /// `FuncProto::is_dotdotdot` to report.
    UnderRecovered,
    /// The recovered list ends on the LAST argument register the calling
    /// convention has, so the next argument would arrive on the stack -- the one
    /// place [`under_recovered`] cannot look, and the exact shape a variadic's
    /// register-save prologue leaves behind ([`ends_at_the_register_boundary`]).
    RegisterFileFull,
}

impl Decline {
    /// The token the driver's trace and the feature docs use.
    pub fn as_str(self) -> &'static str {
        match self {
            Decline::DecompileError => "decompile-error",
            Decline::NoRecovery => "no-recovery",
            Decline::VoidVoid => "void-void",
            Decline::Variadic => "variadic",
            Decline::ModelUnknown => "model-unknown",
            Decline::HiddenParam => "hidden-param",
            Decline::UntypedParam => "untyped-param",
            Decline::InvalidStorage => "invalid-storage",
            Decline::NonCanonicalStorage => "non-canonical-storage",
            Decline::StorageUnderivable => "storage-underivable",
            Decline::Declared => "declared",
            Decline::Scc => "scc",
            Decline::UnderRecovered => "under-recovered",
            Decline::RegisterFileFull => "register-file-full",
        }
    }
}

/// A recovered prototype that passed the policy, ready to park.
#[derive(Debug, Clone)]
pub struct Recovered {
    /// The pieces to park.
    pub pieces: PrototypePieces,
    /// How many trailing parameters [`trim_unjustified_tail`] removed before parking.
    pub trimmed: usize,
}

/// Does the list of a callee decide which registers a call passes?
fn positional(proto: &FuncProto) -> bool {
    proto.has_model() && crate::p4_calls::kuna_sharedslots::half_width(proto.model()).is_some()
}

/// Convert a function's recovered prototype into the pieces a caller's
/// `ActionDefaultParams` reads back, or say why it must not be stated.
///
/// The types are the point, but the STORAGE is what decides whether the round
/// trip is faithful at all: `seed_locked_from_pieces` -> `set_pieces` ->
/// `update_all_types` re-derives each parameter's storage from the model, so a
/// callee whose recovered parameters are not where the convention puts those
/// types -- a skipped register, a parameter recovered on the stack while an
/// argument register is free -- would be silently re-bound to different storage
/// at every call site.  The recovered storage is returned alongside the pieces
/// so [`park_recovered`] can compare it with [`model_storage`] and decline the
/// mismatch ([`Decline::NonCanonicalStorage`]).
///
/// Parameter NAMES are carried as recovered (`a0`, `a1` on a stripped image).
///
/// A recovered VOID return is not stated: `set_pieces` output-locks whatever the
/// pieces name, and a locked void output removes the call's result at every
/// site, so a caller reading the return register would read a value nothing
/// writes.  The parked list is a FLOOR (an open tail, [`parked_tail`]): a closed
/// list skips `init_active_input` for the locked call spec
/// and deletes every argument past the parked ones, while a variable tail keeps
/// the caller's own recovery on (`coreaction_protos.rs`, `if !inputlocked ||
/// varargs`).
pub fn recovered_pieces(
    proto: &FuncProto,
    name: &str,
) -> Result<(PrototypePieces, Vec<(Address, int4)>), Decline> {
    if !proto.has_store() {
        return Err(Decline::NoRecovery);
    }
    if proto.is_dotdotdot() {
        return Err(Decline::Variadic);
    }
    if !proto.has_model() || proto.is_model_unknown() {
        return Err(Decline::ModelUnknown);
    }
    let nparams = proto.num_params();
    let outtype = proto.get_output_type().cloned();
    let out_is_void = outtype.as_ref().is_none_or(|t| t.get_metatype() == crate::dtype::type_metatype::TYPE_VOID);
    if nparams == 0 && out_is_void && !positional(proto) {
        return Err(Decline::VoidVoid);
    }
    let outtype = if out_is_void { None } else { outtype };
    let mut pieces = PrototypePieces {
        name: name.to_string(),
        outtype,
        intypes: Vec::new(),
        innames: Vec::new(),
        first_var_arg_slot: PrototypePieces::RECOVERED_INPUT_TAIL,
        output_storage: None,
        input_storage: Vec::new(),
        kuna_library_names: None,
        kuna_library_table: false,
        void_prototype_source: None,
    };
    let mut storage: Vec<(Address, int4)> = Vec::new();
    for i in 0..nparams {
        let Some(param) = proto.get_param(i) else {
            return Err(Decline::NoRecovery);
        };
        if param.is_hidden_return() || param.is_indirect_storage() || param.is_this_pointer() {
            return Err(Decline::HiddenParam);
        }
        let Some(ct) = param.get_type() else {
            return Err(Decline::UntypedParam);
        };
        let addr = param.get_address();
        if addr.is_invalid() || param.get_size() <= 0 {
            return Err(Decline::InvalidStorage);
        }
        pieces.intypes.push(Rc::clone(ct));
        let pname = param.get_name();
        pieces.innames.push(if pname.is_empty() { format!("a{i}") } else { pname.to_string() });
        storage.push((addr, param.get_size()));
    }
    Ok((pieces, storage))
}

/// The storage the prototype model would assign to `pieces`' types, or `None`
/// when the assignment cannot be derived (no default model, no type factory, or
/// an un-ported storage boundary).
///
/// This is the same seam a caller takes: `ActionDefaultParams` builds the
/// callee's `FuncProto` with `seed_locked_from_pieces`, and that is what decides
/// where each parked type lands.
pub fn model_storage(pieces: &PrototypePieces, arch: &Architecture) -> Option<Vec<(Address, int4)>> {
    let dfp = crate::kuna_typedcallabi::undeclared_model_for(arch, pieces)
        .or_else(|| arch.default_fp().cloned())?;
    let void_ty = arch.types().get_type_void().ok()?;
    let mut fp = FuncProto::new();
    let types_only = PrototypePieces {
        input_storage: Vec::new(),
        output_storage: None,
        ..pieces.clone()
    };
    fp.seed_locked_from_pieces(&types_only, dfp, void_ty, arch.types(), arch.manage()).ok()?;
    let n = fp.num_params();
    if n != pieces.intypes.len() as int4 {
        return None;
    }
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        let param = fp.get_param(i)?;
        out.push((param.get_address(), param.get_size()));
    }
    Some(out)
}

/// Where the calling convention returns a value of type `returned`.
pub(crate) fn model_return(returned: &Rc<Datatype>, arch: &Architecture) -> Option<(Address, int4)> {
    let pieces = PrototypePieces { outtype: Some(Rc::clone(returned)), first_var_arg_slot: -1, ..Default::default() };
    let mut fp = FuncProto::new();
    let void_ty = arch.types().get_type_void().ok()?;
    fp.seed_locked_from_pieces(&pieces, arch.default_fp()?.clone(), void_ty, arch.types(), arch.manage()).ok()?;
    let out = fp.get_output();
    (!out.is_indirect_storage() && !out.get_address().is_invalid()).then(|| (out.get_address(), out.get_size()))
}

/// The callee-body entry-liveness summary for `entry`, cached on the
/// `Architecture` for the whole run.
///
/// The same probe `calleedeadarg`/`calleearitylive` take
/// ([`crate::kuna_calleedeadarg::probe_callee_entry_dead`]) and the same cache,
/// so a body decoded for one of them is not decoded again here.  It answers one
/// question per register range, one-sidedly: does every path from the entry
/// write these bytes before reading them (`proves_dead`), or does some path read
/// them first (`proves_read`)?  Everything it cannot see answers `false` to
/// both, which makes both rules below decline to act rather than guess.
fn entry_facts(
    arch: &mut Architecture,
    entry: &Address,
) -> Option<Rc<crate::kuna_calleedeadarg::CalleeEntryDead>> {
    let reg_idx = arch.manage().get_space_by_name("register").map(|s| s.get_index())?;
    if reg_idx < 0 {
        return None;
    }
    crate::kuna_calleedeadarg::probe_cached(arch, entry, reg_idx)
}

/// Where the model would put ONE more parameter past the ones in `pieces` --
/// the storage the callee's next argument would arrive in.
///
/// Asked of the model rather than of an architecture table, so the answer is
/// whatever the program's own calling convention says (`rsi` after `rdi` on
/// SysV, `w1` after `w0` on AArch64, a stack slot once the register file runs
/// out).
fn next_slot_storage(pieces: &PrototypePieces, arch: &Architecture) -> Option<(Address, int4)> {
    let ptr = arch.types().get_base(arch.types().get_size_of_pointer(), type_metatype::TYPE_UINT).ok()?;
    let mut probe = pieces.clone();
    probe.intypes.push(ptr);
    probe.innames.push("next".to_string());
    probe.first_var_arg_slot = -1;
    model_storage(&probe, arch)?.pop()
}

/// Drop the trailing parameters the callee's own body does not prove it
/// consumes.
///
/// Recovery over-counts at the END of an argument list far more often than it
/// under-counts: an argument register an earlier call left live, or one a
/// nested call reads without the body ever writing it, looks exactly like a
/// parameter, so `save_cwd(struct saved_cwd *)` -- one parameter in the
/// DWARF -- is recovered with three.  Stating that list makes every caller
/// materialise the two extra slots, and materialising a slot is not free at the
/// caller: the fabricated register reads join the caller's own dataflow and can
/// take a register away from an EARLIER, ordinary call in the same body.
///
/// So the tail carries the burden of proof, not the other way round.  A
/// trailing parameter is stated only when the callee's body reads the register
/// it would arrive in before writing it, for a value that can reach something
/// ([`CalleeEntryDead::proves_input`] -- the register-zeroing idiom `xor
/// esi,esi` is not a use).  Everything else is dropped, including a parameter
/// the body neither reads nor writes, and a parameter on the stack, which the
/// entry walk cannot speak about at all.
///
/// Dropping a real parameter is the cheap direction here and only because the
/// parked list is a FLOOR ([`parked_tail`]): the caller still recovers
/// whatever it passes past the stated prefix, so an under-stated tail costs a
/// type on that slot, while an over-stated one fabricates an argument.  Only
/// the tail is trimmed: removing an interior parameter would leave a hole the
/// convention re-packs, silently re-binding every later type.
///
/// A walk that did not cover every path (`!is_complete`) is no evidence in
/// either direction, so nothing is trimmed and the recovered list stands or
/// falls on the rest of the policy.
///
/// Returns how many were dropped.
fn trim_unjustified_tail(
    pieces: &mut PrototypePieces,
    storage: &mut Vec<(Address, int4)>,
    facts: &crate::kuna_calleedeadarg::CalleeEntryDead,
) -> usize {
    if !facts.is_complete() {
        return 0;
    }
    let mut dropped = 0usize;
    while let Some((addr, size)) = storage.last().cloned() {
        if facts.proves_input(&addr, size) {
            break;
        }
        storage.pop();
        pieces.intypes.pop();
        pieces.innames.pop();
        dropped += 1;
    }
    dropped
}

/// Does the callee's own body prove its recovered list is SHORT -- that it reads
/// the register its next argument would arrive in?
///
/// This is the guard `Decline::Variadic` cannot be: `FuncProto::is_dotdotdot`
/// is set only from a DECLARED signature, which never reaches the policy at
/// all ([`Decline::Declared`] fires first), or from a prologue `varargsave`
/// folded, so a stripped variadic whose prologue stays in its body never
/// carries it.  A body-level read of the next argument
/// register is the shape that CAN, and it is what both dangerous populations
/// look like from the outside: a SysV variadic's register-save prologue
/// (`test al,al; movaps %xmm0,0x50(%rsp); ...`) reads every argument register
/// there is, and a forwarding thunk (`mov 0x50(%rdi),%rax; jmp *%rax`) reads
/// the ones it passes through without writing any of them.  Both recover a
/// short list; stating it would type the wrong slots.
fn under_recovered(
    next: Option<(Address, int4)>,
    facts: &crate::kuna_calleedeadarg::CalleeEntryDead,
) -> bool {
    slot_is_read(next, facts)
}

/// Does the recovered list end exactly where the calling convention runs out of
/// argument registers?
///
/// This is the hole [`under_recovered`] cannot cover.  That rule asks the
/// callee's body whether it reads the register its NEXT argument would arrive
/// in; once the recovered list fills the register file, the next argument
/// arrives on the stack, at an offset the entry walk cannot speak about, so the
/// question comes back `false` for a variadic and for a real N-argument function
/// alike.  The answer is not evidence -- it is the absence of a witness.
///
/// And the population sitting on that boundary is not neutral.  A SysV variadic
/// that calls `va_start` opens with the register-save prologue -- `mov
/// %rsi,0x28(%rsp) ... mov %r9,0x48(%rsp); test %al,%al; movaps %xmm0,...` --
/// which READS every argument register the convention has, so recovery reports
/// exactly six parameters for `xlog(const char *fmt, ...)`; AAPCS builds the
/// same list with `push {r0-r3}` and reports exactly four.  Stating that list
/// gives every caller five (or three) fabricated arguments that the machine code
/// at the call site never writes.
///
/// So a list that saturates the register file is declined.  The cost is the
/// genuine six-integer-argument function on SysV and the genuine four-argument
/// one on AAPCS, which lose their types at their call sites -- the option's OFF
/// behaviour, not a wrong answer.
///
/// The test is asked of the MODEL, not of an architecture table, and it is
/// two-sided on purpose: the last recovered parameter must itself be in a
/// register and the next slot must not.  A convention that passes everything on
/// the stack (i386 `cdecl`) never has the last parameter in a register, so it
/// never trips this at all.  A storage the model cannot name says nothing, in
/// either position.
fn ends_at_the_register_boundary(
    last: Option<&(Address, int4)>,
    next: Option<(Address, int4)>,
) -> bool {
    let (Some((last, _)), Some((next, _))) = (last, next) else {
        return false;
    };
    crate::kuna_calleearitybody::is_register(last)
        && !crate::kuna_calleearitybody::is_register(&next)
}

/// The decision [`under_recovered`] makes once the next slot's storage is
/// known: a storage the model cannot name says nothing.
fn slot_is_read(
    next: Option<(Address, int4)>,
    facts: &crate::kuna_calleedeadarg::CalleeEntryDead,
) -> bool {
    match next {
        Some((addr, size)) => facts.proves_read(&addr, size),
        None => false,
    }
}

/// Park the function's recovered prototype on its own `FunctionSymbol`, so the
/// callers decompiled after it read it through `ActionDefaultParams`.
///
/// Declines where a prototype is already declared for this entry: a
/// `--assert prototype`, a libc/`libctypes` signature, a DWARF or demangled one
/// are all parked in the same slot, and every one of them is a stated fact that
/// outranks a recovered guess.
///
/// The parked list always leaves room for more inputs after its fixed prefix, because
/// a closed list is answered entirely from the parked parameters and truncates
/// every call that passes more.  Closing it where the entry walk decoded the
/// callee's whole body (every path ending at a `RETURN`, so "no other argument
/// register is read" is a statement about the body and not about its first few
/// instructions) was measured and is a null result: over twenty-two binaries it
/// left the fabricated-parameter counters untouched (785 functions gaining
/// `variables[]` arg rows either way) and deleted nineteen more arguments.  The
/// callees that fabricate are the ones that call something, which is exactly
/// where that walk stops.
pub fn park_recovered(
    arch: &mut Architecture,
    entry: &Address,
    name: &str,
    data: &crate::funcdata::Funcdata,
    proto: &FuncProto,
    mode: ProtoOrderMode,
) -> Result<Recovered, Decline> {
    if arch.symboltab.function_proto_pieces_across_scopes(entry).is_some() {
        return Err(Decline::Declared);
    }
    let (mut pieces, mut storage) = match recovered_pieces(proto, name) {
        Ok(found) => found,
        // The compiler of TASKING C refuses a call with an argument that the definition lacks.
        Err(Decline::VoidVoid) if arch.tasking_c && mode.states_types_only() => {
            (PrototypePieces { name: name.to_string(), ..PrototypePieces::default() }, Vec::new())
        }
        Err(why) => {
            if matches!(why, Decline::Variadic) && mode.states_types_only() {
                state_variadic(arch, entry, data, proto);
            }
            return Err(declined(arch, entry, mode, why));
        }
    };
    if mode.states_types_only() {
        // A body cut short proves nothing by what it does not show: the callee
        // states its list, and no call is bound by it.
        // Where a list decides which positional slots a call passes, a body that
        // stops at an instruction without semantics hides reads just the same.
        let positional = arch.default_fp().and_then(|model| crate::p4_calls::kuna_sharedslots::half_width(model)).is_some();
        let cut_short = crate::kuna_entryreads::cut_short(data)
            || (positional && crate::kuna_entryreads::stopped_unread(data));
        let binds = arch.pass_through && !cut_short;
        // What a function without parameters calls through a pointer can take registers
        // that it leaves alone. One that never returns takes what its callers place
        // (`kuna_terminalargs`).
        let returns = data.obank().iter_code(OpCode::CPUI_RETURN).filter_map(|id| data.obank().get(id))
            .any(|op| !op.is_dead() && op.get_halt_type() == 0);
        let says_nothing_taken = binds
            && positional
            && returns
            && data.call_specs().iter().all(|fc| !fc.get_entry_address().is_invalid());
        let spilled = if binds {
            crate::p4_calls::kuna_passthrough::spilled_inputs(data, &storage)
        } else {
            Vec::new()
        };
        let live = binds.then(|| crate::kuna_entryreads::live_inputs(data));
        let used = if binds { crate::kuna_entryreads::used_inputs(data) } else { Vec::new() };
        let arity_sound = arch.pass_through
            && !crate::p4_calls::kuna_passthrough::states_save_area(proto, storage.iter().map(|(a, n)| (a, *n)), &spilled)
            && arity_claim_sound(arch, entry, &pieces, &storage);
        // Only a PLT stub bound to this definition reads the two proofs, which walk
        // the body and its callees; a definition it is not bound to needs only to
        // say that a tail call to it reads no stack argument of its caller's.
        let bound = arch.pass_through && crate::kuna_gottailcall::has_stub(arch, entry);
        let no_stack_argument = arch.pass_through
            && !arch.plt_local.is_empty()
            && crate::kuna_gottailcall::reads_no_stack_argument(arch, data, proto);
        let takes_nothing =
            bound && storage.is_empty() && crate::kuna_gottailcall::takes_nothing(arch, entry, data, proto);
        let takes_nothing_else = bound
            && arity_sound
            && no_stack_argument
            && !storage.is_empty()
            && crate::kuna_gottailcall::takes_nothing_else(arch, entry, data, proto, &storage);
        let output = if arch.pass_through { recovered_output(proto, data) } else { None };
        let result = if arch.pass_through { recovered_result(proto) } else { None };
        let vararg_tail = if arch.pass_through {
            crate::kuna_varargtail::vararg_tail_inputs(data, &storage)
        } else {
            Vec::new()
        };
        let (reads, passes) = match data.kuna_entry_reads() {
            Some(r) if arch.pass_through => {
                let finals = crate::kuna_entryreads::final_forwards(data);
                crate::kuna_entryreads::reads_through(r, &finals, |c, a, s| {
                    crate::kuna_entryreads::callee_takes(data, c, a, s, true)
                })
            }
            _ => (Vec::new(), Vec::new()),
        };
        let priors = data.kuna_headless_priors().to_vec();
        let made = storage
            .iter()
            .zip(pieces.intypes.iter())
            .map(|((addr, size), ct)| {
                data.vbank().find_input(*size, addr).is_some_and(|vn| crate::kuna_ptrptr::introduced(data, vn, ct))
            })
            .collect();
        let stated = Stated {
            priors,
            made,
            arity_sound,
            takes_nothing,
            takes_nothing_else,
            no_stack_argument,
            output,
            result,
            vararg_tail,
            reads,
            passes,
            spilled,
            live,
            used,
            says_nothing_taken,
            returning_leaf: binds && data.get_arch().private_registers && data.num_calls() == 0 && returns,
            cut_short,
        };
        return state_recovered_types(arch, entry, proto, pieces, storage, stated).map_err(|why| declined(arch, entry, mode, why));
    }
    let mut trimmed = 0usize;
    if let Some(facts) = entry_facts(arch, entry) {
        trimmed = trim_unjustified_tail(&mut pieces, &mut storage, &facts);
        let next = next_slot_storage(&pieces, arch);
        if under_recovered(next.clone(), &facts) {
            return Err(Decline::UnderRecovered);
        }
        if ends_at_the_register_boundary(storage.last(), next) {
            return Err(Decline::RegisterFileFull);
        }
    }
    if pieces.intypes.is_empty() && pieces.outtype.is_none() {
        return Err(Decline::VoidVoid);
    }
    pieces.first_var_arg_slot = parked_tail(arch, &pieces);
    match model_storage(&pieces, arch) {
        None => return Err(Decline::StorageUnderivable),
        Some(model) if model != storage => return Err(Decline::NonCanonicalStorage),
        Some(_) => {}
    }
    pieces.output_storage = crate::kuna_vfpvariadic::parked_output(data.get_arch(), &pieces);
    arch.set_function_prototype_pieces_at(entry, pieces.clone());
    Ok(Recovered { pieces, trimmed })
}

/// The open tail a parked list states.  A MIPS model whose variadic rules
/// move a fixed parameter of the list (O64 passes every float of a variadic
/// call in the GPRs) parks it as [`PrototypePieces::RECOVERED_INPUT_TAIL`],
/// which keeps the prefix in the fixed-argument storage it was recovered in.
/// Every other list starts a variadic tail past the recovered parameters.
fn parked_tail(arch: &Architecture, pieces: &PrototypePieces) -> int4 {
    let variadic = PrototypePieces { first_var_arg_slot: pieces.intypes.len() as int4, ..pieces.clone() };
    let fixed = PrototypePieces { first_var_arg_slot: PrototypePieces::RECOVERED_INPUT_TAIL, ..pieces.clone() };
    if arch.archid.starts_with("MIPS:") && model_storage(&variadic, arch) != model_storage(&fixed, arch) {
        fixed.first_var_arg_slot
    } else {
        variadic.first_var_arg_slot
    }
}

/// (kuna `callbacktype`) Does the body of `entry` read the argument register
/// ONE PAST a declared parameter list before writing it?
///
/// The same one-sided entry walk [`arity_claim_sound`] takes, asked of a list
/// the program declared rather than one recovery built: a body that consumes a
/// register the declaration does not pass is not the function that declaration
/// describes, and locking it there would drop a live argument. A walk that
/// cannot see the body answers `false`, so the declaration stands on the rest
/// of the policy.
pub fn reads_past_the_list(
    arch: &mut Architecture,
    entry: &Address,
    pieces: &PrototypePieces,
    storage: &[(Address, int4)],
) -> bool {
    if !storage.iter().all(|(a, _)| crate::kuna_calleearitybody::is_register(a)) {
        return false;
    }
    let Some(next) = next_slot_storage(pieces, arch) else { return false };
    let Some(facts) = entry_facts(arch, entry) else { return false };
    facts.proves_input(&next.0, next.1)
}

/// Would [`park_recovered`]'s locking branch accept `storage` as a statement of
/// the callee's arity?
///
/// The three declines that answer for the list as a whole, and between them
/// for a variadic's register-save prologue however much of it recovery kept: a
/// body that reads the register the next parameter would arrive in
/// ([`Decline::UnderRecovered`] -- gnulib `rpl_fcntl(int,int,...)` recovers
/// `(int,int,unsigned long)` and then saves `rcx`, `r8` and `r9` too), a list
/// ending on the last argument register the convention has
/// ([`Decline::RegisterFileFull`]), and a list the model would put elsewhere
/// ([`Decline::NonCanonicalStorage`]). A list that already reaches the stack
/// has crossed that boundary too, and a walk that cannot see the callee's body
/// states nothing sound.
///
/// The next-slot read is asked with the register-zeroing idiom excluded
/// (`proves_input`, not the locking branch's `proves_read`): `xor esi,esi` in
/// gnulib `last_component(char const *)` writes a constant, and a save prologue
/// stores the register's value, which is a read either way.
fn arity_claim_sound(
    arch: &mut Architecture,
    entry: &Address,
    pieces: &PrototypePieces,
    storage: &[(Address, int4)],
) -> bool {
    let Some(facts) = entry_facts(arch, entry) else { return false };
    if !storage.iter().all(|(a, _)| crate::kuna_calleearitybody::is_register(a)) {
        return false;
    }
    let next = next_slot_storage(pieces, arch);
    let next_read = next.as_ref().is_some_and(|(a, sz)| facts.proves_input(a, *sz));
    if next_read || ends_at_the_register_boundary(storage.last(), next) {
        return false;
    }
    // An arity claim must also account for a possible variadic prologue. Only
    // the image-backed VFP recovery proves its FP inputs use the fixed ABI.
    let variadic;
    let candidate = if crate::kuna_armfloatreturn::applies(arch) || crate::kuna_armfloatargs::applies(arch) {
        pieces
    } else {
        variadic = PrototypePieces {
            first_var_arg_slot: pieces.intypes.len() as int4,
            ..pieces.clone()
        };
        &variadic
    };
    matches!(model_storage(candidate, arch), Some(model) if model == storage)
}

/// What [`park_recovered`] states beside the parameter types.
struct Stated {
    priors: Vec<(Address, int4, Rc<Datatype>)>,
    made: Vec<bool>,
    arity_sound: bool,
    takes_nothing: bool,
    takes_nothing_else: bool,
    no_stack_argument: bool,
    output: Option<(Address, int4, Rc<Datatype>)>,
    result: Option<(Address, int4)>,
    vararg_tail: Vec<Address>,
    reads: Vec<(Address, int4)>,
    passes: Vec<(Address, int4)>,
    spilled: Vec<Address>,
    live: Option<Vec<(Address, int4)>>,
    used: Vec<(Address, int4)>,
    cut_short: bool,
    /// An empty list says that the function takes nothing.
    says_nothing_taken: bool,
    returning_leaf: bool,
}

/// The storage of `proto`'s recovered return value, or `None` for `void`.
fn recovered_result(proto: &FuncProto) -> Option<(Address, int4)> {
    let out = proto.get_output();
    let ct = out.get_type()?;
    (ct.get_metatype() != type_metatype::TYPE_VOID).then(|| (out.get_address(), out.get_size()))
}

/// The recovered return value of `proto` -- storage, size, type -- or `None`
/// for a `void` or storage-less one, or one the function never computed.
///
/// A recovered return is stated only when every live RETURN hands back a value
/// the body produced ([`crate::kuna_returnuncomputed::every_return_computes`]).
/// A function that ends on a call and keeps that call's return-register clobber
/// is recovered as returning it -- gnulib's `void version_etc_arn` comes out
/// `long` -- and a wrapper told so hands the same wrong value back.
fn recovered_output(
    proto: &FuncProto,
    data: &crate::funcdata::Funcdata,
) -> Option<(Address, int4, Rc<Datatype>)> {
    let out = proto.get_output();
    let ct = out.get_type()?;
    if ct.get_metatype() == type_metatype::TYPE_VOID {
        return None;
    }
    if !crate::kuna_returnuncomputed::every_return_computes(data) {
        return None;
    }
    let addr = out.get_address();
    if addr.is_invalid() || out.get_size() <= 0 {
        return None;
    }
    Some((addr, out.get_size(), Rc::clone(ct)))
}

/// State the callee's recovered TYPES for the callers still ahead of it, without
/// stating anything about its arity ([`ProtoOrderMode::Types`]).
///
/// Nothing is written to the symbol table, so `ActionDefaultParams` never sees a
/// prototype here and no call spec is input-locked: every call site recovers its
/// own argument list exactly as it does with the option off, and the recovered
/// types reach it as one more vote in the fold `Varnode::getLocalType` already
/// runs over every reader of a Varnode.  That is why the arity rules the locking
/// mode needs -- the unjustified-tail trim, the under-recovery walk, the
/// register-file boundary, the canonical-storage round trip -- are not applied
/// here: every one of them exists to stop a parked list from FABRICATING an
/// argument, and in this mode a parked list cannot.  A short recovered list
/// states fewer types; a long one states types for slots the caller does not
/// have, and those never match a caller argument at all.
///
/// A function with no parameters states only its return value, and only where
/// `passthrough` recorded one: an empty list is no arity claim (`arity_sound`
/// is false), so it reaches nothing but the tail-call arm that reads `output`,
/// and, where its body proves it takes nothing (`takes_nothing`), a bound PLT
/// stub that takes it as its export's whole list.
///
/// It is also why this mode is cheap.  The locking mode parks through
/// `set_function_proto_pieces`, which bumps `Database::kuna_generation` and so
/// drops the memoized `build_callee_proto_pieces` snapshot every later function
/// rebuilds; this table is the module's own, and the symbol table does not move.
fn state_recovered_types(
    arch: &mut Architecture,
    entry: &Address,
    proto: &FuncProto,
    pieces: PrototypePieces,
    storage: Vec<(Address, int4)>,
    stated: Stated,
) -> Result<Recovered, Decline> {
    let Stated {
        priors,
        made,
        arity_sound,
        takes_nothing,
        takes_nothing_else,
        no_stack_argument,
        output,
        result,
        vararg_tail,
        reads,
        passes,
        spilled,
        live,
        used,
        cut_short,
        says_nothing_taken,
        returning_leaf,
    } = stated;
    let inputs: Vec<(Address, int4, Rc<Datatype>)> = storage
        .iter()
        .zip(pieces.intypes.iter())
        .map(|((addr, size), ct)| (addr.clone(), *size, Rc::clone(ct)))
        .collect();
    if inputs.is_empty() && output.is_none() && !says_nothing_taken && !arch.tasking_c {
        return Err(Decline::VoidVoid);
    }
    let long = |size| arch.types().get_base(size, type_metatype::TYPE_UNKNOWN).ok();
    let (inputs, arguments) = crate::p4_calls::kuna_pairslots::state(proto, inputs, long);
    let arity_sound = arity_sound && !inputs.is_empty();
    let Some(key) = stated_key(entry) else {
        return Err(Decline::InvalidStorage);
    };
    arch.kuna_protoorder_types
        .insert(
            key,
            Rc::new(RecoveredTypes {
                inputs,
                arguments,
                arity_sound,
                takes_nothing,
                takes_nothing_else: takes_nothing_else && arity_sound,
                no_stack_argument,
                output,
                result,
                vararg_tail,
                reads,
                passes,
                spilled,
                live,
                used,
                cut_short,
                returning_leaf,
                priors,
                made,
            }),
        );
    // (kuna `passthrough`) A fixed list is no variadic one an earlier
    // decompile of the function filed.
    arch.kuna_protoorder_variadic.remove(&key);
    Ok(Recovered { pieces, trimmed: 0 })
}

/// The named parameters of a variadic callee's recovered prototype: storage, size
/// and type, in order, and what its register-save prologue leaves unproven about
/// them ([`state_variadic`]).
#[derive(Debug, Clone)]
pub struct NamedParams {
    /// Each named parameter's storage, size and type.
    pub params: Vec<(Address, int4, Rc<Datatype>)>,
    /// How many general registers hold named parameters, as the function's
    /// register-save prologue proves it; `None` where it proves nothing (that
    /// file has no save area). The list may lack some of them, which its body
    /// never reads.
    pub named_general: Option<u32>,
    /// The same for the float and vector registers.
    pub named_vector: Option<u32>,
    /// A named argument lies on the stack, which the list does not hold.
    pub stack_named: bool,
    /// What it returns ([`RecoveredTypes::output`]).
    pub output: Option<(Address, int4, Rc<Datatype>)>,
}

/// File the named parameters' storage of the variadic prototype `proto` under
/// `entry`: a variadic callee states no types (its list is open), but a call to
/// it binds its first arguments to the named parameters by position, and
/// [`crate::p4_calls::kuna_passthrough::bind_to_statement`] puts them there, in
/// front of the variadic ones. The statement also says what the prologue proves
/// about the whole named list (a named argument on the stack, and how many
/// registers of each file are named), so a call refuses the arguments it cannot
/// place rather than binding them as variadic ones. A list holding a parameter that
/// is not one whole register or stack slot is not filed.
fn state_variadic(arch: &mut Architecture, entry: &Address, data: &crate::funcdata::Funcdata, proto: &FuncProto) {
    let Some(key) = stated_key(entry) else { return };
    // What an earlier decompile filed describes a body the run no longer
    // prints, whether or not this list can be filed.
    arch.kuna_protoorder_variadic.remove(&key);
    if crate::kuna_entryreads::cut_short(data) {
        return;
    }
    let mut named = Vec::new();
    for i in 0..proto.num_params() {
        let Some(param) = proto.get_param(i) else { return };
        if param.is_hidden_return() || param.is_indirect_storage() || param.is_this_pointer() {
            return;
        }
        let Some(ct) = param.get_type() else { return };
        named.push((param.get_address(), param.get_size(), Rc::clone(ct)));
    }
    let (named_general, named_vector) = crate::kuna_varargsave::named_counts(data);
    let output = if arch.pass_through { recovered_output(proto, data) } else { None };
    let stated = NamedParams { params: named, named_general, named_vector, stack_named: data.kuna_vararg_incomplete, output };
    arch.kuna_protoorder_variadic.insert(key, Rc::new(stated));
}

/// The key a function's statement is filed under in
/// `Architecture::kuna_protoorder_types`.
pub fn stated_key(entry: &Address) -> Option<(int4, uintb)> {
    Some((entry.get_space()?.get_index(), entry.get_offset()))
}

/// What the function filed under `k` has stated ([`park_recovered`]), for
/// [`restore`].
pub fn statement(arch: &Architecture, k: (int4, uintb)) -> Option<Rc<RecoveredTypes>> {
    arch.kuna_protoorder_types.get(&k).cloned()
}

/// Put back `stated`, what the function filed under `k` had stated before a
/// decompile the run then discarded ([`Statements::restore`]).
pub fn restore(arch: &mut Architecture, k: (int4, uintb), stated: Option<Rc<RecoveredTypes>>) {
    match stated {
        Some(s) => {
            arch.kuna_protoorder_types.insert(k, s);
        }
        None => {
            arch.kuna_protoorder_types.remove(&k);
        }
    }
}

/// What a decompile of one function states about that function, for the
/// decompiles and the rounds after it: every row the tables on
/// [`Architecture`] keep under its own key ([`stated_key`]). They are its
/// recovered prototype ([`park_recovered`]) or a variadic one's named
/// parameters ([`state_variadic`]), what it returns
/// (`kuna_callrettype`), the narrow value it returns zero-extended
/// (`kuna_narrowret`), its `kuna_voidret` rows ([`crate::kuna_voidret::OwnRows`]),
/// the slots it passes its callees (`kuna_cycleargs`, `kuna_terminalargs`),
/// its indexed buffers (`kuna_elemptr`), whether a tail call to it loses nothing
/// (`kuna_gottailcall`), and what a round reads of its body: its member flows
/// (`kuna_structflow`), its callback facts (`kuna_callbacktype`) and the
/// registers past the convention it reads (`kuna_calleereginputs`).
///
/// The callee-first run decompiles a function again in several rounds, and each
/// round drops a redo by its own rule: one that moved the arity or the narrow
/// return, or one whose C failed after its statements were written (a render
/// past its budget, or a panic). The dropped redo has written them all, and a
/// caller decompiled after it, a round's vote, or a bound PLT stub that takes
/// the statement as its export's prototype
/// (`kuna_gottailcall::bound_tail_pieces`), would read a body the run does not
/// print. So every redo takes them first ([`Statements::of`]) and the round puts
/// them back where it drops it ([`Statements::restore`]).
///
/// Only the function's own rows, so a redo costs the same in an image of a
/// hundred functions and of a hundred thousand: a copy of the whole tables per
/// redo grows with the square of the image. What a dropped redo filed under
/// other functions' keys, its reads of its callees and the call sites a vote
/// counts, stays as it left them, and so does a record `structsynth` minted
/// during it, which a kept result can already name.
#[derive(Clone)]
pub struct Statements {
    key: Option<(int4, uintb)>,
    parked: Option<Rc<RecoveredTypes>>,
    named: Option<Rc<NamedParams>>,
    returned: Option<Rc<crate::kuna_callrettype::StatedReturn>>,
    narrow: Option<Rc<crate::kuna_narrowret::NarrowReturn>>,
    voidret: crate::kuna_voidret::OwnRows,
    passed: Option<crate::kuna_cycleargs::Passed>,
    terminal: Option<crate::kuna_terminalargs::Facts>,
    elemptr: Option<Rc<crate::kuna_elemptr::Stated>>,
    callable: Option<crate::kuna_gottailcall::Callee>,
    flows: Option<crate::kuna_structflow::Summary>,
    uses: Option<crate::kuna_structflow::Uses>,
    callbacks: Option<crate::kuna_callbacktype::CallerFacts>,
    custom_reads: Option<u16>,
}

/// What a function had stated before a redo, for a round that compares the
/// redo's statement with it ([`Statements::said`]).
#[derive(Clone)]
pub struct Said {
    returned: Option<Rc<crate::kuna_callrettype::StatedReturn>>,
    narrow: Option<Rc<crate::kuna_narrowret::NarrowReturn>>,
    returns: Option<crate::kuna_voidret::Returns>,
    storage: Option<(Address, int4)>,
}

impl Said {
    /// What it stated it returns (`kuna_callrettype`).
    pub fn returned(&self) -> Option<&crate::kuna_callrettype::StatedReturn> {
        self.returned.as_deref()
    }

    /// The narrow value it stated it returns (`kuna_narrowret`).
    pub fn narrow(&self) -> Option<&crate::kuna_narrowret::NarrowReturn> {
        self.narrow.as_deref()
    }

    /// Whether it was recovered to return a value (`kuna_voidret`).
    pub fn returns(&self) -> Option<crate::kuna_voidret::Returns> {
        self.returns
    }

    /// The storage it returned a value in (`kuna_voidret`).
    pub fn return_storage(&self) -> Option<(Address, int4)> {
        self.storage.clone()
    }
}

/// Set `map[k]` to `was`, or drop it where there was no row.
macro_rules! put_back {
    ($map:expr, $k:expr, $was:expr) => {
        match $was {
            Some(row) => {
                $map.insert($k, row);
            }
            None => {
                $map.remove(&$k);
            }
        }
    };
}

impl Statements {
    /// What the function entered at `entry` has stated so far.
    pub fn of(arch: &Architecture, entry: &Address) -> Statements {
        let key = stated_key(entry);
        Statements {
            key,
            parked: key.and_then(|k| statement(arch, k)),
            named: key.and_then(|k| arch.kuna_protoorder_variadic.get(&k).cloned()),
            returned: key.and_then(|k| crate::kuna_callrettype::statement(arch, k)),
            narrow: key.and_then(|k| crate::kuna_narrowret::statement(arch, k)),
            voidret: key.map(|k| crate::kuna_voidret::own_rows(arch, k)).unwrap_or_default(),
            passed: key.and_then(|k| crate::kuna_cycleargs::passed(arch, k)),
            terminal: key.and_then(|k| arch.kuna_terminalargs.get(&k).cloned()),
            elemptr: key.and_then(|k| crate::kuna_elemptr::statement(arch, k)),
            callable: key.and_then(|k| arch.kuna_gottailcall.callable.get(&k).copied()),
            flows: key.and_then(|k| arch.kuna_structflow.summaries.get(&k).cloned()),
            uses: key.and_then(|k| arch.kuna_structflow.uses.get(&k).cloned()),
            callbacks: key.and_then(|k| arch.kuna_callbacktype.by_caller.get(&k).cloned()),
            custom_reads: key.and_then(|k| arch.kuna_custom_reg_reads.get(&k.1).copied()),
        }
    }

    /// Put back what the function had stated when [`Statements::of`] read it. A
    /// forced decompile that displaced the function's return is over either way,
    /// so it is no longer displacing and its return is settled again
    /// (`kuna_voidret::restore`).
    pub fn restore(&self, arch: &mut Architecture) {
        let Some(k) = self.key else { return };
        restore(arch, k, self.parked.clone());
        put_back!(arch.kuna_protoorder_variadic, k, self.named.clone());
        crate::kuna_callrettype::restore(arch, k, self.returned.clone());
        crate::kuna_narrowret::restore(arch, k, self.narrow.clone());
        crate::kuna_voidret::restore_rows(arch, k, &self.voidret);
        crate::kuna_cycleargs::restore(arch, k, self.passed.clone());
        put_back!(arch.kuna_terminalargs, k, self.terminal.clone());
        crate::kuna_elemptr::restore(arch, k, self.elemptr.clone());
        put_back!(arch.kuna_gottailcall.callable, k, self.callable);
        put_back!(arch.kuna_structflow.summaries, k, self.flows.clone());
        put_back!(arch.kuna_structflow.uses, k, self.uses.clone());
        put_back!(arch.kuna_callbacktype.by_caller, k, self.callbacks.clone());
        put_back!(arch.kuna_custom_reg_reads, k.1, self.custom_reads);
    }

    /// What the function had stated about what it returns, for a round that
    /// compares a redo's statement with it.
    pub fn said(&self) -> Said {
        Said {
            returned: self.returned.clone(),
            narrow: self.narrow.clone(),
            returns: self.voidret.returns,
            storage: self.voidret.storage.clone(),
        }
    }

    /// The narrow value it stated it returns (`kuna_narrowret`).
    pub fn narrow(&self) -> Option<&crate::kuna_narrowret::NarrowReturn> {
        self.narrow.as_deref()
    }
}

/// `why`, after taking the function at `entry`'s statement off the table
/// where `mode` states types: a decompile whose recovery is declined states
/// nothing, and the statement an earlier decompile of the function parked
/// describes a body the run no longer prints. A redo that recovers
/// `void f(void)`, or a `...`, where an earlier decompile stated `int f(int)`
/// would otherwise leave the callers decompiled after it reading `int f(int)`,
/// and a bound PLT stub printing it as its export's prototype
/// (`kuna_gottailcall::bound_tail_pieces`). A declared prototype
/// ([`Decline::Declared`]) is declined before this, and its entry is left as
/// it is: the declaration outranks it. `lock` parks on the function's symbol,
/// which a later park finds declared, so nothing is taken off there.
fn declined(arch: &mut Architecture, entry: &Address, mode: ProtoOrderMode, why: Decline) -> Decline {
    if mode.states_types_only() {
        if let Some(key) = stated_key(entry) {
            arch.kuna_protoorder_types.remove(&key);
            if !matches!(why, Decline::Variadic) {
                arch.kuna_protoorder_variadic.remove(&key);
            }
        }
    }
    why
}

/// Take every type that names one of `names`, through any depth of pointer, out
/// of the statements: the parameter keeps its storage and size and has no type.
///
/// The `structsynth` convergence sweep calls this with the superseded structures
/// before it decompiles anything again.  Such a type was stated before the
/// survivor existed, and a redo that read it would type an argument with the
/// structure the redo exists to replace.  Which registers the callee takes was
/// read off its body, and stands until the callee states again: a caller redone
/// before its callee (mujs `jsV_tointeger`, in one cycle with `jsV_tonumber`)
/// passes what it passed the first time.
pub fn forget_statements_naming(arch: &mut Architecture, names: &[String]) {
    if names.is_empty() {
        return;
    }
    let mut statements = std::mem::take(&mut arch.kuna_protoorder_types);
    let mut variadic = std::mem::take(&mut arch.kuna_protoorder_variadic);
    let stale = |ct: &Rc<Datatype>| names_type(ct, names);
    let untype = |list: &mut [(Address, int4, Rc<Datatype>)]| {
        list.iter_mut().filter(|(_, _, ct)| stale(ct)).all(|(_, size, ct)| {
            let unknown = arch.types().get_base(*size, type_metatype::TYPE_UNKNOWN).ok();
            unknown.map(|unknown| *ct = unknown).is_some()
        })
    };
    variadic.retain(|_, stated| {
        if !stated.params.iter().chain(&stated.output).any(|(_, _, ct)| stale(ct)) {
            return true;
        }
        let mut kept = NamedParams::clone(stated);
        if !untype(&mut kept.params) {
            return false;
        }
        kept.output = kept.output.filter(|(_, _, ct)| !stale(ct));
        *stated = Rc::new(kept);
        true
    });
    statements.retain(|_, stated| {
        if !stated.inputs.iter().chain(&stated.arguments).any(|(_, _, ct)| stale(ct)) {
            return true;
        }
        let mut kept = RecoveredTypes::clone(stated);
        if !untype(&mut kept.inputs) || !untype(&mut kept.arguments) {
            return false;
        }
        kept.priors.retain(|(_, _, ct)| !stale(ct));
        kept.output = kept.output.filter(|(_, _, ct)| !stale(ct));
        *stated = Rc::new(kept);
        true
    });
    arch.kuna_protoorder_types = statements;
    arch.kuna_protoorder_variadic = variadic;
}

/// Is `ct`, or what it points at at any depth, named one of `names`?
pub(crate) fn names_type(ct: &Rc<Datatype>, names: &[String]) -> bool {
    let mut cur = Rc::clone(ct);
    for _ in 0..8 {
        if names.iter().any(|n| n == cur.get_name()) {
            return true;
        }
        match cur.get_ptr_to() {
            Some(next) => cur = next,
            None => return false,
        }
    }
    false
}

/// Copy onto `data` the types every callee it calls stated about itself.
///
/// The `Architecture` holding the table is not reachable from the type-inference
/// seam that reads it (`Funcdata::get_arch` is the per-function `ArchHandle`), so
/// the facts are copied across once per function, after the flow build has
/// created the call specs and before the pipeline runs -- the same bridge
/// `calleedeadarg` and `rustabi` take for their own callee-body probes, and at
/// the same two points.  A map lookup per call; inert unless `option protoorder
/// types` is live and a callee was decompiled first.
///
/// A function never reads its own statement: at its call to itself the
/// statement is what an earlier decompile of this same function said, and a
/// redo exists because that answer changed.
pub fn seed_protoorder_types(arch: &Architecture, data: &mut crate::substrate::funcdata::Funcdata) {
    // (kuna `gottailcall`) A PLT stub's own tail call takes its export's
    // statement whole where it is proven; mark it here, where the binding is
    // still in view, before `ActionDefaultParams` reads it.
    crate::kuna_gottailcall::mark_bound_tail(arch, data);
    if arch.kuna_protoorder_types.is_empty() && arch.kuna_protoorder_variadic.is_empty() {
        return;
    }
    let own = stated_key(data.get_address());
    let mut entries: Vec<Address> = Vec::new();
    let mut computed = false;
    for i in 0..data.num_calls() {
        let e = data.get_call_specs(i).get_entry_address().clone();
        if e.is_invalid() {
            computed = true;
            continue;
        }
        entries.push(e);
    }
    for e in entries {
        let Some(key) = stated_key(&e) else { continue };
        if Some(key) == own {
            continue;
        }
        if let Some(stated) = arch.kuna_protoorder_types.get(&key) {
            data.kuna_set_protoorder_types(&e, Rc::clone(stated));
        }
        if let Some(named) = arch.kuna_protoorder_variadic.get(&key) {
            data.kuna_set_protoorder_variadic(&e, Rc::clone(named));
        }
    }
    // The analysis can find that a computed call has one target, too late to come back here. In TASKING
    // C its arguments have to fit the definition as well.
    if computed && data.get_arch().tasking_c {
        for (&key, stated) in &arch.kuna_protoorder_types {
            if Some(key) != own { data.kuna_set_protoorder_types_by(key, Rc::clone(stated)); }
        }
    }
}

#[cfg(test)]
mod tests;
